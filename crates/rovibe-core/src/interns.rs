//! Interns: the sub-agents a Claude Code session starts to go faster (its `Agent` tool, `Task` in
//! older versions). The office shows them at a side table in their employee's office while they work.
//!
//! Claude Code says when one starts and stops (`SubagentStart`, `SubagentStop`: its id and type); what
//! it was asked comes from the `Agent` call just before (`PreToolUse`: its description). The hooks run
//! in the background, so either may come first: each one completes what the other left. Kept in the
//! agent's state folder (`interns.json`), under a lock (several hooks can run at once).

use std::io::{Read, Seek, Write};
use std::os::fd::AsRawFd;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths::Paths;
use crate::util::now;

/// An intern not heard of for this long is gone (a missed `SubagentStop`).
const STALE_S: i64 = 2 * 3600;

/// One sub-agent at work.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Intern {
    /// Claude Code's id of the sub-agent.
    pub id: Option<String>,
    /// Its type: `general-purpose`, `Explore`, `Plan` or a custom agent.
    pub kind: String,
    /// What it was asked, in a few words.
    pub task: Option<String>,
    pub since: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    interns: Vec<Intern>,
    /// Calls of the `Agent` tool whose sub-agent has not started yet: (type, description).
    pending: Vec<(String, String, i64)>,
}

fn file(paths: &Paths, agent: i64) -> PathBuf {
    paths
        .state_dir
        .join("agents")
        .join(agent.to_string())
        .join("interns.json")
}

/// Reads, changes and writes the state under an exclusive lock.
fn update(paths: &Paths, agent: i64, f: impl FnOnce(&mut State)) -> anyhow::Result<()> {
    let p = file(paths, agent);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    let mut fh = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&p)?;
    // SAFETY: flock on a file descriptor we own; released when `fh` closes.
    let r = unsafe { libc::flock(fh.as_raw_fd(), libc::LOCK_EX) };
    anyhow::ensure!(r == 0, "could not lock {}", p.display());
    let mut text = String::new();
    fh.read_to_string(&mut text)?;
    let mut st: State = serde_json::from_str(&text).unwrap_or_default();
    let t = now();
    st.interns.retain(|i| t - i.since < STALE_S);
    st.pending.retain(|(_, _, at)| t - at < STALE_S);
    f(&mut st);
    fh.set_len(0)?;
    fh.rewind()?;
    fh.write_all(serde_json::to_string(&st)?.as_bytes())?;
    Ok(())
}

/// Whether a tool call starts a sub-agent.
pub fn is_agent_tool(name: &str) -> bool {
    name == "Agent" || name == "Task"
}

/// Follows one hook event of agent `agent`. Errors are only worth a line on stderr.
pub fn on_hook(paths: &Paths, agent: i64, input: &Value) -> anyhow::Result<()> {
    let s = |k: &str| input[k].as_str().map(str::to_string);
    match input["hook_event_name"].as_str().unwrap_or_default() {
        "PreToolUse" if input["tool_name"].as_str().is_some_and(is_agent_tool) => {
            let i = &input["tool_input"];
            let kind = i["subagent_type"]
                .as_str()
                .unwrap_or("general-purpose")
                .to_string();
            let task = i["description"]
                .as_str()
                .or(i["prompt"].as_str())
                .unwrap_or_default()
                .trim()
                .chars()
                .take(80)
                .collect::<String>();
            update(paths, agent, |st| {
                match st
                    .interns
                    .iter_mut()
                    .find(|x| x.task.is_none() && x.kind == kind)
                {
                    Some(x) => x.task = Some(task),
                    None => st.pending.push((kind, task, now())),
                }
            })
        }
        "SubagentStart" => {
            let kind = s("agent_type").unwrap_or_else(|| "general-purpose".into());
            let id = s("agent_id");
            update(paths, agent, |st| {
                if id.is_some() && st.interns.iter().any(|x| x.id == id) {
                    return;
                }
                let task = st
                    .pending
                    .iter()
                    .position(|(k, _, _)| *k == kind)
                    .map(|p| st.pending.remove(p).1);
                st.interns.push(Intern {
                    id,
                    kind,
                    task,
                    since: now(),
                });
            })
        }
        "SubagentStop" => {
            let id = s("agent_id");
            let kind = s("agent_type");
            update(paths, agent, |st| {
                let at = match &id {
                    Some(_) => st.interns.iter().position(|x| x.id == id),
                    None => st
                        .interns
                        .iter()
                        .position(|x| Some(&x.kind) == kind.as_ref()),
                };
                if let Some(p) = at {
                    st.interns.remove(p);
                }
            })
        }
        // The session is over: nobody is left at the side table.
        "SessionEnd" | "StopFailure" => update(paths, agent, |st| {
            st.interns.clear();
            st.pending.clear();
        }),
        _ => Ok(()),
    }
}

/// The interns of agent `agent` at work now, oldest first.
pub fn list(paths: &Paths, agent: i64) -> Vec<Intern> {
    let t = now();
    std::fs::read_to_string(file(paths, agent))
        .ok()
        .and_then(|s| serde_json::from_str::<State>(&s).ok())
        .map(|st| {
            st.interns
                .into_iter()
                .filter(|i| t - i.since < STALE_S)
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn interns_come_and_go_in_any_order() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        let call = |kind: &str, what: &str| {
            json!({"hook_event_name": "PreToolUse", "tool_name": "Agent",
                   "tool_input": {"subagent_type": kind, "description": what, "prompt": "…"}})
        };
        // The call first, then the start.
        on_hook(&paths, 1, &call("Explore", "Read the server code")).unwrap();
        on_hook(
            &paths,
            1,
            &json!({"hook_event_name": "SubagentStart", "agent_id": "a1", "agent_type": "Explore"}),
        )
        .unwrap();
        // The start first, then the call (background hooks race).
        on_hook(
            &paths,
            1,
            &json!({"hook_event_name": "SubagentStart", "agent_id": "a2", "agent_type": "general-purpose"}),
        )
        .unwrap();
        on_hook(&paths, 1, &call("general-purpose", "Write the tests")).unwrap();
        let l = list(&paths, 1);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].task.as_deref(), Some("Read the server code"));
        assert_eq!(l[1].task.as_deref(), Some("Write the tests"));
        // Another agent's interns are its own; other tools change nothing.
        assert!(list(&paths, 2).is_empty());
        on_hook(
            &paths,
            1,
            &json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {}}),
        )
        .unwrap();
        on_hook(
            &paths,
            1,
            &json!({"hook_event_name": "SubagentStop", "agent_id": "a1", "agent_type": "Explore"}),
        )
        .unwrap();
        assert_eq!(list(&paths, 1).len(), 1);
        on_hook(&paths, 1, &json!({"hook_event_name": "SessionEnd"})).unwrap();
        assert!(list(&paths, 1).is_empty());
    }
}

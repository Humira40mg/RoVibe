//! The orchestrator (docs/DISCORD.md): the agent you talk to from Discord.
//!
//! It is a Claude Code conversation run one turn at a time (`claude -p --resume`), in its own folder
//! under RoVibe's state folder. It does not change files itself: it runs RoVibe's agents through the
//! `rovibe mcp --orchestrator` tools (start one on a game, give one its next task, read what one did,
//! stop one). Each message of the owner is one turn; when an agent finishes, waits or fails, the bot
//! gives it a turn too, so it can report and hand out the next step.
//!
//! Messages for an agent that is busy wait in `agent_outbox` and are delivered when its turn ends:
//! a Claude Code background session cannot be typed into from outside (see `agents::deliver`).

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use anyhow::Context;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::agents::{self, Agent};
use crate::config::Config;
use crate::paths::Paths;
use crate::util::now;

/// The MCP server of the orchestrator's tools (`rovibe mcp --orchestrator`).
pub const SERVER: &str = "rovibe-orchestrator";

/// RoVibe tools the orchestrator may use besides its own: they only read.
pub const READ_ONLY: [&str; 9] = [
    "game_list",
    "game_show",
    "lock_status",
    "memory_search",
    "memory_read",
    "memory_related",
    "stats_summary",
    "live_summary",
    "assets_search",
];

/// Folder of the orchestrator (its conversation runs here; settings and state live here).
pub fn dir(paths: &Paths) -> PathBuf {
    paths.state_dir.join("orchestrator")
}

/// What the bot remembers between runs.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct State {
    /// The orchestrator's Claude Code conversation (`--resume`); none: the next turn starts one.
    pub session_id: Option<String>,
    /// Where answers about agents go when nobody wrote first (the owner's direct messages).
    pub channel_id: Option<String>,
    /// Last state seen of each agent, to tell what changed.
    pub seen: BTreeMap<i64, String>,
    /// Turns run on agent events alone since the owner last wrote.
    pub auto_turns: u32,
}

impl State {
    pub fn load(paths: &Paths) -> State {
        std::fs::read_to_string(dir(paths).join("state.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, paths: &Paths) -> anyhow::Result<()> {
        let d = dir(paths);
        std::fs::create_dir_all(&d)?;
        crate::util::write_atomic(
            &d.join("state.json"),
            serde_json::to_string_pretty(self)?.as_bytes(),
        )?;
        Ok(())
    }
}

/// The orchestrator's instructions (appended to Claude Code's system prompt).
pub fn brief() -> String {
    format!(
        "You are RoVibe's orchestrator. RoVibe is the owner's control room for their Roblox games; the \
         owner talks to you from Discord, usually away from the computer. You do not write code or change \
         files yourself: you run RoVibe's agents, Claude Code sessions that each work on one game, with the \
         `{SERVER}` tools: agents_overview (games and agents, what each is doing), agent_read (an agent's \
         last full answer and its screen), agent_start (a new agent on a game, with a task), agent_send \
         (the next task or an answer for an existing agent; delivered when it finishes its current turn) \
         and agent_stop. The `rovibe` tools let you read the games, their memory and their stats.\n\n\
         When the owner asks for work: pick the game (ask if it is unclear), then either give it to an \
         existing agent of that game that already has the context (agent_send), or start a new agent \
         (agent_start). An agent does not see this conversation: write each task so it stands on its own \
         (goal, constraints, what done means). Several agents may work at once, on different games or on \
         separate parts of one game.\n\n\
         Messages starting with [RoVibe events] come from RoVibe, not from the owner: an agent finished, \
         is waiting for something, or failed. Read what it did (agent_read) when the one-line summary is \
         not enough, then tell the owner in a few lines what was done or what is needed. When the owner's \
         request is not finished and the next step is clear, give the agent its next task (agent_send) \
         instead of waiting for the owner; when it is unclear, or something risky or costly is next, ask \
         the owner. An agent waiting for a permission or a question cannot be answered from here: tell \
         the owner what it asks; whatever they want it to do instead, send it with agent_send (it replaces \
         the pending question). Nothing can be published to players from here: when work is ready, tell \
         the owner to publish it from RoVibe.\n\n\
         Your answers are posted to Discord as they are: write in the owner's language, short and plain \
         (a few lines; lists are fine, no tables, no headings), at most about 1500 characters. Name agents \
         and games by their names. Never invent progress: if you did not check, say so."
    )
}

/// The `--settings` of the orchestrator: its tools pre-approved, no file changes or commands.
pub fn settings(home: Option<&str>) -> Value {
    let mut allow = vec![format!("mcp__{SERVER}")];
    allow.extend(READ_ONLY.iter().map(|t| format!("mcp__rovibe__{t}")));
    let mut v = json!({
        "permissions": {
            "allow": allow,
            "deny": ["Edit", "Write", "NotebookEdit", "Bash"],
        },
    });
    if let Some(h) = home {
        v["env"] = json!({ "ROVIBE_HOME": h });
    }
    v
}

/// The `--mcp-config` of the orchestrator: its own tools and RoVibe's.
pub fn mcp_config(rovibe: &Path, home: Option<&str>) -> Value {
    let exe = rovibe.to_string_lossy();
    let env = match home {
        Some(h) => json!({ "ROVIBE_HOME": h }),
        None => json!({}),
    };
    json!({ "mcpServers": {
        SERVER: { "type": "stdio", "command": exe, "args": ["mcp", "--orchestrator"], "env": env },
        "rovibe": { "type": "stdio", "command": exe, "args": ["mcp"], "env": env },
    }})
}

/// The command line of one orchestrator turn (the prompt goes on stdin).
pub fn turn_args(
    cfg: &Config,
    paths: &Paths,
    session: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let d = dir(paths);
    std::fs::create_dir_all(&d)?;
    let home = std::env::var("ROVIBE_HOME").ok().filter(|h| !h.is_empty());
    let rovibe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rovibe"));
    let sf = d.join("settings.json");
    crate::util::write_atomic(
        &sf,
        serde_json::to_string_pretty(&settings(home.as_deref()))?.as_bytes(),
    )?;
    let mf = d.join("mcp.json");
    crate::util::write_atomic(
        &mf,
        serde_json::to_string_pretty(&mcp_config(&rovibe, home.as_deref()))?.as_bytes(),
    )?;
    let mut args: Vec<String> = vec![
        "-p".into(),
        "--output-format".into(),
        "json".into(),
        "--strict-mcp-config".into(),
        "--mcp-config".into(),
        mf.to_string_lossy().into_owned(),
        "--settings".into(),
        sf.to_string_lossy().into_owned(),
        "--append-system-prompt".into(),
        brief(),
    ];
    if let Some(m) = cfg.discord.model.as_ref().filter(|m| !m.trim().is_empty()) {
        args.extend(["--model".into(), m.clone()]);
    }
    if let Some(s) = session {
        args.extend(["--resume".into(), s.to_string()]);
    }
    Ok(args)
}

/// The end of one turn.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnResult {
    pub text: String,
    pub session_id: Option<String>,
    pub is_error: bool,
}

/// Reads `claude -p --output-format json`.
pub fn parse_result(out: &str) -> anyhow::Result<TurnResult> {
    // The JSON object is the last thing printed (warnings may come first).
    let start = out
        .rfind("\n{")
        .map(|i| i + 1)
        .or_else(|| out.find('{'))
        .context("Claude printed no result")?;
    let v: Value = serde_json::from_str(out[start..].trim())
        .or_else(|_| serde_json::from_str(out[out.find('{').unwrap_or(0)..].trim()))
        .with_context(|| format!("reading Claude's result: {}", out.trim()))?;
    let is_error = v["is_error"].as_bool().unwrap_or(false)
        || v["subtype"].as_str().is_some_and(|s| s != "success");
    let text = v["result"]
        .as_str()
        .map(String::from)
        .or_else(|| v["subtype"].as_str().map(|s| format!("({s})")))
        .unwrap_or_default();
    Ok(TurnResult {
        text,
        session_id: v["session_id"].as_str().map(String::from),
        is_error,
    })
}

/// One orchestrator turn running in the background.
pub struct Turn {
    child: Child,
    out: Receiver<String>,
    started: Instant,
    limit: Duration,
}

impl Turn {
    /// Starts a turn with `prompt`, continuing `session` when given.
    pub fn start(
        cfg: &Config,
        paths: &Paths,
        session: Option<&str>,
        prompt: &str,
    ) -> anyhow::Result<Turn> {
        let args = turn_args(cfg, paths, session)?;
        let mut c = Command::new(agents::claude_bin());
        // RoVibe's identity stays out of Claude's process (its MCP servers get ROVIBE_HOME by config).
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("ROVIBE_") {
                c.env_remove(&k);
            }
        }
        c.args(&args)
            .current_dir(dir(paths))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().context("starting claude")?;
        if let Some(mut i) = child.stdin.take() {
            i.write_all(prompt.as_bytes())?;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let mut so = child.stdout.take();
        let mut se = child.stderr.take();
        std::thread::spawn(move || {
            let mut out = String::new();
            let mut err = String::new();
            let h = std::thread::spawn(move || {
                if let Some(e) = se.as_mut() {
                    let _ = e.read_to_string(&mut err);
                }
                err
            });
            if let Some(o) = so.as_mut() {
                let _ = o.read_to_string(&mut out);
            }
            let err = h.join().unwrap_or_default();
            let _ = tx.send(if out.trim().is_empty() { err } else { out });
        });
        Ok(Turn {
            child,
            out: rx,
            started: Instant::now(),
            limit: Duration::from_secs(cfg.discord.turn_timeout_min.max(1) * 60),
        })
    }

    /// `None` while it runs.
    pub fn poll(&mut self) -> Option<anyhow::Result<TurnResult>> {
        if self.started.elapsed() > self.limit {
            self.kill();
            return Some(Err(anyhow::anyhow!(
                "the orchestrator took more than {} min: stopped",
                self.limit.as_secs() / 60
            )));
        }
        match self.child.try_wait() {
            Ok(Some(status)) => {
                let out = self
                    .out
                    .recv_timeout(Duration::from_secs(5))
                    .unwrap_or_default();
                Some(match parse_result(&out) {
                    Ok(r) => Ok(r),
                    Err(e) if !status.success() => Err(anyhow::anyhow!(
                        "claude failed: {}",
                        crate::agents::summary(&out).unwrap_or_else(|| format!("{e:#}"))
                    )),
                    Err(e) => Err(e),
                })
            }
            Ok(None) => None,
            Err(e) => Some(Err(e.into())),
        }
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// ---------------------------------------------------------------------------------------------
// Agent events

/// An agent finished, waits or failed.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentEvent {
    pub agent: Agent,
    pub from: String,
}

/// States worth telling the owner about.
const NEWS: [&str; 4] = ["done", "waiting", "blocked", "failed"];

/// What changed since `seen` (updated in place). An agent seen for the first time is only recorded,
/// unless it already finished something new since the bot started (not reported: it is old news).
pub fn agent_events(agents: &[Agent], seen: &mut BTreeMap<i64, String>) -> Vec<AgentEvent> {
    let mut out = vec![];
    for a in agents {
        let before = seen.insert(a.id, a.state.clone());
        let Some(from) = before else { continue };
        if from != a.state && NEWS.contains(&a.state.as_str()) {
            out.push(AgentEvent {
                agent: a.clone(),
                from,
            });
        }
    }
    let ids: Vec<i64> = agents.iter().map(|a| a.id).collect();
    seen.retain(|id, _| ids.contains(id));
    out
}

fn event_line(e: &AgentEvent) -> String {
    let a = &e.agent;
    let game = a.game.as_deref().unwrap_or("no game");
    match a.state.as_str() {
        "done" => format!(
            "« {} » ({game}) finished: {}",
            a.name,
            a.last_message.as_deref().unwrap_or("(no summary)")
        ),
        "waiting" | "blocked" => format!(
            "« {} » ({game}) is waiting: {}",
            a.name,
            a.waiting_for.as_deref().unwrap_or("needs you")
        ),
        _ => format!(
            "« {} » ({game}) failed: {}",
            a.name,
            a.last_message.as_deref().unwrap_or("unknown error")
        ),
    }
}

/// The plain message for the owner (no orchestrator).
pub fn notice(events: &[AgentEvent]) -> String {
    events
        .iter()
        .map(|e| {
            let icon = match e.agent.state.as_str() {
                "done" => "✅",
                "failed" => "❌",
                _ => "⏸️",
            };
            format!("{icon} {}", event_line(e))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The orchestrator's prompt for agent events.
pub fn events_prompt(events: &[AgentEvent], paths: &Paths) -> String {
    let mut s = String::from(
        "[RoVibe events] Not written by the owner. Report to the owner what matters, and give the next \
         task when the owner's request is not finished and the next step is clear.\n",
    );
    for e in events {
        s.push_str(&format!("\n- {}", event_line(e)));
        if e.agent.state == "done" {
            if let Some(full) = agents::last_answer(paths, e.agent.id) {
                let short: String = full.chars().take(3000).collect();
                let more = if full.chars().count() > 3000 {
                    " […] (agent_read for the rest)"
                } else {
                    ""
                };
                s.push_str(&format!(
                    "\n  Its last answer:\n  {}{more}",
                    short.replace('\n', "\n  ")
                ));
            }
        }
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Messages waiting for a busy agent

/// Whether a message to `a` must wait: a Claude Code background session at work cannot be typed into.
pub fn must_wait(a: &Agent) -> bool {
    a.backend == "claude-bg" && a.state == "working"
}

pub fn queue(conn: &Connection, agent_id: i64, text: &str) -> anyhow::Result<i64> {
    conn.execute(
        "INSERT INTO agent_outbox (agent_id, text, created_at) VALUES (?1, ?2, ?3)",
        params![agent_id, text, now()],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Messages waiting, oldest first: (id, agent id, text).
pub fn queued(conn: &Connection) -> anyhow::Result<Vec<(i64, i64, String)>> {
    let mut st = conn.prepare("SELECT id, agent_id, text FROM agent_outbox ORDER BY id")?;
    let rows = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Sends `text` to `a` now, or queues it while the agent works. Returns what happened, for the
/// orchestrator.
pub fn send(
    conn: &Connection,
    cfg: &Config,
    paths: &Paths,
    a: &Agent,
    text: &str,
    rovibe: &Path,
) -> anyhow::Result<String> {
    if must_wait(a) {
        queue(conn, a.id, text)?;
        return Ok(format!(
            "« {} » is working: the message will be delivered as soon as its current turn ends",
            a.name
        ));
    }
    let (a, how) = agents::deliver(conn, cfg, paths, a, text, rovibe)?;
    Ok(match how {
        agents::Delivery::Typed => format!("sent to « {} »; it is working on it", a.name),
        agents::Delivery::Resumed => format!(
            "« {} » resumed with the message; it is working on it",
            a.name
        ),
    })
}

/// Delivers the queued messages whose agent is free (several for one agent go as one message).
/// Returns one line per delivery or failure, for the owner.
pub fn flush(
    conn: &Connection,
    cfg: &Config,
    paths: &Paths,
    rovibe: &Path,
) -> anyhow::Result<Vec<String>> {
    let mut by_agent: BTreeMap<i64, (Vec<i64>, Vec<String>)> = BTreeMap::new();
    for (id, agent, text) in queued(conn)? {
        let e = by_agent.entry(agent).or_default();
        e.0.push(id);
        e.1.push(text);
    }
    let mut notes = vec![];
    for (agent_id, (ids, texts)) in by_agent {
        let Ok(a) = agents::get(conn, agent_id) else {
            continue;
        };
        if must_wait(&a) {
            continue;
        }
        let text = texts.join("\n\n");
        let result = agents::deliver(conn, cfg, paths, &a, &text, rovibe);
        for id in &ids {
            conn.execute("DELETE FROM agent_outbox WHERE id = ?1", [id])?;
        }
        notes.push(match result {
            Ok(_) => format!("📨 « {} » got its next task", a.name),
            Err(e) => format!("⚠️ could not give « {} » its next task: {e:#}", a.name),
        });
    }
    Ok(notes)
}

// ---------------------------------------------------------------------------------------------
// The bot's systemd user service

pub const UNIT: &str = "rovibe-discord.service";

fn unit_file() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::util::home_dir().join(".config"))
        .join("systemd/user")
        .join(UNIT)
}

/// The unit's text. The PATH of whoever installs it goes in, since `claude` must be found and the
/// systemd user manager's own PATH is minimal.
pub fn unit_text(rovibe: &Path) -> String {
    let mut path: Vec<String> = std::env::var("PATH")
        .unwrap_or_default()
        .split(':')
        .filter(|p| !p.is_empty())
        .map(String::from)
        .collect();
    let home = crate::util::home_dir();
    for extra in [
        ".local/bin",
        ".claude/local",
        ".npm-global/bin",
        ".cargo/bin",
    ] {
        let p = home.join(extra).to_string_lossy().into_owned();
        if !path.contains(&p) {
            path.push(p);
        }
    }
    for sys in ["/usr/local/bin", "/usr/bin", "/bin"] {
        if !path.iter().any(|p| p == sys) {
            path.push(sys.into());
        }
    }
    let q = |s: &str| format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""));
    let mut env = format!("Environment={}\n", q(&format!("PATH={}", path.join(":"))));
    if let Ok(h) = std::env::var("ROVIBE_HOME") {
        if !h.is_empty() {
            env.push_str(&format!("Environment={}\n", q(&format!("ROVIBE_HOME={h}"))));
        }
    }
    format!(
        "# Written by RoVibe (Discord bot). Turn it off in RoVibe, or: rovibe discord disable\n\
         [Unit]\n\
         Description=RoVibe Discord bot\n\
         After=network-online.target\n\
         Wants=network-online.target\n\n\
         [Service]\n\
         ExecStart={} discord run\n\
         {env}\
         Restart=on-failure\n\
         RestartSec=15\n\n\
         [Install]\n\
         WantedBy=default.target\n",
        q(&rovibe.to_string_lossy())
    )
}

fn systemctl(args: &[&str]) -> anyhow::Result<String> {
    let out = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("running systemctl --user")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    anyhow::ensure!(
        out.status.success() || args.first() == Some(&"is-active"),
        "systemctl --user {}: {}",
        args.join(" "),
        text.trim()
    );
    Ok(text.trim().to_string())
}

/// Installs and (re)starts the service; it starts again with the session.
pub fn service_enable(rovibe: &Path) -> anyhow::Result<()> {
    let f = unit_file();
    std::fs::create_dir_all(f.parent().context("no systemd folder")?)?;
    crate::util::write_atomic(&f, unit_text(rovibe).as_bytes())?;
    systemctl(&["daemon-reload"])?;
    systemctl(&["enable", UNIT])?;
    systemctl(&["restart", UNIT])?;
    Ok(())
}

/// Stops the service and keeps it from starting again (the unit file is removed).
pub fn service_disable() -> anyhow::Result<()> {
    let f = unit_file();
    if f.exists() {
        let _ = systemctl(&["disable", "--now", UNIT]);
        std::fs::remove_file(&f)?;
        let _ = systemctl(&["daemon-reload"]);
    }
    Ok(())
}

/// `active`, `inactive`, `failed`… or `not installed`.
pub fn service_state() -> String {
    if !unit_file().exists() {
        return "not installed".into();
    }
    systemctl(&["is-active", UNIT]).unwrap_or_else(|_| "unknown".into())
}

/// What the running bot last reported (`status.json`): connected, its name, the last error.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BotStatus {
    pub pid: u32,
    pub connected: bool,
    pub bot_name: Option<String>,
    pub error: Option<String>,
    pub updated_at: i64,
    /// An orchestrator turn is running.
    pub busy: bool,
}

pub fn status_file(paths: &Paths) -> PathBuf {
    dir(paths).join("status.json")
}

pub fn read_status(paths: &Paths) -> Option<BotStatus> {
    std::fs::read_to_string(status_file(paths))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

pub fn write_status(paths: &Paths, s: &BotStatus) {
    let _ = std::fs::create_dir_all(dir(paths));
    if let Ok(t) = serde_json::to_string_pretty(s) {
        let _ = crate::util::write_atomic(&status_file(paths), t.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn agent(id: i64, state: &str) -> Agent {
        Agent {
            id,
            name: format!("g-{id}"),
            game_id: Some(1),
            game: Some("g".into()),
            task: None,
            cwd: None,
            worktree: None,
            backend: "claude-bg".into(),
            handle: None,
            session_id: None,
            model: None,
            state: state.into(),
            waiting_for: None,
            last_message: Some("built the shop".into()),
            started_at: None,
            updated_at: None,
            ended_at: None,
            archived_at: None,
        }
    }

    #[test]
    fn events_are_changes_into_news() {
        let mut seen = BTreeMap::new();
        // First sight: recorded only.
        assert!(agent_events(&[agent(1, "done"), agent(2, "working")], &mut seen).is_empty());
        let ev = agent_events(&[agent(1, "done"), agent(2, "done")], &mut seen);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].agent.id, 2);
        assert_eq!(ev[0].from, "working");
        // Same state again: nothing. Working is not news.
        assert!(agent_events(&[agent(1, "done"), agent(2, "working")], &mut seen).is_empty());
        let ev = agent_events(&[agent(2, "waiting")], &mut seen);
        assert_eq!(ev.len(), 1);
        // Agents that are gone are forgotten.
        assert!(!seen.contains_key(&1));
        assert!(notice(&ev).starts_with("⏸️"));
    }

    #[test]
    fn result_parsing() {
        let r = parse_result(
            "warning: something\n{\"type\":\"result\",\"subtype\":\"success\",\"is_error\":false,\
             \"result\":\"Two agents work.\",\"session_id\":\"abc\"}\n",
        )
        .unwrap();
        assert_eq!(r.text, "Two agents work.");
        assert_eq!(r.session_id.as_deref(), Some("abc"));
        assert!(!r.is_error);
        let r = parse_result(r#"{"type":"result","subtype":"error_max_turns","session_id":"x"}"#)
            .unwrap();
        assert!(r.is_error);
        assert!(parse_result("no json here").is_err());
    }

    #[test]
    fn settings_allow_only_reading_and_agents() {
        let s = settings(None);
        let allow: Vec<&str> = s["permissions"]["allow"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(allow.contains(&"mcp__rovibe-orchestrator"));
        assert!(allow.contains(&"mcp__rovibe__memory_search"));
        assert!(
            !allow
                .iter()
                .any(|a| a.contains("publish") || a.contains("lock_acquire"))
        );
        assert!(
            s["permissions"]["deny"]
                .as_array()
                .unwrap()
                .contains(&json!("Bash"))
        );
        let m = mcp_config(Path::new("/usr/bin/rovibe"), Some("/tmp/h"));
        assert_eq!(
            m["mcpServers"][SERVER]["args"],
            json!(["mcp", "--orchestrator"])
        );
        assert_eq!(m["mcpServers"]["rovibe"]["env"]["ROVIBE_HOME"], "/tmp/h");
    }

    #[test]
    fn outbox_waits_for_busy_background_sessions_only() {
        assert!(must_wait(&agent(1, "working")));
        assert!(!must_wait(&agent(1, "done")));
        let mut t = agent(1, "working");
        t.backend = "tmux".into();
        assert!(!must_wait(&t));
    }

    #[test]
    fn unit_names_the_program_and_path() {
        let u = unit_text(Path::new("/home/me/.local/bin/rovibe"));
        assert!(u.contains("ExecStart=\"/home/me/.local/bin/rovibe\" discord run"));
        assert!(u.contains("Environment=\"PATH="));
        assert!(u.contains("WantedBy=default.target"));
    }
}

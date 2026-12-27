//! The day's journal in plain words: what the team did since local midnight (the window's "Today"
//! page). Only what a person cares about is kept; locks, timers and the like stay in `rovibe journal`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::paths::Paths;
use crate::tr_noop;
use crate::usage::{self, Usage};

/// What an action means, in English (translated where shown), and the counter it adds to.
fn phrase(action: &str, d: &Value) -> Option<(&'static str, Option<&'static str>)> {
    Some(match action {
        "agent.start" => (tr_noop!("started a session"), Some(tr_noop!("Sessions"))),
        "checks.passed" => (
            tr_noop!("finished with every check passed"),
            Some(tr_noop!("Checks passed")),
        ),
        "checks.gave_up" => (tr_noop!("stopped with checks still failing"), None),
        "studio.test" if d["ok"] == Value::Bool(true) => (
            tr_noop!("ran a play test: passed"),
            Some(tr_noop!("Play tests")),
        ),
        "studio.test" => (
            tr_noop!("ran a play test: failed"),
            Some(tr_noop!("Play tests")),
        ),
        "studio.multiplayer" if d["ok"] == Value::Bool(true) => (
            tr_noop!("ran a multiplayer test: passed"),
            Some(tr_noop!("Play tests")),
        ),
        "studio.multiplayer" => (
            tr_noop!("ran a multiplayer test: failed"),
            Some(tr_noop!("Play tests")),
        ),
        "studio.multiplayer_allowed" => (tr_noop!("allowed a multiplayer test"), None),
        "studio.multiplayer_refused" => (tr_noop!("refused a multiplayer test"), None),
        "studio.perf" => (tr_noop!("measured the game's performance"), None),
        "studio.fuzz" => (tr_noop!("attacked the game's remotes"), None),
        "studio.ask" => (tr_noop!("asked the team from Studio"), None),
        "place.published" => (
            tr_noop!("published to players"),
            Some(tr_noop!("Publishes")),
        ),
        "place.saved" => (tr_noop!("saved a version on Roblox"), None),
        "assets.generated" => (tr_noop!("made a new asset"), Some(tr_noop!("Assets"))),
        "assets.use" => (tr_noop!("reused an asset"), Some(tr_noop!("Assets"))),
        "memory.write" => (tr_noop!("wrote in the game memory"), None),
        "feedback.replied" => (tr_noop!("answered a player"), None),
        "team.hire" => (tr_noop!("hired someone"), None),
        "team.mission_undo" => (tr_noop!("undid a mission's changes"), None),
        "team.mission_send_back" => (tr_noop!("sent a mission back"), None),
        "game.add" => (tr_noop!("added a game"), None),
        _ => return None,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct Line {
    pub at: i64,
    /// Who: an employee's or agent's name; `None`: the user ("You"), `Some("RoVibe")` for the system.
    pub who: Option<String>,
    pub what: &'static str,
    pub game: Option<String>,
    /// A few words from the entry (the task, the checks…), untranslated.
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Person {
    pub name: String,
    pub sessions: u64,
    pub usage: Usage,
    /// The models their sessions ran on (`opus`, `sonnet`…), when RoVibe chose one.
    pub models: Vec<String>,
    /// Their tools, the ones that filled their conversations most first.
    pub tools: Vec<usage::ToolCost>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Digest {
    pub since: i64,
    /// Counter (English, translated where shown) and its value, in a fixed order.
    pub counts: Vec<(&'static str, u64)>,
    /// Newest first.
    pub lines: Vec<Line>,
    /// Who worked today and what it cost.
    pub people: Vec<Person>,
    /// Every session's tools together, the biggest answers first.
    pub tools: Vec<usage::ToolCost>,
}

fn detail(action: &str, d: &Value) -> String {
    let s = match action {
        "agent.start" => d["task"].as_str().unwrap_or_default().to_string(),
        "checks.passed" => d["checks"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default(),
        "studio.test" => d["scenario"].as_str().unwrap_or_default().to_string(),
        "memory.write" => d["note"].as_str().unwrap_or_default().to_string(),
        _ => String::new(),
    };
    let s = s.lines().next().unwrap_or_default().trim().to_string();
    if s.chars().count() > 90 {
        format!("{}…", s.chars().take(90).collect::<String>())
    } else {
        s
    }
}

/// What happened since `since` (local midnight for "today").
pub fn digest(
    conn: &rusqlite::Connection,
    paths: &Paths,
    env: Option<&crate::config::Environment>,
    since: i64,
) -> anyhow::Result<Digest> {
    let entries = crate::journal::recent(conn, None, since, 2000)?;
    let agents = crate::agents::list(conn, true, None)?;
    let games: BTreeMap<i64, String> = crate::games::list(conn, None)?
        .into_iter()
        .map(|g| (g.id, g.name))
        .collect();
    // An agent's display name: its employee's, else its own.
    let name_of = |label: &str| -> String {
        let n = label.strip_prefix("agent:").unwrap_or(label);
        agents
            .iter()
            .find(|a| a.name == n)
            .and_then(|a| a.employee.clone())
            .map(|e| {
                if let Some(emp) = env.and_then(|env| crate::team::get(env, &e).ok()) {
                    return emp.profile.name;
                }
                let mut c = e.chars();
                c.next()
                    .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                    .unwrap_or(e)
            })
            .unwrap_or_else(|| n.to_string())
    };
    let order = [
        tr_noop!("Sessions"),
        tr_noop!("Checks passed"),
        tr_noop!("Play tests"),
        tr_noop!("Publishes"),
        tr_noop!("Assets"),
    ];
    let mut counts: BTreeMap<&'static str, u64> = BTreeMap::new();
    let mut lines = vec![];
    for e in &entries {
        let Some((what, counter)) = phrase(&e.action, &e.detail) else {
            continue;
        };
        if let Some(c) = counter {
            *counts.entry(c).or_default() += 1;
        }
        let who = match e.actor.as_str() {
            "user" => None,
            "system" => Some("RoVibe".to_string()),
            a => Some(name_of(a)),
        };
        // agent.start is logged by whoever started it: the session's own name says more.
        let who = if e.action == "agent.start" {
            e.detail["name"].as_str().map(&name_of).or(who)
        } else {
            who
        };
        lines.push(Line {
            at: e.at,
            who,
            what,
            game: e.game_id.and_then(|g| games.get(&g).cloned()),
            detail: detail(&e.action, &e.detail),
        });
    }
    // Who worked: sessions started or active today.
    let mut tools: Vec<usage::ToolCost> = vec![];
    let mut people: BTreeMap<String, Person> = BTreeMap::new();
    for a in agents
        .iter()
        .filter(|a| a.updated_at.or(a.started_at).unwrap_or(0) >= since)
    {
        let name = name_of(&a.label());
        let p = people.entry(name.clone()).or_insert(Person {
            name,
            sessions: 0,
            usage: Usage::default(),
            models: vec![],
            tools: vec![],
        });
        p.sessions += 1;
        p.usage.add(&usage::of_agent(paths, a));
        if let Some(m) = a.model.as_ref().filter(|m| !p.models.contains(m)) {
            p.models.push(m.clone());
        }
        let t = usage::tools_of_agent(paths, a);
        usage::add_tools(&mut p.tools, &t);
        usage::add_tools(&mut tools, &t);
    }
    let mut people: Vec<Person> = people.into_values().collect();
    people.sort_by_key(|p| std::cmp::Reverse(p.usage.tokens()));
    Ok(Digest {
        since,
        counts: order
            .iter()
            .map(|k| (*k, counts.get(k).copied().unwrap_or(0)))
            .collect(),
        lines,
        people,
        tools,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_day_in_words() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::under(t.path());
        let conn = crate::db::open_in_memory().unwrap();
        let a = crate::agents::create(
            &conn,
            &crate::agents::NewAgent {
                name: "lea-3".into(),
                backend: "claude-bg".into(),
                employee: Some("lea".into()),
                ..Default::default()
            },
            crate::util::now(),
        )
        .unwrap();
        crate::journal::log(
            &conn,
            "user",
            None,
            "agent.start",
            &json!({ "agent": a.id, "name": "lea-3", "task": "Make the shop\nwith three boats" }),
        )
        .unwrap();
        crate::journal::log(
            &conn,
            "agent:lea-3",
            None,
            "checks.passed",
            &json!({ "checks": ["types", "playtest"] }),
        )
        .unwrap();
        crate::journal::log(
            &conn,
            "agent:lea-3",
            None,
            "studio.test",
            &json!({ "ok": false }),
        )
        .unwrap();
        crate::journal::log(&conn, "agent:lea-3", None, "lock.acquired", &json!({})).unwrap();
        let d = digest(&conn, &paths, None, 0).unwrap();
        assert_eq!(d.lines.len(), 3, "{:?}", d.lines);
        assert_eq!(d.lines[0].what, "ran a play test: failed");
        assert_eq!(d.lines[1].detail, "types, playtest");
        assert_eq!(d.lines[2].who.as_deref(), Some("Lea"));
        assert_eq!(d.lines[2].detail, "Make the shop");
        assert_eq!(d.counts[0], ("Sessions", 1));
        assert_eq!(d.counts[2], ("Play tests", 1));
        assert_eq!(d.people.len(), 1);
        assert_eq!(d.people[0].name, "Lea");
    }
}

//! What the memory does on the Claude Code hooks of an agent RoVibe started, so that nothing depends on
//! the agent remembering to write things down:
//!
//! - `UserPromptSubmit`: the notes that match the message come with it (memory::recall);
//! - `Stop`: the agent's last answer becomes its session report (the pile on the desk), and the
//!   session goes into the word-for-word archive (at most every few minutes);
//! - `PreCompact`: the session is archived before Claude shortens it, the summary is told what to
//!   keep, and a session on a mission leaves its handover note (RELAIS.md, read again with the
//!   briefing once the conversation is shortened);
//! - `SessionEnd`: last archive and handover note, and an employee's coffee break starts when it is due.
//!
//! A failure here never stops the agent: errors are printed to stderr (Claude Code logs them).

use std::path::Path;

use serde_json::{Value, json};

use crate::agents::Agent;
use crate::config::{Config, Environment};
use crate::team;
use crate::util::now;

/// The archive of a working session is refreshed at most this often on `Stop`.
const ARCHIVE_EVERY_S: i64 = 10 * 60;

/// What the summary of a compaction must keep (Claude Code takes a `PreCompact` hook's output as
/// instructions for it).
pub const COMPACT_KEEP: &str = "When you summarise, keep: the goal of the current task and what is left to do; \
decisions taken and why; the files changed; every correction or preference the user gave (how they want \
things done); open problems and what was tried. Drop tool output that is no longer needed.";

fn env_of<'a>(conn: &rusqlite::Connection, cfg: &'a Config, a: &Agent) -> Option<&'a Environment> {
    let g = crate::games::get(conn, a.game.as_deref()?).ok()?;
    cfg.environment(&g.environment)
}

fn employee<'a>(env: &Environment, a: &'a Agent) -> Option<&'a str> {
    a.employee
        .as_deref()
        .filter(|e| team::current(env, e).is_ok())
}

/// Archives the session when its archive is older than `every_s` (0: always).
fn archive(
    conn: &rusqlite::Connection,
    cfg: &Config,
    env: &Environment,
    a: &Agent,
    input: &Value,
    every_s: i64,
) {
    if !cfg.memory.archives {
        return;
    }
    let (Some(sid), Some(t)) = (
        input["session_id"].as_str(),
        input["transcript_path"].as_str(),
    ) else {
        return;
    };
    if every_s > 0 {
        let d = team::owner_dir(env, employee(env, a)).join("archives");
        let short: String = sid
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .take(12)
            .collect();
        let recent = std::fs::read_dir(&d).ok().and_then(|rd| {
            rd.flatten()
                .find(|e| {
                    e.file_name()
                        .to_string_lossy()
                        .ends_with(&format!("-{short}.txt"))
                })
                .map(|e| now() - team::mtime_s(&e.path()) < every_s)
        });
        if recent == Some(true) {
            return;
        }
    }
    let s = team::Session {
        id: sid,
        game: a.game.as_deref(),
        agent: Some(&a.name),
        employee: employee(env, a),
    };
    if let Err(e) = team::archive_session(conn, env, &s, Path::new(t)) {
        eprintln!("rovibe: session not archived: {e:#}");
    }
}

/// The handover note of a session on a mission (`missions/<id>/RELAIS.md`), from its transcript.
fn relay(cfg: &Config, env: &Environment, a: &Agent, input: &Value, why: &str) {
    let (Some(slug), Some(id), Some(t)) = (
        employee(env, a),
        a.mission.as_deref(),
        input["transcript_path"].as_str(),
    ) else {
        return;
    };
    let Ok(jsonl) = std::fs::read_to_string(t) else {
        return;
    };
    let previous = team::read_relay(env, slug, id).ok().flatten();
    let Some(text) = team::relay_from_transcript(&jsonl, previous.as_deref(), why) else {
        return;
    };
    if let Err(e) = team::write_relay(env, slug, id, &text, cfg.memory.git) {
        eprintln!("rovibe: handover note not written: {e:#}");
    }
}

/// Archives `a`'s conversation and writes its mission's handover note now, from its transcript, before
/// RoVibe ends the session itself (`why` says when, in the note): a session moved to another model goes
/// on from that note, not from the old conversation, and a conversation the user closed is in the
/// archives for the coffee break.
pub fn hand_over(
    conn: &rusqlite::Connection,
    cfg: &Config,
    env: &Environment,
    a: &Agent,
    transcript: &Path,
    why: &str,
) {
    let input = serde_json::json!({
        "session_id": a.session_id.clone(),
        "transcript_path": transcript.to_string_lossy(),
    });
    archive(conn, cfg, env, a, &input, 0);
    relay(cfg, env, a, &input, why);
}

/// The report of the session: the task and the agent's last answer.
fn report(env: &Environment, a: &Agent, input: &Value) {
    let Some(text) = input["last_assistant_message"]
        .as_str()
        .filter(|t| !t.trim().is_empty())
    else {
        return;
    };
    let Some(sid) = input["session_id"].as_str().or(a.session_id.as_deref()) else {
        return;
    };
    let owner = match employee(env, a) {
        Some(e) => team::dir(env, e),
        None => match team::ensure_common(env) {
            Ok(d) => d,
            Err(_) => return,
        },
    };
    let title = a
        .task
        .as_deref()
        .and_then(crate::agents::summary)
        .unwrap_or_else(|| format!("Session of {}", a.name));
    let r = team::Report {
        key: sid.to_string(),
        title: title.chars().take(90).collect(),
        game: a.game.clone(),
        agent: Some(a.name.clone()),
        task: a.task.clone(),
        body: text.to_string(),
    };
    if let Err(e) = team::write_report(&owner, &r) {
        eprintln!("rovibe: report not written: {e:#}");
    }
}

/// Handles one hook event for the memory. Returns what the hook prints, if anything.
pub fn on_hook(
    conn: &rusqlite::Connection,
    cfg: &Config,
    a: &Agent,
    input: &Value,
    rovibe: &Path,
) -> Option<String> {
    let env = env_of(conn, cfg, a)?;
    match input["hook_event_name"].as_str()? {
        "UserPromptSubmit" => {
            if !cfg.memory.recall {
                return None;
            }
            let prompt = input["prompt"].as_str()?.trim();
            // A colleague's message: their words, without RoVibe's lines around them.
            let theirs: Vec<String> = crate::teamtalk::parse(prompt)
                .into_iter()
                .map(|m| m.text)
                .collect();
            let theirs = theirs.join("\n");
            let prompt = if theirs.is_empty() { prompt } else { &theirs };
            if prompt.starts_with('/') || prompt.chars().count() < 8 {
                return None;
            }
            let hits = crate::semantic::recall(
                conn,
                cfg,
                env,
                prompt,
                a.game.as_deref(),
                employee(env, a),
            )
            .map_err(|e| eprintln!("rovibe: memory recall failed: {e:#}"))
            .ok()?;
            for h in &hits {
                let _ = crate::memory::count_use(conn, &env.name, &h.note.path, true);
            }
            let ctx = crate::memory::recall_context(&hits)?;
            Some(
                json!({ "hookSpecificOutput": { "hookEventName": "UserPromptSubmit", "additionalContext": ctx } })
                    .to_string(),
            )
        }
        "PreCompact" => {
            archive(conn, cfg, env, a, input, 0);
            relay(cfg, env, a, input, "before the conversation was shortened");
            Some(COMPACT_KEEP.to_string())
        }
        "Stop" => {
            // An answer to a colleague goes to them, not on the user's pile (nor over a mission's report).
            if !crate::teamtalk::colleague_turn(conn, a.id) {
                report(env, a, input);
            }
            archive(conn, cfg, env, a, input, ARCHIVE_EVERY_S);
            crate::semantic::spawn_if_due(cfg, env, rovibe);
            None
        }
        "SessionEnd" => {
            archive(conn, cfg, env, a, input, 0);
            relay(cfg, env, a, input, "when the previous session ended");
            crate::semantic::spawn_if_due(cfg, env, rovibe);
            if let Some(slug) = employee(env, a) {
                if let Ok(e) = team::current(env, slug) {
                    if crate::coffee::due(cfg, env, &e, now()) {
                        if let Err(err) = crate::coffee::spawn(rovibe, slug) {
                            eprintln!("rovibe: {err:#}");
                        }
                    }
                }
            }
            None
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{self, WriteNote};

    #[test]
    fn recall_report_and_archive() {
        let (conn, mut cfg, d) = memory::tests::setup();
        cfg.memory.coffee = false;
        cfg.memory.semantic = false;
        let env = cfg.environments[0].clone();
        team::hire(
            &env,
            &team::Hire {
                name: "Léa".into(),
                expectation: "Sois propre.".into(),
                ..team::Hire::default()
            },
            "fr",
            false,
        )
        .unwrap();
        memory::write(
            &conn,
            &cfg,
            &env,
            &WriteNote {
                note: "Boutique".into(),
                game: Some("boat-race".into()),
                kind: Some("system".into()),
                body: "La boutique vend des skins de bateau contre des pièces; prix dans Economy."
                    .into(),
                author: "user".into(),
                ..WriteNote::default()
            },
        )
        .unwrap();
        let g = crate::games::get(&conn, "boat-race").unwrap();
        let mut a = crate::agents::create(
            &conn,
            &crate::agents::NewAgent {
                name: "lea".into(),
                game_id: Some(g.id),
                task: Some("Ajoute des skins à la boutique".into()),
                backend: "claude-bg".into(),
                employee: Some("lea".into()),
                ..Default::default()
            },
            now(),
        )
        .unwrap();
        let rv = Path::new("/nonexistent/rovibe");
        let out = on_hook(
            &conn,
            &cfg,
            &a,
            &json!({"hook_event_name": "UserPromptSubmit", "prompt": "ajoute des skins dans la boutique"}),
            rv,
        )
        .unwrap();
        let v: Value = serde_json::from_str(&out).unwrap();
        let ctx = v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.contains("[[boat-race/Boutique|Boutique]]"), "{ctx}");
        let recalls: i64 = conn
            .query_row(
                "SELECT recalls FROM memory_note WHERE path = 'boat-race/Boutique'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(recalls, 1);
        // Nothing relevant, a slash command or a short message: no context.
        for p in ["le ciel est bleu aujourd'hui", "/clear", "ok"] {
            assert!(
                on_hook(
                    &conn,
                    &cfg,
                    &a,
                    &json!({"hook_event_name": "UserPromptSubmit", "prompt": p}),
                    rv
                )
                .is_none(),
                "{p}"
            );
        }
        cfg.memory.recall = false;
        assert!(
            on_hook(
                &conn,
                &cfg,
                &a,
                &json!({"hook_event_name": "UserPromptSubmit", "prompt": "skins boutique"}),
                rv
            )
            .is_none()
        );

        let t = d.path().join("t.jsonl");
        std::fs::write(&t, r#"{"type":"user","message":{"content":"Ajoute des skins dorés"},"timestamp":"2026-12-16T10:00:00Z"}"#).unwrap();
        let stop = json!({"hook_event_name": "Stop", "session_id": "abc-123", "transcript_path": t, "last_assistant_message": "Fait : 3 skins dorés."});
        assert!(on_hook(&conn, &cfg, &a, &stop, rv).is_none());
        let rs = team::reports(&env, "lea").unwrap();
        assert_eq!(rs.len(), 1);
        assert_eq!(rs[0].title, "Ajoute des skins à la boutique");
        assert_eq!(team::archives_since(&env, "lea", 0).len(), 1);
        let keep = on_hook(&conn, &cfg, &a, &json!({"hook_event_name": "PreCompact", "session_id": "abc-123", "transcript_path": t}), rv).unwrap();
        assert!(keep.contains("correction"));
        assert_eq!(
            team::recall_archives(&conn, &env, "skins dorés", Some("lea"), None, 5)
                .unwrap()
                .len(),
            1
        );
        // An agent without an employee: the common folder.
        a.employee = None;
        on_hook(
            &conn,
            &cfg,
            &a,
            &json!({"hook_event_name": "Stop", "session_id": "zz-9", "transcript_path": t, "last_assistant_message": "ok"}),
            rv,
        );
        assert_eq!(team::reports(&env, team::COMMON).unwrap().len(), 1);
        on_hook(
            &conn,
            &cfg,
            &a,
            &json!({"hook_event_name": "SessionEnd", "session_id": "zz-9", "transcript_path": t}),
            rv,
        );
    }
}

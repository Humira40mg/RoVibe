//! Agents (plan §5): Claude Code sessions started for a game, and what they are doing.
//!
//! An agent is a Claude Code background session (`claude --bg`, the default) or, as a fallback, plain
//! `claude` inside a detached tmux session. RoVibe picks the session id itself (`--session-id`), so the
//! hooks Claude runs (`rovibe agent hook --agent <id>`) and `claude agents --json` both point back to the
//! row here. Hooks are passed per session with `--settings <file>`: the user's own Claude settings are
//! never edited to run agents.
//!
//! Other agent CLIs (Codex, OpenCode, your own profiles, see `config::CliProfile`) run in a detached tmux
//! session too; their `backend` is the CLI's name. They get RoVibe's MCP servers on their command line or
//! environment and the brief and memory briefing in their first message, but no hooks: their state is
//! `working` until their tmux session ends, or what they report with the `agent_status` tool.
//!
//! States: `working` (busy), `waiting` (needs you: permission, question, dialog), `done` (finished its
//! turn), `failed` (API error or did not start), `stopped` (process gone; `attach` resumes it).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::Config;
use crate::games::{self, Game};
use crate::paths::Paths;
use crate::util::{now, slugify};

pub const STATES: [&str; 6] = ["working", "waiting", "done", "blocked", "failed", "stopped"];
/// States in which an agent may still change on its own.
pub const ACTIVE: [&str; 3] = ["working", "waiting", "blocked"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Agent {
    pub id: i64,
    pub name: String,
    pub game_id: Option<i64>,
    /// Slug of the game.
    pub game: Option<String>,
    pub task: Option<String>,
    /// Folder the session was started in.
    pub cwd: Option<String>,
    /// Where it really works when Claude moved it to a worktree.
    pub worktree: Option<String>,
    /// `claude-bg` or `tmux`.
    pub backend: String,
    /// What `claude attach` / `tmux attach -t` take.
    pub handle: Option<String>,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub state: String,
    pub waiting_for: Option<String>,
    /// One-line summary of its last answer (or the error).
    pub last_message: Option<String>,
    pub started_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub ended_at: Option<i64>,
    /// When it was archived (by hand, or idle for `[agents] archive_after_h`); `None`: in the list.
    pub archived_at: Option<i64>,
    /// The employee it works as (team.rs), whose memory and playbook it gets.
    pub employee: Option<String>,
    /// The employee's mission this session works on (`missions/<id>`).
    pub mission: Option<String>,
}

impl Agent {
    /// How the agent appears in locks and the journal.
    pub fn label(&self) -> String {
        format!("agent:{}", self.name)
    }

    pub fn is_active(&self) -> bool {
        ACTIVE.contains(&self.state.as_str())
    }

    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

const SELECT: &str = "SELECT a.id, a.name, a.game_id, g.slug, a.task, a.cwd, a.worktree, a.backend, \
     a.handle, a.claude_session_id, a.model, a.state, a.waiting_for, a.last_message, a.started_at, \
     a.updated_at, a.ended_at, a.archived_at, a.employee, a.mission FROM agent a LEFT JOIN game g ON g.id = a.game_id";

fn from_row(r: &Row) -> rusqlite::Result<Agent> {
    Ok(Agent {
        id: r.get(0)?,
        name: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
        game_id: r.get(2)?,
        game: r.get(3)?,
        task: r.get(4)?,
        cwd: r.get(5)?,
        worktree: r.get(6)?,
        backend: r.get(7)?,
        handle: r.get(8)?,
        session_id: r.get(9)?,
        model: r.get(10)?,
        state: r.get(11)?,
        waiting_for: r.get(12)?,
        last_message: r.get(13)?,
        started_at: r.get(14)?,
        updated_at: r.get(15)?,
        ended_at: r.get(16)?,
        archived_at: r.get(17)?,
        employee: r.get(18)?,
        mission: r.get(19)?,
    })
}

/// Agents, newest first. Without `all`, archived ones are left out.
pub fn list(conn: &Connection, all: bool, game_id: Option<i64>) -> anyhow::Result<Vec<Agent>> {
    let sql = format!(
        "{SELECT} WHERE (?1 IS NULL OR a.game_id = ?1) AND (?2 OR a.archived_at IS NULL) \
         ORDER BY a.id DESC"
    );
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(params![game_id, all], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Archived agents, most recently archived first.
pub fn archived(conn: &Connection, game_id: Option<i64>) -> anyhow::Result<Vec<Agent>> {
    let sql = format!(
        "{SELECT} WHERE (?1 IS NULL OR a.game_id = ?1) AND a.archived_at IS NOT NULL \
         ORDER BY a.archived_at DESC, a.id DESC"
    );
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(params![game_id], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// True when some agent (archived or not) may still change on its own.
pub fn any_active(conn: &Connection) -> bool {
    conn.query_row(
        "SELECT 1 FROM agent WHERE state IN ('working','waiting','blocked') LIMIT 1",
        [],
        |_| Ok(()),
    )
    .optional()
    .is_ok_and(|r| r.is_some())
}

/// States in which a session is still open: busy, waiting for the user, or idle after its turn (`done`:
/// it still takes messages).
pub const OPEN: [&str; 4] = ["working", "waiting", "blocked", "done"];

/// The employee's open session, newest first (an archived one only while it still works). One
/// employee works in one session at a time: their memory, playbook and reports are written by it.
pub fn open_session(conn: &Connection, employee: &str) -> anyhow::Result<Option<Agent>> {
    Ok(conn
        .query_row(
            &format!(
                "{SELECT} WHERE a.employee = ?1 AND a.state IN ('working','waiting','blocked','done') \
                 AND (a.archived_at IS NULL OR a.state IN ('working','waiting','blocked')) \
                 ORDER BY a.id DESC LIMIT 1"
            ),
            [employee],
            from_row,
        )
        .optional()?)
}

/// Refuses a second session for an employee who already works in one (busy or waiting for the user),
/// and closes their idle one (its conversation is kept: `rovibe agent attach` resumes it).
fn one_session_per_employee(conn: &Connection, employee: &str, name: &str) -> anyhow::Result<()> {
    let Some(mut a) = open_session(conn, employee)? else {
        return Ok(());
    };
    if a.is_active() {
        // It may have ended without RoVibe seeing it (a restart): ask Claude Code and tmux first.
        let _ = sync_all(conn);
        a = match open_session(conn, employee)? {
            Some(a) => a,
            None => return Ok(()),
        };
    }
    if a.is_active() {
        bail!(
            "{name} already works in the session « {} » ({}): open that one, or stop it first \
             (`rovibe agent stop {}`). An employee works in one session at a time.",
            a.name,
            a.state,
            a.name
        );
    }
    stop(conn, &a)?;
    Ok(())
}

/// What [`switch_work`] did.
#[derive(Debug, Clone, Serialize)]
pub struct Switched {
    pub employee: crate::team::Employee,
    /// The session that went on with the new model (None: the change waits for their next session).
    pub session: Option<Agent>,
    /// The session that was ended for it.
    pub ended: Option<String>,
}

/// Changes how an employee works (`model`, `effort`: Some("") or "auto" back to RoVibe's pick).
///
/// With `now` and a session running, the session moves to the new settings without carrying its
/// conversation over: continuing the same conversation on another model would read all of it again,
/// uncached. The conversation is archived and the mission's handover note written from it, the session
/// ends, and a new one goes on with the same mission (or a new chat) reading that note. Without `now`, the
/// next session uses the new settings.
#[allow(clippy::too_many_arguments)]
pub fn switch_work(
    conn: &Connection,
    cfg: &Config,
    paths: &Paths,
    env: &crate::config::Environment,
    slug: &str,
    model: Option<String>,
    effort: Option<String>,
    now: bool,
    rovibe: &Path,
) -> anyhow::Result<Switched> {
    let employee = crate::team::update_profile(
        env,
        slug,
        &crate::team::ProfileUpdate {
            model,
            effort,
            ..Default::default()
        },
        cfg.memory.git,
    )?;
    let running = match open_session(conn, slug)? {
        Some(a) if now && a.is_active() => a,
        _ => {
            return Ok(Switched {
                employee,
                session: None,
                ended: None,
            });
        }
    };
    let game = running
        .game
        .as_deref()
        .context("the running session has no game")?;
    let g = crate::games::get(conn, game)?;
    if let Some(t) = transcript_path(paths, running.id).filter(|t| t.is_file()) {
        crate::memhooks::hand_over(
            conn,
            cfg,
            env,
            &running,
            &t,
            "when the employee moved to another model",
        );
    }
    stop(conn, &running)?;
    let o = match &running.mission {
        Some(id) => StartOptions {
            employee: Some(slug.to_string()),
            mission: Some(id.clone()),
            ..Default::default()
        },
        None => StartOptions {
            employee: Some(slug.to_string()),
            chat: true,
            task: SWITCHED_CHAT.into(),
            ..Default::default()
        },
    };
    let a = start(conn, cfg, paths, &g, &o, rovibe)?;
    Ok(Switched {
        employee,
        session: Some(a),
        ended: Some(running.name),
    })
}

/// First message of a chat that moved to another model.
pub const SWITCHED_CHAT: &str = "Your model or effort was just changed, so this is a new conversation. \
The previous one is archived: search it with memory_recall if the user refers to it. Say in one line that \
you are ready, then wait for the user's message.";

/// What [`resolve_waiting`] did.
#[derive(Debug, Clone, Serialize)]
pub struct Resolved {
    /// The session, now stopped (its conversation is kept: a message resumes it).
    pub agent: Agent,
    /// Whether their coffee break started.
    pub coffee: bool,
}

/// The user has nothing more to say to an employee who waits for them: their conversation is archived
/// and its mission's handover note written (the mission stays open), the session stops, and they go on
/// their coffee break at once (unless coffee breaks are off, or one already runs), whatever
/// `coffee_min_hours` and `coffee_after_sessions` say. Only a session that waits for the user: one
/// that works is stopped with `agent stop`.
pub fn resolve_waiting(
    conn: &Connection,
    cfg: &Config,
    paths: &Paths,
    env: &crate::config::Environment,
    slug: &str,
    rovibe: &Path,
) -> anyhow::Result<Resolved> {
    let e = crate::team::current(env, slug)?;
    let name = &e.profile.name;
    let a = match open_session(conn, slug)? {
        Some(a) if matches!(a.state.as_str(), "waiting" | "blocked") => a,
        Some(a) if a.state == "working" => bail!(
            "{name} is working, not waiting for you (stop them with `rovibe agent stop {}`)",
            a.name
        ),
        _ => bail!("{name} is not waiting for you"),
    };
    if let Some(t) = transcript_path(paths, a.id) {
        crate::memhooks::hand_over(
            conn,
            cfg,
            env,
            &a,
            &t,
            "when the user closed the conversation",
        );
    }
    let agent = stop(conn, &a)?;
    crate::journal::log(
        conn,
        "user",
        a.game_id,
        "agent.resolve",
        &json!({ "agent": a.id, "name": a.name, "employee": slug }),
    )?;
    let memory = cfg.memory.coffee && !crate::coffee::pending(env, &e).is_empty();
    let what: Option<&[&str]> = match (memory, cfg.memory.reports) {
        (true, _) => Some(&[]),
        (false, true) => Some(&["--report"]),
        (false, false) => None,
    };
    let coffee = what.is_some_and(|args| {
        !crate::coffee::running(&e.dir)
            && crate::coffee::spawn(rovibe, slug, args)
                .map_err(|err| eprintln!("rovibe: {err:#}"))
                .is_ok()
    });
    Ok(Resolved { agent, coffee })
}

/// Archives (`true`) or brings back (`false`) an agent. Returns it, unchanged when it already was.
pub fn set_archived(conn: &Connection, id: i64, archived: bool, at: i64) -> anyhow::Result<Agent> {
    conn.execute(
        "UPDATE agent SET archived_at = CASE WHEN ?2 THEN coalesce(archived_at, ?3) ELSE NULL END \
         WHERE id = ?1",
        params![id, archived, at],
    )?;
    get(conn, id)
}

/// Archives the agents idle for `after_s` seconds: not working or waiting for you, and no change of
/// state since (`updated_at`). `keep` are left alone (their session is open in the window). Returns
/// how many were archived.
pub fn archive_idle(
    conn: &Connection,
    after_s: i64,
    keep: &[i64],
    at: i64,
) -> anyhow::Result<usize> {
    if after_s <= 0 {
        return Ok(0);
    }
    let keep = serde_json::to_string(keep)?;
    Ok(conn.execute(
        "UPDATE agent SET archived_at = ?1 WHERE archived_at IS NULL \
           AND state NOT IN ('working','waiting','blocked') \
           AND coalesce(updated_at, started_at, 0) <= ?2 \
           AND id NOT IN (SELECT value FROM json_each(?3))",
        params![at, at - after_s, keep],
    )?)
}

pub fn get(conn: &Connection, id: i64) -> anyhow::Result<Agent> {
    conn.query_row(&format!("{SELECT} WHERE a.id = ?1"), [id], from_row)
        .optional()?
        .with_context(|| format!("no agent #{id}"))
}

/// Finds an agent by id, name, Claude background id or session id.
pub fn find(conn: &Connection, key: &str) -> anyhow::Result<Option<Agent>> {
    let key = key.trim().trim_start_matches('#');
    if let Ok(id) = key.parse::<i64>() {
        if let Some(a) = conn
            .query_row(&format!("{SELECT} WHERE a.id = ?1"), [id], from_row)
            .optional()?
        {
            return Ok(Some(a));
        }
    }
    Ok(conn
        .query_row(
            &format!(
                "{SELECT} WHERE a.name = ?1 OR a.handle = ?1 OR a.claude_session_id = ?1 \
                 ORDER BY a.id DESC LIMIT 1"
            ),
            [key],
            from_row,
        )
        .optional()?)
}

pub fn resolve(conn: &Connection, key: &str) -> anyhow::Result<Agent> {
    find(conn, key)?.with_context(|| format!("no agent « {key} » (see `rovibe agent list`)"))
}

pub fn by_session(conn: &Connection, session_id: &str) -> anyhow::Result<Option<Agent>> {
    Ok(conn
        .query_row(
            &format!("{SELECT} WHERE a.claude_session_id = ?1"),
            [session_id],
            from_row,
        )
        .optional()?)
}

/// What a new row holds before the session is started.
#[derive(Debug, Clone, Default)]
pub struct NewAgent {
    pub name: String,
    pub game_id: Option<i64>,
    pub task: Option<String>,
    pub cwd: Option<String>,
    pub backend: String,
    pub model: Option<String>,
    pub session_id: Option<String>,
    pub employee: Option<String>,
    pub mission: Option<String>,
}

pub fn create(conn: &Connection, n: &NewAgent, at: i64) -> anyhow::Result<Agent> {
    conn.execute(
        "INSERT INTO agent (name, game_id, task, cwd, backend, model, claude_session_id, state, \
         started_at, updated_at, employee, mission) VALUES (?1,?2,?3,?4,?5,?6,?7,'working',?8,?8,?9,?10)",
        params![
            n.name,
            n.game_id,
            n.task,
            n.cwd,
            n.backend,
            n.model,
            n.session_id,
            at,
            n.employee,
            n.mission
        ],
    )
    .with_context(|| format!("creating agent « {} »", n.name))?;
    get(conn, conn.last_insert_rowid())
}

/// A name nobody uses yet: `wanted` (slugified) or `<game>-<n>`.
pub fn free_name(conn: &Connection, wanted: Option<&str>, game: &str) -> anyhow::Result<String> {
    let taken = |n: &str| -> anyhow::Result<bool> {
        Ok(conn
            .query_row("SELECT 1 FROM agent WHERE name = ?1", [n], |_| Ok(()))
            .optional()?
            .is_some())
    };
    if let Some(w) = wanted.map(slugify).filter(|w| !w.is_empty()) {
        if !taken(&w)? {
            return Ok(w);
        }
        for i in 2.. {
            let n = format!("{w}-{i}");
            if !taken(&n)? {
                return Ok(n);
            }
        }
    }
    for i in 1.. {
        let n = format!("{game}-{i}");
        if !taken(&n)? {
            return Ok(n);
        }
    }
    unreachable!()
}

/// A state change. `None` fields are left as they are; `Some(None)` clears.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Change {
    pub state: Option<String>,
    pub waiting_for: Option<Option<String>>,
    pub last_message: Option<Option<String>>,
    pub session_id: Option<String>,
    pub worktree: Option<Option<String>>,
    pub handle: Option<String>,
    pub ended: bool,
    /// Take it out of the archive (you wrote to it).
    pub unarchive: bool,
}

impl Change {
    pub fn state(s: &str) -> Change {
        Change {
            state: Some(s.into()),
            ..Change::default()
        }
    }

    /// True when applying it to `a` would change nothing.
    fn is_noop(&self, a: &Agent) -> bool {
        self.state.as_ref().is_none_or(|s| *s == a.state)
            && self
                .waiting_for
                .as_ref()
                .is_none_or(|w| *w == a.waiting_for)
            && self
                .last_message
                .as_ref()
                .is_none_or(|m| *m == a.last_message)
            && self
                .session_id
                .as_ref()
                .is_none_or(|s| Some(s) == a.session_id.as_ref())
            && self.worktree.as_ref().is_none_or(|w| *w == a.worktree)
            && self
                .handle
                .as_ref()
                .is_none_or(|h| Some(h) == a.handle.as_ref())
            && (!self.ended || a.ended_at.is_some())
            && (!self.unarchive || a.archived_at.is_none())
    }
}

/// Applies `c` to agent `id`. Returns the updated agent, or `None` when nothing changed (no write).
pub fn update(conn: &Connection, id: i64, c: &Change, at: i64) -> anyhow::Result<Option<Agent>> {
    let a = get(conn, id)?;
    if c.is_noop(&a) {
        return Ok(None);
    }
    if let Some(s) = &c.state {
        anyhow::ensure!(STATES.contains(&s.as_str()), "unknown agent state « {s} »");
    }
    let reopened = c.state.as_deref().is_some_and(|s| ACTIVE.contains(&s));
    conn.execute(
        "UPDATE agent SET state = coalesce(?2, state), \
           waiting_for = CASE WHEN ?3 THEN ?4 ELSE waiting_for END, \
           last_message = CASE WHEN ?5 THEN ?6 ELSE last_message END, \
           claude_session_id = coalesce(?7, claude_session_id), \
           worktree = CASE WHEN ?8 THEN ?9 ELSE worktree END, \
           handle = coalesce(?10, handle), \
           ended_at = CASE WHEN ?11 THEN coalesce(ended_at, ?12) WHEN ?13 THEN NULL ELSE ended_at END, \
           archived_at = CASE WHEN ?14 THEN NULL ELSE archived_at END, \
           updated_at = ?12 \
         WHERE id = ?1",
        params![
            id,
            c.state,
            c.waiting_for.is_some(),
            c.waiting_for.clone().flatten(),
            c.last_message.is_some(),
            c.last_message.clone().flatten(),
            c.session_id,
            c.worktree.is_some(),
            c.worktree.clone().flatten(),
            c.handle,
            c.ended,
            at,
            reopened,
            c.unarchive,
        ],
    )?;
    Ok(Some(get(conn, id)?))
}

/// Count and last change of the agents, to notice changes made by hooks in other processes.
pub fn signature(conn: &Connection) -> (i64, i64) {
    use std::hash::{Hash, Hasher};
    conn.query_row(
        "SELECT count(*), coalesce(group_concat(id || char(31) || state || char(31) || \
         coalesce(waiting_for, '') || char(31) || coalesce(last_message, '') || char(31) || \
         coalesce(worktree, '') || char(31) || coalesce(archived_at, ''), char(30)), '') \
         FROM (SELECT * FROM agent ORDER BY id)",
        [],
        |r| {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            r.get::<_, String>(1)?.hash(&mut h);
            Ok((r.get(0)?, h.finish() as i64))
        },
    )
    .unwrap_or((0, 0))
}

/// Deletes the row (the Claude conversation itself is kept by Claude Code).
pub fn forget(conn: &Connection, id: i64) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE lock SET holder_agent = NULL WHERE holder_agent = ?1",
        [id],
    )?;
    conn.execute("DELETE FROM agent WHERE id = ?1", [id])?;
    Ok(())
}

/// First meaningful line of an answer, without Markdown decoration, at most 200 characters.
/// A line that only announces what follows (`The output is:`) takes the next line with it.
pub fn summary(text: &str) -> Option<String> {
    let mut lines = text
        .lines()
        .map(|l| {
            l.trim()
                .trim_start_matches(['#', '*', '-', '>', '`', ' '])
                .trim_end_matches(['*', '`', ' '])
                .trim()
        })
        .filter(|l| !l.is_empty());
    let first = lines.next()?;
    let line = match (first.ends_with(':'), lines.next()) {
        (true, Some(next)) => format!("{first} {next}"),
        _ => first.to_string(),
    };
    let mut s: String = line.chars().take(200).collect();
    if line.chars().count() > 200 {
        s.push('…');
    }
    Some(s)
}

// ---------------------------------------------------------------------------------------------
// Hooks

/// Notification types that mean "the agent needs you".
const NEEDS_YOU: [&str; 5] = [
    "permission_prompt",
    "idle_prompt",
    "agent_needs_input",
    "elicitation_dialog",
    "elicitation_url_dialog",
];

/// Claude Code matcher of the tool calls that use Roblox Studio (see `locks::is_studio_tool`).
pub const STUDIO_TOOLS: &str = "^mcp__.*[sS]tudio";

/// A Studio call that started is "in use" this long, so a long call is not mistaken for idleness
/// (its end sets the real time).
const STUDIO_CALL_GRACE_S: i64 = 15 * 60;

/// What a hook did: the agent after the change and, when the user should hear about it, a message.
#[derive(Debug, Clone, PartialEq)]
pub struct HookEffect {
    pub agent: Agent,
    pub notify: Option<String>,
}

/// The change one Claude Code hook event means for an agent currently in `a`'s state.
pub fn change_for_hook(a: &Agent, input: &Value) -> Option<(Change, Option<String>)> {
    let event = input["hook_event_name"].as_str()?;
    let s = |k: &str| input[k].as_str().map(str::to_string);
    let mut c = Change::default();
    let mut notify = None;
    match event {
        "SessionStart" => {
            c.state = Some("working".into());
            c.waiting_for = Some(None);
            c.session_id = s("session_id");
            if let (Some(cwd), Some(start)) = (s("cwd"), a.cwd.as_ref()) {
                if &cwd != start {
                    c.worktree = Some(Some(cwd));
                }
            }
        }
        "UserPromptSubmit" => {
            c.state = Some("working".into());
            c.waiting_for = Some(None);
            // Writing to an archived agent brings it back to the list.
            c.unarchive = true;
        }
        "PermissionRequest" => {
            c.state = Some("waiting".into());
            let tool = s("tool_name").unwrap_or_else(|| "a tool".into());
            c.waiting_for = Some(Some(format!("permission: {tool}")));
            notify = Some(format!("asks permission to use {tool}"));
        }
        "PostToolUse" | "PostToolUseFailure" => {
            if a.state != "waiting" {
                return None;
            }
            c.state = Some("working".into());
            c.waiting_for = Some(None);
        }
        "Notification" => {
            let t = s("notification_type").unwrap_or_default();
            if !NEEDS_YOU.contains(&t.as_str()) {
                return None;
            }
            // Finished an hour ago and idle: still "done", not news.
            if t == "idle_prompt" && a.state != "working" {
                return None;
            }
            // Already waiting with a precise reason (`permission: Bash`): keep it.
            if a.state == "waiting" && a.waiting_for.is_some() {
                return None;
            }
            let msg = s("message").unwrap_or_else(|| t.replace('_', " "));
            c.state = Some("waiting".into());
            c.waiting_for = Some(Some(msg.clone()));
            if a.state != "waiting" {
                notify = Some(msg);
            }
        }
        "Stop" => {
            c.state = Some("done".into());
            c.waiting_for = Some(None);
            if let Some(m) = s("last_assistant_message").as_deref().and_then(summary) {
                c.last_message = Some(Some(m));
            }
            notify = Some(
                c.last_message
                    .clone()
                    .flatten()
                    .map(|m| format!("finished: {m}"))
                    .unwrap_or_else(|| "finished".into()),
            );
        }
        "StopFailure" => {
            c.state = Some("failed".into());
            c.waiting_for = Some(None);
            let err = s("error").unwrap_or_else(|| "unknown".into());
            let detail = s("last_assistant_message")
                .or_else(|| s("error_details"))
                .and_then(|m| summary(&m));
            c.last_message = Some(Some(match detail {
                Some(d) => format!("{err}: {d}"),
                None => err.clone(),
            }));
            notify = Some(format!("failed: {err}"));
        }
        "SessionEnd" => {
            // /clear and /resume go on in the same process under another session id.
            if matches!(s("reason").as_deref(), Some("clear" | "resume")) {
                return None;
            }
            c.state = Some("stopped".into());
            c.waiting_for = Some(None);
            c.ended = true;
        }
        _ => return None,
    }
    Some((c, notify))
}

/// The agent a hook input is about: `agent_id` from `--agent`, else its session id. None for sessions
/// RoVibe did not start.
pub fn hook_agent(
    conn: &Connection,
    input: &Value,
    agent_id: Option<i64>,
) -> anyhow::Result<Option<Agent>> {
    Ok(match agent_id {
        Some(id) => get(conn, id).ok(),
        None => match input["session_id"].as_str() {
            Some(sid) => by_session(conn, sid)?,
            None => None,
        },
    })
}

/// Remembers the permission mode a session is in, as its hooks say it (it changes in the middle of a
/// session): what wakes it later must not change it. A sub-agent's own mode is not the session's.
fn note_permission_mode(conn: &Connection, input: &Value, agent: i64) -> anyhow::Result<()> {
    let Some(mode) = input["permission_mode"].as_str() else {
        return Ok(());
    };
    if input["agent_id"].is_string() {
        return Ok(());
    }
    // Hooks call the manual mode `default`; `--permission-mode` only knows `manual`.
    let mode = if mode == "default" { "manual" } else { mode };
    conn.execute(
        "UPDATE agent SET permission_mode = ?2 WHERE id = ?1 AND permission_mode IS NOT ?2",
        params![agent, mode],
    )?;
    Ok(())
}

/// The permission mode the session was last seen in.
pub fn permission_mode(conn: &Connection, agent: i64) -> Option<String> {
    conn.query_row(
        "SELECT permission_mode FROM agent WHERE id = ?1",
        [agent],
        |r| r.get(0),
    )
    .ok()
    .flatten()
}

/// Studio MCP tools that make 3D models in Studio (from primitive parts, or an AI mesh): refused, every 3D
/// model is made in RoVibe's Blender.
const MODEL_IN_STUDIO_TOOLS: [&str; 2] = ["generate_procedural_model", "generate_mesh"];

/// Said to an agent that calls one of [`MODEL_IN_STUDIO_TOOLS`].
pub const MODEL_IN_STUDIO_REFUSED: &str = "Refused: in RoVibe every 3D model is made in Blender, never in \
Studio (no parts-built models, no Studio AI meshes). Take one from the asset library first (assets_search, kind \
model); if none fits, make it in RoVibe's Blender (blender_run, check it with blender_render), export it, upload \
it in the name of the game's owner, then insert and place it in Studio.";

/// Why a Studio tool call (`PreToolUse`) must be refused: the agent does not hold the studio lock (never
/// took it, or it was released: unused for `[locks] studio_idle_min`, at the end of its lifetime, or
/// taken over by the user). Without this, an agent whose lock was released keeps changing and saving
/// the place while the next holder works in the same Studio. RoVibe's own tools check for themselves.
pub fn studio_denial(
    conn: &Connection,
    input: &Value,
    agent_id: Option<i64>,
    at: i64,
) -> anyhow::Result<Option<String>> {
    if input["hook_event_name"] != "PreToolUse" {
        return Ok(None);
    }
    let Some(tool) = input["tool_name"].as_str() else {
        return Ok(None);
    };
    if !crate::locks::is_studio_tool(tool) || tool.starts_with("mcp__rovibe__") {
        return Ok(None);
    }
    let Some(a) = hook_agent(conn, input, agent_id)? else {
        return Ok(None);
    };
    if MODEL_IN_STUDIO_TOOLS.contains(&tool.rsplit("__").next().unwrap_or(tool)) {
        return Ok(Some(MODEL_IN_STUDIO_REFUSED.to_string()));
    }
    let mine = crate::locks::studio_lock_of_agent(conn, a.id)?.filter(|l| l.deadline() > at);
    let others: Vec<crate::locks::Lock> =
        crate::locks::holders(conn, crate::locks::Resource::Studio)?
            .into_iter()
            .filter(|l| l.deadline() > at)
            .collect();
    Ok(match mine {
        Some(l) => studio_target_denial(conn, input, &a, &l, at)?,
        None if !others.is_empty() => Some(format!(
            "Roblox Studio is in use by {} (the studio lock). Do not use Studio now: take the lock with \
             lock_acquire studio (it waits for a free place), then studio_switch to your game before any \
             Studio tool.",
            crate::locks::labels(&others)
        )),
        None => Some(
            "You do not hold the studio lock (never taken, or released: unused for a few minutes, \
             past its lifetime, or freed by the user; RoVibe saved Studio then). Take it again with \
             lock_acquire studio, then studio_switch to your game (it reuses the open place when it \
             is yours), then retry. Another agent may have changed the place meanwhile: check it."
                .to_string(),
        ),
    })
}

/// Studio MCP tools that change the open place (or save it, which on the cloud place makes a version on
/// Roblox), whatever their arguments.
const PLACE_CHANGING_TOOLS: [&str; 14] = [
    "save_place",
    "multi_edit",
    "insert_asset",
    "generate_scene",
    "generate_procedural_model",
    "generate_mesh",
    "generate_texture",
    "generate_material",
    "generate_avatar",
    "generate_animation",
    "auto_setup_avatar",
    "segment_mesh",
    "open_plugin",
    "subagent",
];

/// Whether a Studio MCP call can change the place it runs on: the tools above, Luau or input in the
/// Edit data model (Client and Server exist only during a play test and are thrown away), and an Open
/// Cloud request that writes to the place itself (`place_id`) instead of uploading an asset.
pub fn changes_place(tool: &str, input: &Value, place_id: Option<i64>) -> bool {
    let name = tool.rsplit("__").next().unwrap_or(tool);
    if PLACE_CHANGING_TOOLS.contains(&name) {
        return true;
    }
    match name {
        "execute_luau" | "user_mouse_input" | "user_keyboard_input" => {
            input["datamodel_type"].as_str().unwrap_or("Edit") == "Edit"
        }
        "open_cloud_invoke" => {
            let method = input["method"].as_str().unwrap_or("GET");
            let endpoint = input["endpoint"].as_str().unwrap_or_default();
            !method.eq_ignore_ascii_case("GET")
                && place_id.is_some_and(|p| {
                    let p = p.to_string();
                    endpoint
                        .split(|c: char| !c.is_ascii_digit())
                        .any(|part| part == p)
                })
        }
        _ => false,
    }
}

/// Said to an agent whose call would change the place on Roblox in a cloud session.
pub const CLOUD_CHANGE_REFUSED: &str = "Refused: Studio has the game's place ON ROBLOX open (cloud session). \
Nothing may change there: the game's only source is its world file and code folder, which every upload is built \
from, and the other agents work on those. Here you may only call Open Cloud (open_cloud_invoke: asset uploads, \
badges…), upload images, read, capture the screen and play test (Luau in Client/Server during a test). To build, \
place or edit anything, use mcp__rovibe__studio_switch to the world (target world) and do it there; scripts are \
changed in the code folder. To look at the place, read the world: it is the same game.";

/// The lock holder calls Studio: refused when Studio shows another game's place (taken over since the
/// agent's studio_switch), or when the call names a Studio instance that is no longer the one RoVibe
/// opened for the game (Studio was restarted: the id changed), naming the current one, or when it would
/// change the place on Roblox in a cloud session ([`changes_place`]).
fn studio_target_denial(
    conn: &Connection,
    input: &Value,
    a: &Agent,
    lock: &crate::locks::Lock,
    at: i64,
) -> anyhow::Result<Option<String>> {
    let asked = input["tool_input"]["studio_id"]
        .as_str()
        .or_else(|| input["tool_input"]["studioId"].as_str())
        .filter(|s| !s.is_empty());
    // With several studio holders, each works in its own Studio: never in another holder's.
    if let Some(asked) = asked {
        let theirs = crate::locks::others_sessions(conn, Some(lock.owner()), at)?;
        if let Some((l, _)) = theirs.iter().find(|(_, s)| s.studio_id == asked) {
            return Ok(Some(format!(
                "studio_id {asked} is the Studio of {} (it holds a studio lock too): use your own. \
                 studio_switch to your game first, then use the studio_id it returns.",
                l.holder_label
            )));
        }
    }
    let Some(open) = crate::locks::open_session(conn, Some(lock.owner()))? else {
        return Ok(None);
    };
    let (game, kind, current) = (open.game_id, open.kind, open.studio_id);
    if let (Some(mine), Some(open_game)) = (a.game_id, game) {
        if mine != open_game {
            let name: String = conn
                .query_row("SELECT name FROM game WHERE id = ?1", [open_game], |r| {
                    r.get(0)
                })
                .unwrap_or_else(|_| "another game".into());
            return Ok(Some(format!(
                "Studio shows « {name} » ({kind}), not your game: studio_switch to your game first, then use \
                 the studio_id it returns."
            )));
        }
    }
    if let Some(asked) = asked.filter(|s| *s != current) {
        return Ok(Some(format!(
            "studio_id {asked} is out of date (Studio was restarted since): the {kind} place of your game is \
             open as studio_id {current}. Retry with it (if Studio does not know that one either, \
             studio_switch to your game again)."
        )));
    }
    if kind == "cloud" {
        let tool = input["tool_name"].as_str().unwrap_or_default();
        if changes_place(tool, &input["tool_input"], cloud_place_of(conn, game)) {
            return Ok(Some(CLOUD_CHANGE_REFUSED.to_string()));
        }
    }
    Ok(None)
}

fn cloud_place_of(conn: &Connection, game_id: Option<i64>) -> Option<i64> {
    conn.query_row("SELECT place_id FROM game WHERE id = ?1", [game_id?], |r| {
        r.get(0)
    })
    .ok()
    .flatten()
}

/// A changing call ran in a cloud session anyway (a Studio MCP server RoVibe does not know under another
/// name, or a hook that was off): that session now counts as having changed the place on Roblox.
fn mark_cloud_change(conn: &Connection, input: &Value, a: &Agent) -> anyhow::Result<()> {
    // The agent's own session when it holds a studio lock, else the newest.
    let owner = crate::locks::studio_lock_of_agent(conn, a.id)?.map(|l| l.owner());
    let open = crate::locks::open_session(conn, owner)?.map(|s| (s.id, s.game_id, s.kind));
    if let Some((id, game, kind)) = open {
        let tool = input["tool_name"].as_str().unwrap_or_default();
        if kind == "cloud" && changes_place(tool, &input["tool_input"], cloud_place_of(conn, game))
        {
            conn.execute("UPDATE studio_session SET changed = 1 WHERE id = ?1", [id])?;
        }
    }
    Ok(())
}

/// Handles one hook input. `agent_id` comes from `--agent` (set by `agent start`); otherwise the
/// session id is looked up, and sessions RoVibe did not start are ignored (`Ok(None)`).
pub fn apply_hook(
    conn: &Connection,
    input: &Value,
    agent_id: Option<i64>,
    at: i64,
) -> anyhow::Result<Option<HookEffect>> {
    let Some(a) = hook_agent(conn, input, agent_id)? else {
        return Ok(None);
    };
    note_permission_mode(conn, input, a.id)?;
    let event = input["hook_event_name"].as_str().unwrap_or_default();
    if input["tool_name"]
        .as_str()
        .is_some_and(crate::locks::is_studio_tool)
    {
        match event {
            "PreToolUse" => {
                crate::locks::touch(conn, a.id, at + STUDIO_CALL_GRACE_S)?;
            }
            "PostToolUse" | "PostToolUseFailure" => {
                crate::locks::touch(conn, a.id, at)?;
                if event == "PostToolUse"
                    && !input["tool_name"]
                        .as_str()
                        .unwrap_or_default()
                        .starts_with("mcp__rovibe__")
                {
                    mark_cloud_change(conn, input, &a)?;
                }
            }
            _ => {}
        }
    }
    let Some((c, notify)) = change_for_hook(&a, input) else {
        return Ok(None);
    };
    let Some(updated) = update(conn, a.id, &c, at)? else {
        return Ok(None);
    };
    if updated.state != a.state && matches!(updated.state.as_str(), "done" | "failed" | "stopped") {
        crate::journal::log(
            conn,
            &updated.label(),
            updated.game_id,
            &format!("agent.{}", updated.state),
            &json!({ "agent": updated.id, "message": updated.last_message }),
        )?;
    }
    Ok(Some(HookEffect {
        agent: updated,
        notify,
    }))
}

/// Shows a desktop notification with `notify-send` when it is installed. Never waits for it.
pub fn desktop_notify(title: &str, body: &str) {
    if let Some(bin) = crate::util::find_program("notify-send") {
        let _ = Command::new(bin)
            .args([
                "--app-name=RoVibe",
                "--icon=utilities-terminal",
                title,
                body,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

// ---------------------------------------------------------------------------------------------
// Settings handed to each session

fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "/._-+:=@".contains(c))
    {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', r"'\''"))
    }
}

fn regex_escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if "\\.+*?()|[]{}^$".contains(c) {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

/// The PreToolUse hook entry that runs `rovibe assets guard` before the guarded generation tools.
pub fn guard_hook(cfg: &Config, rovibe: &Path) -> Value {
    let tools: Vec<String> = cfg
        .assets
        .guarded_tools
        .iter()
        .map(|g| regex_escape(&g.tool))
        .collect();
    json!({
        "matcher": format!("^mcp__.+__({})$", tools.join("|")),
        "hooks": [{
            "type": "command",
            "command": format!("{} assets guard", shell_quote(&rovibe.to_string_lossy())),
            "timeout": 20
        }]
    })
}

/// The `--settings` JSON of one agent: its environment, status hooks and the asset guard.
///
/// The agent's identity travels here and in the hook commands, never in the environment of the
/// `claude` process RoVibe runs: Claude Code's background daemon keeps the environment of whoever
/// started it and pre-forks spare sessions with it, so another session could inherit it.
/// RoVibe tools an agent may call without asking: they read, or write only to the game memory and the
/// agent's own state, asset cards and reuse, and players' feedback (the developer hands it to agents; `stats.feedback_agent_replies =
/// "draft"` keeps their replies for the developer's yes). Locks, `studio_switch` and asset changes still
/// ask (permission mode permitting).
pub const ROVIBE_ALLOWED: [&str; 42] = [
    "game_list",
    "game_show",
    "lock_status",
    "cloud_check",
    "code_check",
    "studio_errors",
    "game_map",
    "place_lint",
    "roblox_api",
    "cloud_api_find",
    "assets_search",
    "assets_get",
    "assets_use",
    "assets_describe",
    "assets_styles",
    "agent_status",
    "memory_search",
    "memory_read",
    "memory_related",
    "memory_write",
    "memory_recall",
    "carnet_add",
    "carnet_edit",
    "carnet_remove",
    "carnet_vote",
    "team_list",
    "team_message",
    "live_summary",
    "live_errors",
    "feedback_list",
    "feedback_triage",
    "feedback_reply",
    "blender_scene",
    "blender_check",
    "blender_render",
    "blender_show",
    "blender_view_asset",
    "blender_import",
    "blender_reset",
    "video_project",
    "video_music",
    "video_montage",
];

pub fn session_settings(
    cfg: &Config,
    rovibe: &Path,
    agent_id: i64,
    env: &BTreeMap<String, String>,
) -> Value {
    // Commands name the RoVibe home they belong to (a test or second home must not reach the
    // real database through an inherited variable).
    let home = env
        .get("ROVIBE_HOME")
        .map(|h| format!("ROVIBE_HOME={} ", shell_quote(h)))
        .unwrap_or_default();
    let cmd = format!(
        "{home}{} agent hook --agent {agent_id}",
        shell_quote(&rovibe.to_string_lossy())
    );
    let mut guard = guard_hook(cfg, rovibe);
    // Agents' sessions: every MCP tool goes through the guard, which also watches the tools seen making
    // assets (assets.rs, learned from the captures below).
    if cfg.assets.learn_tools {
        guard["matcher"] = json!("^mcp__");
    }
    let label = env.get("ROVIBE_AGENT_LABEL").cloned().unwrap_or_default();
    guard["hooks"][0]["command"] = json!(format!(
        "{home}ROVIBE_AGENT_ID={agent_id} ROVIBE_AGENT_LABEL={} {}",
        shell_quote(&label),
        guard["hooks"][0]["command"].as_str().unwrap_or_default()
    ));
    // Informational hooks never hold Claude up; SessionStart and SessionEnd are short and must
    // finish (the process may exit right after SessionEnd).
    let quick = |matcher: Option<&str>| {
        let mut v = json!({ "hooks": [{ "type": "command", "command": cmd, "async": true }] });
        if let Some(m) = matcher {
            v["matcher"] = json!(m);
        }
        json!([v])
    };
    let sync = json!([{ "hooks": [{ "type": "command", "command": cmd, "timeout": 5 }] }]);
    // Studio calls wait for this one: it refuses them without the studio lock (`studio_denial`).
    let studio_gate = json!({
        "matcher": STUDIO_TOOLS,
        "hooks": [{ "type": "command", "command": cmd, "timeout": 5 }],
    });
    // What an MCP tool made goes into the asset library; the agent is asked to describe it (Claude
    // waits: the answer carries that request).
    let capture = json!({
        "matcher": "^mcp__",
        "hooks": [{ "type": "command", "timeout": 60, "command": format!(
            "{home}{} assets capture --agent {agent_id}",
            shell_quote(&rovibe.to_string_lossy())
        ) }],
    });
    // The memory recall answers each message with notes: Claude waits for it (it is quick).
    let prompt = if cfg.memory.recall {
        sync.clone()
    } else {
        quick(None)
    };
    let mut v = json!({
        "env": env,
        "permissions": {
            "allow": ROVIBE_ALLOWED.iter().map(|t| format!("mcp__rovibe__{t}")).collect::<Vec<_>>(),
            "ask": crate::team::ALWAYS_ASKED.iter().map(|(_, t)| format!("mcp__rovibe__{t}")).collect::<Vec<_>>(),
        },
        "hooks": {
            "SessionStart": sync,
            "UserPromptSubmit": prompt,
            // Before a compaction: the session goes into the archive, and the summary keeps what matters.
            "PreCompact": sync,
            "PermissionRequest": quick(None),
            "PostToolUse": if cfg.assets.capture {
                json!([quick(None)[0].clone(), capture])
            } else {
                quick(None)
            },
            "Notification": quick(Some(&NEEDS_YOU.join("|"))),
            "Stop": quick(None),
            "StopFailure": quick(None),
            "SessionEnd": sync,
            // Sub-agents (the office's interns, interns.rs): when they start and stop, and what the
            // call that started them asked.
            "SubagentStart": quick(None),
            "SubagentStop": quick(None),
            // Studio calls need the studio lock, and keep it from being released as unused.
            "PreToolUse": [guard, studio_gate, quick(Some("^(Agent|Task)$"))[0].clone()],
        }
    });
    // A session left alone stays quiet: no goal check-ins and no messages from other sessions, each of
    // which would send the whole conversation again (RoVibe talks to sessions itself).
    if v["env"]["CLAUDE_CODE_GOAL_CHECKIN_MINUTES"].is_null() {
        v["env"]["CLAUDE_CODE_GOAL_CHECKIN_MINUTES"] = json!("0");
    }
    v["crossSessionInbound"] = json!("hold");
    // Colleagues' messages reach an employee at work with the result of a tool call (teamtalk.rs).
    if env.contains_key("ROVIBE_EMPLOYEE") && cfg.agents.team_messages_per_hour > 0 {
        let inbox = format!(
            "{home}{} team inbox --agent {agent_id}",
            shell_quote(&rovibe.to_string_lossy())
        );
        if let Some(list) = v["hooks"]["PostToolUse"].as_array_mut() {
            list.push(json!({ "hooks": [{ "type": "command", "command": inbox, "timeout": 5 }] }));
        }
        // Claude Code's own messages between sessions stay unread here (and between two permission
        // modes in general): one written to a colleague is sent back with the way that works.
        if let Some(list) = v["hooks"]["PreToolUse"].as_array_mut() {
            list.push(json!({
                "matcher": "^SendMessage$",
                "hooks": [{ "type": "command", "command": cmd, "timeout": 5 }],
            }));
        }
    }
    // The work's checks (checks.rs): a Luau file's problems before the first change, the new ones after
    // each change, and the mission's checks before the agent may stop (Claude waits for all three).
    if cfg.checks.enabled {
        let check = format!(
            "{home}{} check hook --agent {agent_id}",
            shell_quote(&rovibe.to_string_lossy())
        );
        let entry = |matcher: Option<&str>, timeout: u32| {
            let mut e =
                json!({ "hooks": [{ "type": "command", "command": check, "timeout": timeout }] });
            if let Some(m) = matcher {
                e["matcher"] = json!(m);
            }
            e
        };
        let edits = Some(crate::checks::EDIT_TOOLS);
        let hooks = &mut v["hooks"];
        for (event, e) in [
            ("PreToolUse", entry(edits, 60)),
            ("PostToolUse", entry(edits, 60)),
            ("Stop", entry(None, 300)),
            ("UserPromptSubmit", entry(None, 5)),
        ] {
            if let Some(list) = hooks[event].as_array_mut() {
                list.push(e);
            }
        }
    }
    v
}

/// Names of the MCP servers registered for the user (and for `cwd`) in Claude Code's own config,
/// read only. Unknown layout or no file: empty.
pub fn registered_mcp_servers(cwd: &Path) -> Vec<String> {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(crate::util::home_dir);
    let file = dir.join(".claude.json");
    let Ok(v) = std::fs::read_to_string(&file)
        .map_err(anyhow::Error::from)
        .and_then(|s| Ok(serde_json::from_str::<Value>(&s)?))
    else {
        return vec![];
    };
    let mut out: Vec<String> = v["mcpServers"]
        .as_object()
        .map(|o| o.keys().cloned().collect())
        .unwrap_or_default();
    let mut p = Some(cwd);
    while let Some(d) = p {
        if let Some(o) = v["projects"][d.to_string_lossy().as_ref()]["mcpServers"].as_object() {
            out.extend(o.keys().cloned());
        }
        p = d.parent();
    }
    if let Ok(s) = std::fs::read_to_string(cwd.join(".mcp.json")) {
        if let Ok(m) = serde_json::from_str::<Value>(&s) {
            if let Some(o) = m["mcpServers"].as_object() {
                out.extend(o.keys().cloned());
            }
        }
    }
    out
}

/// The `--mcp-config` JSON of one agent, or `None` when it needs nothing extra.
pub fn session_mcp(
    cfg: &Config,
    rovibe: &Path,
    env: &BTreeMap<String, String>,
    registered: &[String],
) -> Option<Value> {
    let mut servers = serde_json::Map::new();
    let want = |name: &str| match cfg.agents.mcp.as_str() {
        "never" => false,
        "always" => true,
        _ => !registered.iter().any(|r| r == name),
    };
    let exe = rovibe.to_string_lossy();
    if want("rovibe") {
        servers.insert(
            "rovibe".into(),
            json!({ "type": "stdio", "command": exe, "args": ["mcp"], "env": env }),
        );
    }
    if !cfg.mcp_servers.is_empty() && want("rovibe-gateway") {
        servers.insert(
            "rovibe-gateway".into(),
            json!({ "type": "stdio", "command": exe, "args": ["gateway"], "env": env }),
        );
    }
    (!servers.is_empty()).then(|| json!({ "mcpServers": servers }))
}

/// Sub-agents every RoVibe agent can delegate to (plan §5): name and Markdown definition.
pub const SUBAGENTS: [(&str, &str); 4] = [
    (
        "rovibe-checker",
        include_str!("../templates/agents/rovibe-checker.md"),
    ),
    (
        "rovibe-playtester",
        include_str!("../templates/agents/rovibe-playtester.md"),
    ),
    (
        "rovibe-3d-artist",
        include_str!("../templates/agents/rovibe-3d-artist.md"),
    ),
    (
        "rovibe-audio",
        include_str!("../templates/agents/rovibe-audio.md"),
    ),
];

/// One sub-agent Markdown file (front matter + prompt) as a `--agents` JSON definition.
pub fn subagent_definition(md: &str) -> Value {
    let mut def = serde_json::Map::new();
    let body = match md
        .strip_prefix("---\n")
        .and_then(|r| r.split_once("\n---\n"))
    {
        Some((front, body)) => {
            for line in front.lines() {
                let Some((k, v)) = line.split_once(':') else {
                    continue;
                };
                let (k, v) = (k.trim(), v.trim());
                match k {
                    "tools" | "disallowedTools" => {
                        def.insert(
                            k.into(),
                            json!(
                                v.split(',')
                                    .map(str::trim)
                                    .filter(|t| !t.is_empty())
                                    .collect::<Vec<_>>()
                            ),
                        );
                    }
                    "name" => {}
                    _ => {
                        def.insert(k.into(), json!(v));
                    }
                }
            }
            body
        }
        None => md,
    };
    def.insert("prompt".into(), json!(body.trim()));
    Value::Object(def)
}

/// The `--agents` JSON with RoVibe's sub-agents.
pub fn subagents_json() -> Value {
    subagents_json_with(&BTreeMap::new())
}

/// The `--agents` JSON, with the models of `[agents] subagent_models` (`sonnet`, or `sonnet:high`)
/// instead of those the sub-agents come with. A sub-agent has its own conversation and cache: its
/// model never touches the main session's cache.
pub fn subagents_json_with(models: &BTreeMap<String, String>) -> Value {
    Value::Object(
        SUBAGENTS
            .iter()
            .map(|(n, md)| {
                let mut d = subagent_definition(md);
                if let Some(m) = models.get(*n).map(|m| m.trim()).filter(|m| !m.is_empty()) {
                    let (model, effort) = match m.split_once(':') {
                        Some((m, e)) => (m.trim(), Some(e.trim())),
                        None => (m, None),
                    };
                    d["model"] = json!(model);
                    match effort.filter(|e| crate::team::EFFORTS.contains(e)) {
                        Some(e) => d["effort"] = json!(e),
                        None => {
                            if let Some(o) = d.as_object_mut() {
                                o.remove("effort");
                            }
                        }
                    }
                }
                (n.to_string(), d)
            })
            .collect(),
    )
}

/// What the game's code is written in. Without a recorded language, an agent given an empty folder would
/// pick one itself (Luau, most often).
fn language_brief(g: &Game) -> String {
    match g.language.as_deref() {
        Some("roblox-ts") => {
            "This game's code is TypeScript (roblox-ts), never Luau written by hand: follow the \
             roblox-ts skill."
                .into()
        }
        Some(_) => "This game's code is Luau (Rojo).".into(),
        None => format!(
            "No language is recorded for this game: write in the one its code already uses. If it has no code yet, \
             here or on Roblox, write it in TypeScript (roblox-ts), unless the user asks for Luau: \
             `rovibe game set-language {} roblox-ts` sets the project up.",
            g.slug
        ),
    }
}

fn brief(g: &Game, name: &str) -> String {
    format!(
        "You are the RoVibe agent « {name} » working on the Roblox game « {} » (slug `{}`). Other agents \
         may work on other games at the same time. {} Use the `rovibe` MCP tools: game_show for this game's \
         folders and ids; take the `studio` lock before any Roblox Studio call and the `gpu` lock before \
         GPU-heavy generation, and release them when done; search the asset library (assets_search) before \
         making any sound, texture or model; make every 3D model (prop, building, character, vehicle, weapon) in \
         RoVibe's Blender (blender_run, then export and upload it), never from Parts, Unions or CSG in Studio: \
         Studio is for laying out the map, terrain, lighting, placing models and scripts; search the game memory (memory_search) before building a system, \
         and record what you built, where and why (memory_write) when you finish. Player data, remotes, cleanup and UI \
         frameworks come from the proven libraries of the roblox-libraries book, never written from scratch. Read an instance or a \
         script before you change it, never from memory. Every call sends the conversation again: do many \
         Studio actions in one execute_luau script that returns only what you need, and prefer one sheet \
         (studio_views, studio_angles, studio_film) to several screenshots. In Luau code, ask the LSP tool \
         (definition, references, hover) when it is there instead of reading whole files. To see a 3D model \
         (an asset of the library or what you built), use RoVibe's shared headless Blender: blender_view_asset \
         for a library asset, blender_run then blender_render for your own scene; the images come back to you \
         and the user sees them on RoVibe's Blender page. Put images you make another way (VFX textures, flipbooks, \
         contact sheets) on that page with blender_show. Call the tool mcp__rovibe__agent_status (state waiting + note) when you are blocked on something only the \
         user can do. {} Never publish to players.",
        g.name,
        g.slug,
        language_brief(g),
        crate::ownership::brief(g.owner)
    )
}

// ---------------------------------------------------------------------------------------------
// Starting, attaching, stopping

/// What `agent start` accepts.
#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    pub task: String,
    pub name: Option<String>,
    pub model: Option<String>,
    /// Claude Code effort (`effortLevel` of the session's settings).
    pub effort: Option<String>,
    pub permission_mode: Option<String>,
    /// A Claude Code agent definition to run as the main agent (`--agent`).
    pub agent: Option<String>,
    pub backend: Option<String>,
    /// `claude` (default from the config) or another agent CLI (`codex`, `opencode`, a profile).
    pub cli: Option<String>,
    /// Start somewhere else than the game's code folder.
    pub cwd: Option<PathBuf>,
    /// Continue this Claude Code session (`--resume`) instead of starting a new conversation; `task` is
    /// then the next message.
    pub resume: Option<String>,
    /// Work as this employee (team.rs): their CLI, model, playbook and memory.
    pub employee: Option<String>,
    /// Go on with this mission of the employee (a fresh session that reads its handover note). Without
    /// it, an employee given a task gets a new mission for it; without a task, it is a plain chat.
    pub mission: Option<String>,
    /// Folders outside the game the session may write in (a book being retouched, library.rs).
    pub extra_dirs: Vec<PathBuf>,
    /// A conversation, not a mission: the task is the first message (no MISSION.md).
    pub chat: bool,
    /// Checks a new mission must pass before it is done (checks.rs); empty: `[checks] default`.
    pub checks: Vec<String>,
}

/// A command line: program, arguments, folder, and the session's environment (`ROVIBE_*`), which goes
/// into `--settings` (and tmux `-e`), never into the launched process.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
}

/// What Claude Code tells the processes a session starts about that session.
const SESSION_VARS: [&str; 6] = [
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_PROJECT_DIR",
];

impl Launch {
    /// The command, with every `ROVIBE_*` variable of this process left out: whatever `claude` or
    /// tmux start (a daemon, a server) must not carry RoVibe's identity to sessions it serves later.
    fn command(&self) -> Command {
        let mut c = Command::new(&self.program);
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("ROVIBE_") {
                c.env_remove(&k);
            }
        }
        // An employee's own session may start this one (teamtalk.rs, through its MCP server or a hook):
        // the new session is not a part of that one.
        for k in SESSION_VARS {
            c.env_remove(k);
        }
        c.args(&self.args).current_dir(&self.cwd);
        c
    }
}

/// The folder an agent of `g` starts in: the code folder, else the game folder.
pub fn start_folder(cfg: &Config, g: &Game) -> anyhow::Result<PathBuf> {
    let f = games::folders(cfg, g);
    [f.get("code"), f.get("game")]
        .into_iter()
        .flatten()
        .find(|p| p.is_dir())
        .cloned()
        .with_context(|| {
            format!(
                "« {} » has no code or game folder on disk yet ({}): create it, or pass --cwd",
                g.slug,
                f.get("code")
                    .map(|p| crate::util::display_path(p))
                    .unwrap_or_default()
            )
        })
}

fn new_uuid() -> anyhow::Result<String> {
    Ok(std::fs::read_to_string("/proc/sys/kernel/random/uuid")
        .context("reading /proc/sys/kernel/random/uuid")?
        .trim()
        .to_string())
}

/// Program used for `claude` (tests point it to a fake with `ROVIBE_CLAUDE`).
pub fn claude_bin() -> String {
    std::env::var("ROVIBE_CLAUDE")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "claude".into())
}

/// Whether RoVibe sees this agent's tool calls (Claude Code hooks): only then can its studio lock be
/// released for lack of use, since other CLIs call Studio without RoVibe knowing.
pub fn has_hooks(backend: &str) -> bool {
    matches!(backend, "claude-bg" | "tmux")
}

/// True for agents that run in a tmux session (every backend but Claude Code's background sessions).
pub fn uses_tmux(backend: &str) -> bool {
    backend != "claude-bg"
}

fn tmux_session(a: &Agent) -> String {
    format!("rovibe-{}", a.name)
}

/// Who the session uploads for, for the scripts it runs (it wins over `[agents] env`).
fn insert_owner(env: &mut BTreeMap<String, String>, g: &Game) {
    if let Some(o) = g.owner {
        env.extend(
            crate::ownership::env(o)
                .into_iter()
                .map(|(k, v)| (k.to_string(), v)),
        );
    }
}

/// Builds the command that starts `a`. Writes its settings (and MCP config) under the state folder.
pub fn plan_launch(
    cfg: &Config,
    paths: &Paths,
    g: &Game,
    a: &Agent,
    o: &StartOptions,
    rovibe: &Path,
    cwd: &Path,
) -> anyhow::Result<Launch> {
    let dir = paths.state_dir.join("agents").join(a.id.to_string());
    std::fs::create_dir_all(&dir)?;

    let mut env: BTreeMap<String, String> = cfg.agents.env.clone();
    env.insert("ROVIBE_GAME".into(), g.slug.clone());
    env.insert("ROVIBE_AGENT".into(), a.name.clone());
    env.insert("ROVIBE_AGENT_ID".into(), a.id.to_string());
    env.insert("ROVIBE_AGENT_LABEL".into(), a.label());
    if let Some(e) = &a.employee {
        env.insert("ROVIBE_EMPLOYEE".into(), e.clone());
    }
    if let Some(h) = std::env::var_os("ROVIBE_HOME").filter(|v| !v.is_empty()) {
        env.insert("ROVIBE_HOME".into(), h.to_string_lossy().into_owned());
    }
    insert_owner(&mut env, g);
    let books = session_books(cfg, paths, g, a, &dir);
    let settings = dir.join("settings.json");
    let mut s = session_settings(cfg, rovibe, a.id, &env);
    // One effort for the whole session: changing it, or the model, in the middle re-reads the whole
    // conversation without the cache on some models. A switch starts a new session instead
    // (`switch_work`).
    if let Some(e) = o
        .effort
        .as_ref()
        .or(cfg.agents.effort.as_ref())
        .filter(|e| crate::team::EFFORTS.contains(&e.as_str()))
    {
        s["effortLevel"] = json!(e);
    }
    // Personal skills the employee does not borrow are switched off for this session only.
    if let Some(b) = books.as_ref().filter(|b| !b.claude_off.is_empty()) {
        s["skillOverrides"] = Value::Object(
            b.claude_off
                .iter()
                .map(|n| (n.clone(), json!("off")))
                .collect(),
        );
    }
    let mut extra_dirs: Vec<PathBuf> = o.extra_dirs.clone();
    // The files given in the chat window are read where they were copied, without a permission prompt.
    let given = crate::attachments::root(paths);
    if given.is_dir() {
        extra_dirs.push(given);
    }
    // The game's context documents are outside the code folder: reading them needs no permission prompt.
    if let Some(d) = crate::games::folders(cfg, g)
        .remove("docs")
        .filter(|d| d.is_dir())
    {
        extra_dirs.push(d);
    }
    // Claude Code's auto memory goes to the employee's folder (or the common one of agents without an
    // employee) inside the vault, instead of a folder of its own nobody else sees.
    if let Some(mem) = auto_memory_dir(cfg, g, a.employee.as_deref()) {
        s["autoMemoryDirectory"] = json!(mem);
        extra_dirs.push(mem);
    }
    if !extra_dirs.is_empty() {
        s["permissions"]["additionalDirectories"] = json!(extra_dirs);
    }
    // An employee's rights: their tools without asking; publishing and cloud actions refused without.
    if let Some(e) = a
        .employee
        .as_deref()
        .and_then(|slug| crate::team::get(cfg.environment(&g.environment)?, slug).ok())
    {
        let (allow, deny) = e.profile.permission_rules();
        if let Some(list) = s["permissions"]["allow"].as_array_mut() {
            list.extend(allow.into_iter().map(Value::from));
        }
        if !deny.is_empty() {
            s["permissions"]["deny"] = json!(deny);
        }
    }
    crate::util::write_atomic(&settings, serde_json::to_string_pretty(&s)?.as_bytes())?;

    let mut claude: Vec<String> = Vec::new();
    // `--mcp-config` takes several values: an option must follow it, never the prompt.
    if let Some(m) = session_mcp(cfg, rovibe, &env, &registered_mcp_servers(cwd)) {
        let f = dir.join("mcp.json");
        crate::util::write_atomic(&f, serde_json::to_string_pretty(&m)?.as_bytes())?;
        claude.extend(["--mcp-config".into(), f.to_string_lossy().into_owned()]);
    }
    if let Some(sid) = &o.resume {
        claude.extend(["--resume".into(), sid.clone()]);
    } else if let (Some(sid), "tmux") = (
        &a.session_id,
        o.backend.as_deref().unwrap_or(&cfg.agents.backend),
    ) {
        claude.extend(["--session-id".into(), sid.clone()]);
    }
    claude.extend(["--name".into(), a.name.clone()]);
    claude.extend(["--settings".into(), settings.to_string_lossy().into_owned()]);
    if let Some(m) = o.model.as_ref().or(cfg.agents.model.as_ref()) {
        claude.extend(["--model".into(), m.clone()]);
    }
    if let Some(p) = o
        .permission_mode
        .as_ref()
        .or(cfg.agents.permission_mode.as_ref())
    {
        claude.extend(["--permission-mode".into(), p.clone()]);
    }
    if let Some(ag) = &o.agent {
        claude.extend(["--agent".into(), ag.clone()]);
    }
    if cfg.agents.subagents {
        // Inline JSON: a file path is only read in non-interactive mode.
        claude.extend([
            "--agents".into(),
            subagents_json_with(&cfg.agents.subagent_models).to_string(),
        ]);
    }
    // The library books this session borrowed (library.rs).
    if let Some(d) = books.as_ref().and_then(|b| b.plugin.as_ref()) {
        claude.extend(["--plugin-dir".into(), d.to_string_lossy().into_owned()]);
    }
    // luau-lsp as the session's language server (checks.rs).
    if let Some(d) = crate::checks::lsp_plugin(cfg, paths, g.language.as_deref(), cwd, &dir) {
        claude.extend(["--plugin-dir".into(), d.to_string_lossy().into_owned()]);
    }
    if cfg.agents.brief {
        claude.extend(["--append-system-prompt".into(), brief(g, &a.name)]);
    }
    claude.extend(cfg.agents.claude_args.iter().cloned());
    let task = o.task.trim().to_string();
    if task.starts_with('-') {
        claude.push("--".into());
    }

    let backend = o.backend.as_deref().unwrap_or(&cfg.agents.backend);
    Ok(match backend {
        "tmux" => {
            let mut args = vec![
                "new-session".into(),
                "-d".into(),
                "-s".into(),
                tmux_session(a),
                "-c".into(),
                cwd.to_string_lossy().into_owned(),
            ];
            for (k, v) in &env {
                args.extend(["-e".into(), format!("{k}={v}")]);
            }
            args.push(claude_bin());
            args.extend(claude);
            args.push(task);
            Launch {
                program: "tmux".into(),
                args,
                env,
                cwd: cwd.to_path_buf(),
            }
        }
        _ => {
            let mut args = vec!["--bg".into()];
            args.extend(claude);
            args.push(task);
            Launch {
                program: claude_bin(),
                args,
                env,
                cwd: cwd.to_path_buf(),
            }
        }
    })
}

/// The books of the library a session gets (`agents.skills`): those its employee borrowed, every one
/// for an agent without an employee. A library that cannot be read must not keep the agent from starting.
fn session_books(
    cfg: &Config,
    paths: &Paths,
    g: &Game,
    a: &Agent,
    dir: &Path,
) -> Option<crate::library::Prepared> {
    if !cfg.agents.skills {
        return None;
    }
    let off = a
        .employee
        .as_deref()
        .and_then(|e| {
            let env = cfg.environment(&g.environment)?;
            crate::team::current(env, e).ok()
        })
        .map(|e| e.profile.books_off)
        .unwrap_or_default();
    match crate::library::prepare_session(&crate::library::Places::new(paths), dir, &off) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("rovibe: library books not given: {e:#}");
            None
        }
    }
}

/// The mission a session works on and its handover note (team.rs), for its briefing.
pub fn mission_briefing(cfg: &Config, g: &Game, a: &Agent) -> Option<String> {
    let env = cfg.environment(&g.environment)?;
    crate::team::mission_briefing(env, a.employee.as_deref()?, a.mission.as_deref()?)
}

/// Where an agent's Claude Code auto memory goes: its employee's folder, else the common folder of the
/// game's vault (created). `None` when the game has no environment.
pub fn auto_memory_dir(cfg: &Config, g: &Game, employee: Option<&str>) -> Option<PathBuf> {
    let env = cfg.environment(&g.environment)?;
    match employee {
        Some(e) => crate::team::current(env, e).ok().map(|e| e.dir),
        None => crate::team::ensure_common(env).ok(),
    }
}

/// A TOML value for a `-c key=value` override (JSON strings and arrays are valid TOML).
fn toml_value(v: &Value) -> String {
    match v {
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}={}", Value::String(k.clone()), toml_value(v)))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(toml_value).collect::<Vec<_>>().join(",")
        ),
        other => other.to_string(),
    }
}

/// The first message of an agent CLI without hooks: the brief and the memory briefing, then the task.
pub fn cli_first_message(
    cfg: &Config,
    g: &Game,
    name: &str,
    memory: Option<&str>,
    task: &str,
) -> String {
    let mut parts = vec![];
    if cfg.agents.brief {
        parts.push(brief(g, name).replace(
            "mcp__rovibe__agent_status",
            "agent_status (rovibe MCP server)",
        ));
    }
    if let Some(m) = memory.filter(|m| !m.trim().is_empty()) {
        parts.push(m.trim().to_string());
    }
    if parts.is_empty() {
        return task.to_string();
    }
    parts.push(format!("Your task:\n{task}"));
    parts.join("\n\n")
}

/// Builds the tmux command that starts `a` with another agent CLI (`p`).
#[allow(clippy::too_many_arguments)]
pub fn plan_cli_launch(
    cfg: &Config,
    paths: &Paths,
    g: &Game,
    a: &Agent,
    o: &StartOptions,
    p: &crate::config::CliProfile,
    memory: Option<&str>,
    rovibe: &Path,
    cwd: &Path,
) -> anyhow::Result<Launch> {
    let dir = paths.state_dir.join("agents").join(a.id.to_string());
    std::fs::create_dir_all(&dir)?;
    let mut env: BTreeMap<String, String> = cfg.agents.env.clone();
    env.insert("ROVIBE_GAME".into(), g.slug.clone());
    env.insert("ROVIBE_AGENT".into(), a.name.clone());
    env.insert("ROVIBE_AGENT_ID".into(), a.id.to_string());
    env.insert("ROVIBE_AGENT_LABEL".into(), a.label());
    if let Some(h) = std::env::var_os("ROVIBE_HOME").filter(|v| !v.is_empty()) {
        env.insert("ROVIBE_HOME".into(), h.to_string_lossy().into_owned());
    }
    insert_owner(&mut env, g);
    let mut session_env = env.clone();
    let mut args: Vec<String> = p.args.clone();
    if cfg.agents.cli == a.backend {
        args.extend(cfg.agents.cli_args.iter().cloned());
    }
    // Books: every CLI finds them in ~/.agents/skills; those the employee does not borrow are switched off
    // where the CLI allows it (Codex, OpenCode).
    let books_off = session_books(cfg, paths, g, a, &dir)
        .map(|b| b.others_off)
        .unwrap_or_default();
    let mut opencode = serde_json::Map::new();
    match p.mcp.as_str() {
        "codex" => {
            args.extend(crate::library::codex_args(&books_off));
            if !o.extra_dirs.is_empty() {
                let roots: Vec<Value> = o
                    .extra_dirs
                    .iter()
                    .map(|d| json!(d.to_string_lossy()))
                    .collect();
                args.extend([
                    "-c".into(),
                    format!(
                        "sandbox_workspace_write.writable_roots={}",
                        toml_value(&Value::Array(roots))
                    ),
                ]);
            }
        }
        "opencode" if !books_off.is_empty() => {
            opencode.insert(
                "permissions".into(),
                Value::Array(crate::library::opencode_permissions(&books_off)),
            );
        }
        _ => {}
    }
    // RoVibe's MCP servers, with the agent's identity in their own environment.
    let servers = session_mcp(cfg, rovibe, &env, &[])
        .map(|m| m["mcpServers"].clone())
        .unwrap_or(Value::Null);
    if let Some(list) = servers.as_object() {
        match p.mcp.as_str() {
            "codex" => {
                for (name, s) in list {
                    for key in ["command", "args", "env"] {
                        args.extend([
                            "-c".into(),
                            format!("mcp_servers.{name}.{key}={}", toml_value(&s[key])),
                        ]);
                    }
                }
            }
            "opencode" => {
                let mut servers = serde_json::Map::new();
                for (name, s) in list {
                    let mut command = vec![s["command"].clone()];
                    command.extend(s["args"].as_array().cloned().unwrap_or_default());
                    servers.insert(
                        name.clone(),
                        json!({ "type": "local", "command": command, "environment": s["env"] }),
                    );
                }
                opencode.insert("mcp".into(), json!({ "servers": servers }));
            }
            _ => {}
        }
    }
    if !opencode.is_empty() {
        session_env.insert(
            "OPENCODE_CONFIG_CONTENT".into(),
            Value::Object(opencode).to_string(),
        );
    }
    if let (Some(flag), Some(m)) = (&p.model_flag, o.model.as_ref()) {
        args.extend([flag.clone(), m.clone()]);
    }
    let task = o.task.trim();
    let first = cli_first_message(cfg, g, &a.name, memory, task);
    match p.prompt.as_str() {
        "none" => {}
        "arg" => {
            if first.starts_with('-') {
                args.push("--".into());
            }
            args.push(first);
        }
        f => {
            if let Some(flag) = f.strip_prefix("flag:") {
                args.extend([flag.to_string(), first]);
            }
        }
    }
    crate::util::write_atomic(
        &dir.join("launch.json"),
        serde_json::to_string_pretty(
            &json!({ "cli": a.backend, "command": p.command, "args": args }),
        )?
        .as_bytes(),
    )?;
    let mut targs = vec![
        "new-session".into(),
        "-d".into(),
        "-s".into(),
        tmux_session(a),
        "-c".into(),
        cwd.to_string_lossy().into_owned(),
    ];
    for (k, v) in &session_env {
        targs.extend(["-e".into(), format!("{k}={v}")]);
    }
    targs.push(p.command.clone());
    targs.extend(args);
    Ok(Launch {
        program: "tmux".into(),
        args: targs,
        env,
        cwd: cwd.to_path_buf(),
    })
}

/// Runs `c` and returns (success, stdout + stderr), killing it after `limit`. What it writes is read
/// while it runs: a pipe holds little (64 KB, 8 KB once the user has many of them open), and a command
/// that fills it waits for a reader before it can end.
pub(crate) fn run_with_timeout(c: Command, limit: Duration) -> anyhow::Result<(bool, String)> {
    let (ok, out, err) = run_fed(c, Stdio::null(), limit)?;
    Ok((ok, out + &err))
}

/// [`run_with_timeout`] with something to read on its standard input: whether it went well, what it wrote on
/// its output, and on its error output.
pub(crate) fn run_fed(
    mut c: Command,
    input: Stdio,
    limit: Duration,
) -> anyhow::Result<(bool, String, String)> {
    let mut child = c
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting the command")?;
    let out = child.stdout.take().map(read_apart);
    let err = child.stderr.take().map(read_apart);
    let t0 = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait()? {
            break s;
        }
        if t0.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            bail!("no answer after {} s", limit.as_secs());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let text = |r: Option<ReadApart>| strip_ansi(&r.map(|r| r.text()).unwrap_or_default());
    Ok((status.success(), text(out), text(err)))
}

/// RoVibe's identity never travels in the environment of a `claude` it starts (see [`Launch::command`]).
pub(crate) fn forget_identity(c: &mut Command) {
    for (k, _) in std::env::vars_os() {
        if k.to_string_lossy().starts_with("ROVIBE_") {
            c.env_remove(&k);
        }
    }
}

/// The arguments of a `claude -p` that takes text and gives text: no tool, no MCP server, none of the user's
/// hooks. Its settings are written in `dir`. The caller adds `-p` and what to ask.
pub(crate) fn text_only_args(dir: &Path, model: &str, system: &str) -> anyhow::Result<Vec<String>> {
    std::fs::create_dir_all(dir)?;
    let settings = json!({
        "autoMemoryEnabled": false,
        "disableAllHooks": true,
        "permissions": {
            "deny": ["Bash", "Read", "Edit", "Write", "Glob", "Grep", "NotebookEdit", "WebFetch",
                     "WebSearch", "Agent", "Task"],
        },
    });
    let settings_file = dir.join("settings.json");
    crate::util::write_atomic(&settings_file, settings.to_string().as_bytes())?;
    let mcp_file = dir.join("mcp.json");
    crate::util::write_atomic(&mcp_file, br#"{"mcpServers":{}}"#)?;
    Ok(vec![
        "--model".into(),
        model.into(),
        "--system-prompt".into(),
        system.into(),
        "--settings".into(),
        settings_file.to_string_lossy().into_owned(),
        "--strict-mcp-config".into(),
        "--mcp-config".into(),
        mcp_file.to_string_lossy().into_owned(),
    ])
}

/// What a command writes on a pipe, read by a thread of its own.
struct ReadApart {
    bytes: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    end: std::sync::mpsc::Receiver<()>,
}

fn read_apart(mut pipe: impl std::io::Read + Send + 'static) -> ReadApart {
    let bytes = std::sync::Arc::new(std::sync::Mutex::new(vec![]));
    let (tx, end) = std::sync::mpsc::channel();
    let to = bytes.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        loop {
            match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => to
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        let _ = tx.send(());
    });
    ReadApart { bytes, end }
}

impl ReadApart {
    /// Everything written, once the command has ended. Something it left running may keep the pipe
    /// open: it is not waited for.
    fn text(self) -> String {
        let _ = self.end.recv_timeout(Duration::from_secs(2));
        let b = self.bytes.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&b).into_owned()
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\u{1b}' {
            if it.peek() == Some(&'[') {
                it.next();
                for d in it.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The id in `backgrounded · <id> · <name>`.
pub fn parse_backgrounded(out: &str) -> Option<String> {
    out.lines().find_map(|l| {
        let l = l.trim();
        let rest = l.strip_prefix("backgrounded")?;
        let id = rest.split('·').map(str::trim).find(|p| !p.is_empty())?;
        Some(id.to_string())
    })
}

/// Starts an agent for `g`. On failure the row is kept as `failed` with the reason.
pub fn start(
    conn: &Connection,
    cfg: &Config,
    paths: &Paths,
    g: &Game,
    o: &StartOptions,
    rovibe: &Path,
) -> anyhow::Result<Agent> {
    let given_task = !o.task.trim().is_empty();
    // No task: a short first prompt, so the session starts and waits for the user.
    let with_task;
    let o = if !given_task && o.mission.is_none() {
        with_task = StartOptions {
            task: cfg.agents.start_prompt().to_string(),
            ..o.clone()
        };
        &with_task
    } else {
        o
    };
    // An employee brings their CLI, model and name, unless the options say otherwise.
    let employee = match &o.employee {
        Some(slug) => {
            let env = cfg
                .environment(&g.environment)
                .with_context(|| format!("« {} » has no environment", g.slug))?;
            let e = crate::team::current(env, slug)?;
            anyhow::ensure!(
                e.profile.games.is_empty() || e.profile.games.iter().any(|x| x == &g.slug),
                "{} does not work on « {} » (their games: {})",
                e.profile.name,
                g.slug,
                e.profile.games.join(", ")
            );
            one_session_per_employee(conn, slug, &e.profile.name)?;
            Some(e.profile)
        }
        None => None,
    };
    // A task given to an employee is a mission (missions/<id>/MISSION.md): each mission is a fresh
    // session, and going on with one later starts another that reads its handover note.
    let mission = match (&employee, &o.mission) {
        (None, Some(_)) => bail!("a mission belongs to an employee: give --employee"),
        (Some(p), Some(id)) => {
            let env = cfg.environment(&g.environment).context("no environment")?;
            let m = crate::team::mission(env, &p.slug, id)?;
            if m.state != "open" {
                crate::team::set_mission_state(env, &p.slug, id, "open", cfg.memory.git)?;
            }
            Some(m)
        }
        (Some(p), None) if given_task && !o.chat => {
            let env = cfg.environment(&g.environment).context("no environment")?;
            Some(crate::team::create_mission(
                env,
                &p.slug,
                &crate::team::NewMission {
                    title: String::new(),
                    game: Some(g.slug.clone()),
                    instruction: o.task.trim().to_string(),
                    done_when: None,
                    checks: o.checks.clone(),
                },
                cfg.memory.git,
            )?)
        }
        _ => None,
    };
    let with_mission;
    let o = match &mission {
        Some(m) if !given_task => {
            with_mission = StartOptions {
                task: crate::team::continue_prompt(&m.title),
                ..o.clone()
            };
            &with_mission
        }
        _ => o,
    };
    let with_employee;
    let o = match &employee {
        Some(p) => {
            // Their model and effort, or RoVibe's pick from their specialty (team::work_of); a model
            // given for this start comes with its own effort.
            let cli = o.cli.clone().unwrap_or(p.cli.clone());
            let work = crate::team::work_of(&crate::team::Profile {
                cli: cli.clone(),
                ..p.clone()
            });
            let effort = match &o.model {
                Some(_) => o.effort.clone(),
                None => o.effort.clone().or(work.effort),
            };
            with_employee = StartOptions {
                cli: Some(cli),
                model: o.model.clone().or(work.model),
                effort,
                name: o.name.clone().or(Some(p.slug.clone())),
                ..o.clone()
            };
            &with_employee
        }
        None => o,
    };
    let cli = o.cli.clone().unwrap_or(cfg.agents.cli.clone());
    let profile = if cli == "claude" {
        None
    } else {
        Some(cfg.agents.profile(&cli).with_context(|| {
            format!(
                "unknown agent CLI « {cli} »: one of {}",
                cfg.agents.cli_names().join(", ")
            )
        })?)
    };
    // Another CLI runs in tmux; its backend is its name.
    let backend = match &profile {
        Some(_) => cli.clone(),
        None => o.backend.clone().unwrap_or(cfg.agents.backend.clone()),
    };
    anyhow::ensure!(
        profile.is_some() || crate::config::AGENT_BACKENDS.contains(&backend.as_str()),
        "unknown backend « {backend} »"
    );
    let cwd = match &o.cwd {
        Some(c) => {
            anyhow::ensure!(c.is_dir(), "{} is not a folder", c.display());
            std::fs::canonicalize(c)?
        }
        None => start_folder(cfg, g)?,
    };
    let at = now();
    let name = free_name(conn, o.name.as_deref(), &g.slug)?;
    let a = create(
        conn,
        &NewAgent {
            name,
            game_id: Some(g.id),
            task: Some(o.task.trim().to_string()),
            cwd: Some(cwd.to_string_lossy().into_owned()),
            backend: backend.clone(),
            model: o.model.clone().or(cfg.agents.model.clone()),
            // `claude --bg` picks the session id itself (and ignores --session-id): the SessionStart
            // hook records it. tmux sessions run plain `claude`, which takes ours.
            session_id: if backend == "tmux" && profile.is_none() {
                Some(new_uuid()?)
            } else {
                None
            },
            employee: employee.as_ref().map(|p| p.slug.clone()),
            mission: mission.as_ref().map(|m| m.id.clone()),
        },
        at,
    )?;
    // Two starts at once (a double click, the window and the command line): the first one keeps the
    // employee, the other gives up before anything runs.
    if let Some(slug) = &a.employee {
        let first: Option<String> = conn
            .query_row(
                "SELECT name FROM agent WHERE employee = ?1 AND id < ?2 \
                 AND state IN ('working','waiting','blocked') ORDER BY id LIMIT 1",
                params![slug, a.id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(first) = first {
            forget(conn, a.id)?;
            bail!(
                "{slug} already works in the session « {first} »: open that one. An employee works \
                 in one session at a time."
            );
        }
    }
    let g = &crate::ownership::refreshed(conn, g, now());
    let launch = match &profile {
        Some(p) => {
            let memory = if cfg.memory.briefing {
                // The team part first (who they are, their playbook and index: no auto memory here).
                let team = cfg.environment(&g.environment).and_then(|env| {
                    crate::team::briefing(
                        env,
                        a.employee.as_deref(),
                        true,
                        cfg.memory.briefing_chars,
                    )
                });
                let game = crate::memory::briefing(conn, cfg, &g.slug, cfg.memory.briefing_chars)
                    .ok()
                    .flatten();
                match (team, game) {
                    (Some(t), Some(m)) => Some(format!("{}\n\n{}", t.trim_end(), m.trim_end())),
                    (t, m) => t.or(m),
                }
            } else {
                None
            };
            // The game's context documents come with it.
            let memory = match (memory, crate::docs::briefing(cfg, g)) {
                (Some(m), Some(d)) => Some(format!("{}\n\n{}", m.trim_end(), d.trim_end())),
                (m, d) => m.or(d),
            };
            // The colleagues they can write to.
            let colleagues = cfg
                .environment(&g.environment)
                .and_then(|env| crate::teamtalk::briefing(cfg, env, a.employee.as_deref()?));
            let memory = match (memory, colleagues) {
                (Some(m), Some(d)) => Some(format!("{}\n\n{}", m.trim_end(), d.trim_end())),
                (m, d) => m.or(d),
            };
            // And the game map.
            let memory = match (
                memory,
                crate::gamemap::briefing(cfg, paths, g, crate::gamemap::BRIEFING_CHARS),
            ) {
                (Some(m), Some(d)) => Some(format!("{}\n\n{}", m.trim_end(), d.trim_end())),
                (m, d) => m.or(d),
            };
            // The mission and its handover note, when it goes on with one.
            let memory = match (memory, mission_briefing(cfg, g, &a)) {
                (Some(m), Some(d)) => Some(format!("{}\n\n{}", d.trim_end(), m.trim_end())),
                (m, d) => d.or(m),
            };
            plan_cli_launch(cfg, paths, g, &a, o, p, memory.as_deref(), rovibe, &cwd)?
        }
        None => plan_launch(cfg, paths, g, &a, o, rovibe, &cwd)?,
    };
    let result = run_with_timeout(launch.command(), Duration::from_secs(60));
    let fail = |why: String| -> anyhow::Error {
        let _ = update(
            conn,
            a.id,
            &Change {
                state: Some("failed".into()),
                last_message: Some(summary(&why)),
                ended: true,
                ..Change::default()
            },
            now(),
        );
        let hint = if why.contains("not trusted") {
            format!(
                "\nOpen a terminal in {}, run `claude` once and accept the trust prompt, then start the agent again.",
                cwd.display()
            )
        } else {
            String::new()
        };
        anyhow::anyhow!("agent « {} » did not start: {}{hint}", a.name, why.trim())
    };
    let (ok, out) = match result {
        Ok(r) => r,
        Err(e) => return Err(fail(format!("{e:#}"))),
    };
    if !ok {
        return Err(fail(if out.trim().is_empty() {
            format!("{} exited with an error", launch.program)
        } else {
            out
        }));
    }
    let handle = if uses_tmux(&backend) {
        tmux_session(&a)
    } else {
        parse_backgrounded(&out).unwrap_or_else(|| a.name.clone())
    };
    let a = update(
        conn,
        a.id,
        &Change {
            handle: Some(handle),
            ..Change::default()
        },
        now(),
    )?
    .unwrap_or(a);
    crate::journal::log(
        conn,
        "user",
        a.game_id,
        "agent.start",
        &json!({ "agent": a.id, "name": a.name, "task": a.task, "backend": a.backend }),
    )?;
    Ok(a)
}

/// The command that shows the agent's session in a terminal (`claude attach`, `tmux attach`).
pub fn attach_command(a: &Agent) -> Vec<String> {
    let handle = a
        .handle
        .clone()
        .or(a.session_id.clone())
        .unwrap_or(a.name.clone());
    if uses_tmux(&a.backend) {
        vec!["tmux".into(), "attach-session".into(), "-t".into(), handle]
    } else {
        vec![claude_bin(), "attach".into(), handle]
    }
}

/// Stops the session (its conversation is kept) and marks the agent stopped.
pub fn stop(conn: &Connection, a: &Agent) -> anyhow::Result<Agent> {
    if let Some(h) = &a.handle {
        let mut c = if uses_tmux(&a.backend) {
            let mut c = Command::new("tmux");
            c.args(["kill-session", "-t", h]);
            c
        } else {
            let mut c = Command::new(claude_bin());
            c.args(["stop", h]);
            c
        };
        if let Some(cwd) = a.cwd.as_deref().filter(|d| Path::new(d).is_dir()) {
            c.current_dir(cwd);
        }
        let (ok, out) = run_with_timeout(c, Duration::from_secs(30))?;
        // Already gone is fine; anything else is reported.
        if !ok && a.is_active() && !out.to_lowercase().contains("no ") {
            bail!("could not stop « {} »: {}", a.name, out.trim());
        }
    }
    let c = Change {
        state: Some("stopped".into()),
        waiting_for: Some(None),
        ended: true,
        ..Change::default()
    };
    let out = update(conn, a.id, &c, now())?.unwrap_or_else(|| a.clone());
    crate::journal::log(
        conn,
        "user",
        a.game_id,
        "agent.stop",
        &json!({ "agent": a.id, "name": a.name }),
    )?;
    Ok(out)
}

/// The agents of the old list, from before the team (one agent per task, no employee): the update that
/// brought the team marked them (migration 20).
pub fn legacy(conn: &Connection) -> anyhow::Result<Vec<Agent>> {
    let mut st = conn.prepare(&format!("{SELECT} WHERE a.legacy = 1 ORDER BY a.id"))?;
    let rows = st.query_map([], from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Removes every agent of the old list (`delete`, one by one): the team replaces it. Returns how many
/// went, and what could not be cleaned up.
pub fn retire_legacy(conn: &Connection, paths: &Paths) -> anyhow::Result<(usize, Vec<String>)> {
    let mut n = 0;
    let mut notes = vec![];
    for a in legacy(conn)? {
        match delete(conn, paths, &a) {
            Ok(more) => {
                n += 1;
                notes.extend(more.into_iter().map(|m| format!("{}: {m}", a.name)));
            }
            Err(e) => notes.push(format!("{}: {e:#}", a.name)),
        }
    }
    Ok((n, notes))
}

/// Deletes an agent for good: stops its session when it runs, takes it off Claude Code's background
/// list (`claude rm`, which also removes its worktree when nothing would be lost), then removes it from
/// RoVibe with its files. Claude Code keeps the transcript in its own history (`claude --resume`).
/// Returns what could not be cleaned up, for the user.
pub fn delete(conn: &Connection, paths: &Paths, a: &Agent) -> anyhow::Result<Vec<String>> {
    let mut notes = vec![];
    if a.is_active() {
        if let Err(e) = stop(conn, a) {
            notes.push(format!("{e:#}"));
        }
    }
    if !uses_tmux(&a.backend) {
        if let Some(h) = &a.handle {
            let mut c = Command::new(claude_bin());
            c.args(["rm", h]);
            if let Some(cwd) = a.cwd.as_deref().filter(|d| Path::new(d).is_dir()) {
                c.current_dir(cwd);
            }
            match run_with_timeout(c, Duration::from_secs(30)) {
                Ok((true, _)) => {}
                // Already gone from Claude's list, or a Claude Code without `rm`: nothing to report.
                Ok((false, out))
                    if out.to_lowercase().contains("no ") || out.contains("unknown command") => {}
                Ok((false, out)) => notes.push(format!(
                    "Claude Code kept its background session: {}",
                    out.trim()
                )),
                Err(e) => notes.push(format!("claude rm: {e:#}")),
            }
        }
    }
    forget(conn, a.id)?;
    let _ = std::fs::remove_dir_all(paths.state_dir.join("agents").join(a.id.to_string()));
    crate::journal::log(
        conn,
        "user",
        a.game_id,
        "agent.delete",
        &json!({ "agent": a.id, "name": a.name, "notes": notes }),
    )?;
    Ok(notes)
}

// ---------------------------------------------------------------------------------------------
// Talking to a running agent, reading what it shows (the orchestrator, docs/DISCORD.md)

/// What happened to a message for an agent.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub enum Delivery {
    /// Typed into its session.
    Typed,
    /// Its session had ended or was idle: resumed with the message as the next prompt.
    Resumed,
}

/// Puts `text` into a tmux session as a paste (line breaks do not send it early), then presses Enter.
fn tmux_paste(session: &str, text: &str) -> anyhow::Result<()> {
    let buf = format!("rovibe-msg-{}", std::process::id());
    let mut load = Command::new("tmux")
        .args(["load-buffer", "-b", &buf, "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("running tmux")?;
    if let Some(mut i) = load.stdin.take() {
        use std::io::Write;
        i.write_all(text.as_bytes())?;
    }
    anyhow::ensure!(load.wait()?.success(), "tmux load-buffer failed");
    for args in [
        vec!["paste-buffer", "-p", "-d", "-b", &buf, "-t", session],
        vec!["send-keys", "-t", session, "Enter"],
    ] {
        let st = Command::new("tmux")
            .args(&args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        anyhow::ensure!(st.success(), "tmux {} failed", args[0]);
        std::thread::sleep(Duration::from_millis(150));
    }
    Ok(())
}

/// Gives `text` to agent `a` as its next prompt.
///
/// A tmux session that runs gets it typed in (the CLI queues it if it is busy). A Claude Code
/// background session cannot be typed into from outside: it is stopped and resumed with the message
/// (`claude --bg --resume`), its conversation kept. Do not call this while such a session is working:
/// it would be interrupted (the orchestrator queues those messages until the agent's turn ends).
pub fn deliver(
    conn: &Connection,
    cfg: &Config,
    paths: &Paths,
    a: &Agent,
    text: &str,
    rovibe: &Path,
) -> anyhow::Result<(Agent, Delivery)> {
    let text = text.trim();
    anyhow::ensure!(!text.is_empty(), "empty message");
    if uses_tmux(&a.backend) {
        if let Some(h) = a.handle.as_deref().filter(|h| tmux_has(h)) {
            tmux_paste(h, text)?;
            let c = Change {
                state: Some("working".into()),
                waiting_for: Some(None),
                unarchive: true,
                ..Change::default()
            };
            let a = update(conn, a.id, &c, now())?.unwrap_or_else(|| a.clone());
            journal_send(conn, &a, text, "typed")?;
            return Ok((a, Delivery::Typed));
        }
        anyhow::ensure!(
            a.backend == "tmux",
            "« {} »'s {} session has ended: start a new agent for this game",
            a.name,
            a.backend
        );
    }
    let sid = a.session_id.clone().with_context(|| {
        format!(
            "« {} » has no Claude Code session id yet: wait until it has started",
            a.name
        )
    })?;
    let gid = a
        .game_id
        .with_context(|| format!("« {} » belongs to no game", a.name))?;
    let g = games::get(conn, &gid.to_string())?;
    let cwd = a
        .cwd
        .as_deref()
        .map(PathBuf::from)
        .filter(|d| d.is_dir())
        .with_context(|| format!("the folder of « {} » is gone", a.name))?;
    // An idle background session still runs: stop it so the resume continues it, not a copy.
    if a.backend == "claude-bg" {
        if let Some(h) = &a.handle {
            let mut c = Command::new(claude_bin());
            c.args(["stop", h]).current_dir(&cwd);
            let _ = run_with_timeout(c, Duration::from_secs(30));
        }
    }
    let o = StartOptions {
        task: text.to_string(),
        model: a.model.clone(),
        backend: Some(a.backend.clone()),
        resume: Some(sid),
        // The mode it was in, whatever `[agents] permission_mode` says for new sessions.
        permission_mode: permission_mode(conn, a.id),
        ..StartOptions::default()
    };
    let g = crate::ownership::refreshed(conn, &g, now());
    let launch = plan_launch(cfg, paths, &g, a, &o, rovibe, &cwd)?;
    let (ok, out) = run_with_timeout(launch.command(), Duration::from_secs(60))?;
    anyhow::ensure!(
        ok,
        "could not resume « {} »: {}",
        a.name,
        if out.trim().is_empty() {
            "claude exited with an error"
        } else {
            out.trim()
        }
    );
    let handle = if uses_tmux(&a.backend) {
        Some(tmux_session(a))
    } else {
        parse_backgrounded(&out)
    };
    let c = Change {
        state: Some("working".into()),
        waiting_for: Some(None),
        handle,
        unarchive: true,
        ..Change::default()
    };
    let a = update(conn, a.id, &c, now())?.unwrap_or_else(|| a.clone());
    journal_send(conn, &a, text, "resumed")?;
    Ok((a, Delivery::Resumed))
}

fn journal_send(conn: &Connection, a: &Agent, text: &str, how: &str) -> anyhow::Result<()> {
    crate::journal::log(
        conn,
        "orchestrator",
        a.game_id,
        "agent.message",
        &json!({ "agent": a.id, "name": a.name, "how": how, "message": summary(text) }),
    )
}

/// Runs `c` and returns its output, killed after `limit`. Reads while it runs (long outputs).
fn run_capture(mut c: Command, limit: Duration) -> anyhow::Result<String> {
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = c.spawn().context("starting the command")?;
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(limit) {
        Ok(out) => {
            let out = out?;
            let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
            if !out.status.success() {
                s.push_str(&String::from_utf8_lossy(&out.stderr));
            }
            Ok(strip_ansi(&s))
        }
        Err(_) => {
            unsafe {
                libc::kill(pid as i32, libc::SIGKILL);
            }
            bail!("no answer after {} s", limit.as_secs())
        }
    }
}

/// The last `lines` lines an agent's session shows (`claude logs`, or the tmux pane).
pub fn screen(a: &Agent, lines: usize) -> anyhow::Result<String> {
    let lines = lines.clamp(5, 400);
    let h = a
        .handle
        .clone()
        .with_context(|| format!("« {} » has no session yet", a.name))?;
    let mut c;
    if uses_tmux(&a.backend) {
        anyhow::ensure!(tmux_has(&h), "« {} »'s session has ended", a.name);
        c = Command::new("tmux");
        c.args([
            "capture-pane",
            "-p",
            "-J",
            "-t",
            &h,
            "-S",
            &format!("-{lines}"),
        ]);
    } else {
        c = Command::new(claude_bin());
        c.args(["logs", &h]);
        if let Some(d) = a.cwd.as_deref().filter(|d| Path::new(d).is_dir()) {
            c.current_dir(d);
        }
    }
    let out = run_capture(c, Duration::from_secs(20))?;
    let all: Vec<&str> = out.lines().map(str::trim_end).collect();
    // Trailing blank lines of a terminal screen say nothing.
    let end = all.iter().rposition(|l| !l.is_empty()).map_or(0, |i| i + 1);
    let start = end.saturating_sub(lines);
    Ok(all[start..end].join("\n"))
}

/// The newest picture in the game's captures folder (play tests, camera views, perf…) taken since
/// `since`, three folders deep at most.
pub fn latest_capture(cfg: &Config, g: &Game, since: i64) -> Option<PathBuf> {
    let dir = games::folders(cfg, g).remove("captures")?;
    let since = std::time::UNIX_EPOCH + Duration::from_secs(since.max(0) as u64);
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    let mut todo = vec![(dir, 0)];
    while let Some((d, depth)) = todo.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let path = e.path();
            let Ok(md) = e.metadata() else {
                continue;
            };
            if md.is_dir() {
                if depth < 3 {
                    todo.push((path, depth + 1));
                }
                continue;
            }
            let picture = path
                .extension()
                .and_then(|x| x.to_str())
                .is_some_and(|x| matches!(x.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg"));
            let Ok(at) = md.modified() else {
                continue;
            };
            if picture && at >= since && best.as_ref().is_none_or(|(b, _)| at > *b) {
                best = Some((at, path));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Where the hook keeps an agent's last full answer.
pub fn last_answer_file(paths: &Paths, id: i64) -> PathBuf {
    paths
        .state_dir
        .join("agents")
        .join(id.to_string())
        .join("last_answer.md")
}

/// There while the agent's last answer to the user has not been looked at (chat or terminal).
fn unseen_mark(paths: &Paths, id: i64) -> PathBuf {
    paths
        .state_dir
        .join("agents")
        .join(id.to_string())
        .join("unseen")
}

/// The end of a turn (`seen`: false) or the user looking at the conversation (true). Whether they had not
/// looked at it yet.
pub fn mark_seen(paths: &Paths, id: i64, seen: bool) -> bool {
    let f = unseen_mark(paths, id);
    if seen {
        std::fs::remove_file(&f).is_ok()
    } else {
        if let Some(d) = f.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&f, "");
        true
    }
}

/// Employee `slug`'s finished conversation whose answer the user has not looked at yet, among `agents`: only
/// their newest one counts.
pub fn unseen<'a>(paths: &Paths, agents: &'a [Agent], slug: &str) -> Option<&'a Agent> {
    agents
        .iter()
        .filter(|a| a.employee.as_deref() == Some(slug))
        .max_by_key(|a| a.id)
        .filter(|a| !a.is_active() && !a.is_archived() && unseen_mark(paths, a.id).exists())
}

/// Keeps an agent's last full answer (the `Stop` hook), at most 20 000 characters (the end).
pub fn save_last_answer(paths: &Paths, id: i64, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    let n = text.chars().count();
    let kept: String = if n > 20_000 {
        format!("…{}", text.chars().skip(n - 20_000).collect::<String>())
    } else {
        text.to_string()
    };
    let f = last_answer_file(paths, id);
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = crate::util::write_atomic(&f, kept.as_bytes());
}

/// The agent's last full answer, when the hook saw one.
pub fn last_answer(paths: &Paths, id: i64) -> Option<String> {
    std::fs::read_to_string(last_answer_file(paths, id))
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// Where the hooks note the session's transcript (Claude Code gives its path to every hook).
fn transcript_note(paths: &Paths, id: i64) -> PathBuf {
    paths
        .state_dir
        .join("agents")
        .join(id.to_string())
        .join("transcript_path")
}

/// Notes the transcript of an agent's session (the chat window reads it).
pub fn save_transcript_path(paths: &Paths, id: i64, path: &str) {
    let f = transcript_note(paths, id);
    if std::fs::read_to_string(&f).ok().as_deref() == Some(path) {
        return;
    }
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = crate::util::write_atomic(&f, path.as_bytes());
}

/// The transcript of an agent's session (JSON lines), when a hook gave it.
pub fn transcript_path(paths: &Paths, id: i64) -> Option<PathBuf> {
    std::fs::read_to_string(transcript_note(paths, id))
        .ok()
        .map(|p| PathBuf::from(p.trim()))
        .filter(|p| p.is_file())
}

/// One message of a conversation, for the chat window.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChatMessage {
    /// `user`, `assistant`, `colleague` (they wrote to this employee) or `to_colleague` (this employee
    /// wrote to them).
    pub role: String,
    pub text: String,
    /// ISO time, when the transcript has one.
    pub at: Option<String>,
    /// The colleague's name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub colleague: Option<String>,
}

/// The conversation of a Claude Code transcript: what the user wrote and what the agent answered,
/// without tool calls, tool output, hook context or command wrappers. Consecutive texts of the same
/// side are one message.
pub fn chat_messages(jsonl: &str) -> Vec<ChatMessage> {
    let mut out: Vec<ChatMessage> = vec![];
    for line in jsonl.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if v["isMeta"].as_bool() == Some(true)
            || v["isSidechain"].as_bool() == Some(true)
            || v["isCompactSummary"].as_bool() == Some(true)
        {
            continue;
        }
        let role = match v["type"].as_str() {
            Some("user") => "user",
            Some("assistant") => "assistant",
            _ => continue,
        };
        let text = match &v["message"]["content"] {
            Value::String(s) => s.clone(),
            Value::Array(items) => items
                .iter()
                .filter(|it| it["type"] == "text")
                .filter_map(|it| it["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n"),
            _ => continue,
        };
        let text = text.trim();
        if text.is_empty() || text.starts_with('<') {
            continue;
        }
        let at = v["timestamp"].as_str().map(str::to_string);
        let theirs = if role == "user" {
            crate::teamtalk::parse(text)
        } else {
            vec![]
        };
        if !theirs.is_empty() {
            out.extend(theirs.into_iter().map(|m| ChatMessage {
                role: "colleague".into(),
                text: m.text,
                at: at.clone(),
                colleague: Some(m.from),
            }));
            continue;
        }
        match out.last_mut() {
            Some(m) if m.role == role => {
                m.text.push_str("\n\n");
                m.text.push_str(text);
                if at.is_some() {
                    m.at = at;
                }
            }
            _ => out.push(ChatMessage {
                role: role.into(),
                text: text.to_string(),
                at,
                colleague: None,
            }),
        }
    }
    out
}

/// One entry of `claude agents --json`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct BgEntry {
    /// Background id (what `claude attach` takes). Older Claude Code versions list none.
    pub id: Option<String>,
    pub session_id: Option<String>,
    pub name: Option<String>,
    pub state: String,
    pub waiting_for: Option<String>,
    pub cwd: Option<String>,
    pub pid: Option<u32>,
}

pub fn parse_bg_list(v: &Value) -> Vec<BgEntry> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    let id = e["id"].as_str().map(String::from);
                    let session_id = e["sessionId"].as_str().map(String::from);
                    if id.is_none() && session_id.is_none() {
                        return None;
                    }
                    // Newer versions give `state`; older ones only `status` (busy / idle) while alive.
                    let state = match (e["state"].as_str(), e["status"].as_str()) {
                        (Some(s), _) => s.to_string(),
                        (None, Some("busy")) => "working".into(),
                        (None, Some("waiting")) => "blocked".into(),
                        _ => "alive".into(),
                    };
                    Some(BgEntry {
                        id,
                        session_id,
                        name: e["name"].as_str().map(String::from),
                        state,
                        waiting_for: e["waitingFor"].as_str().map(String::from),
                        cwd: e["cwd"].as_str().map(String::from),
                        pid: e["pid"].as_u64().map(|p| p as u32),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Asks Claude Code for its sessions (`claude agents --json --all`; without `--all` on versions that
/// do not know it, which list running sessions only).
pub fn claude_sessions() -> anyhow::Result<Vec<BgEntry>> {
    let run = |all: bool| {
        let mut c = Command::new(claude_bin());
        c.args(["agents", "--json"]);
        if all {
            c.arg("--all");
        }
        run_with_timeout(c, Duration::from_secs(20))
    };
    let (mut ok, mut out) = run(true)?;
    if !ok && out.contains("unknown option") {
        (ok, out) = run(false)?;
    }
    anyhow::ensure!(ok, "claude agents --json failed: {}", out.trim());
    let start = out
        .find('[')
        .context("claude agents --json printed no list")?;
    let v: Value =
        serde_json::from_str(out[start..].trim()).context("reading claude agents --json")?;
    Ok(parse_bg_list(&v))
}

/// The change that brings `a` in line with what Claude Code reports (`None` = not listed).
pub fn change_for_entry(a: &Agent, e: Option<&BgEntry>) -> Option<Change> {
    let Some(e) = e else {
        // Gone from Claude's list while we thought it ran.
        return a.is_active().then(|| Change {
            state: Some("stopped".into()),
            waiting_for: Some(None),
            ended: true,
            ..Change::default()
        });
    };
    let mut c = Change::default();
    match e.state.as_str() {
        "working" => {
            c.state = Some("working".into());
            c.waiting_for = Some(None);
        }
        "blocked" => {
            c.state = Some("waiting".into());
            // Keep the hook's more precise text when there is one.
            if a.state != "waiting" || a.waiting_for.is_none() {
                c.waiting_for = Some(e.waiting_for.clone().or(Some("needs you".into())));
            }
        }
        "done" | "failed" | "stopped" => {
            c.state = Some(e.state.clone());
            c.waiting_for = Some(None);
            c.ended = e.state != "done";
        }
        // Older versions: alive and idle. The hooks know better whether it is done or waiting;
        // only an agent recorded as gone comes back.
        "alive" => {
            if matches!(a.state.as_str(), "stopped" | "failed") && a.ended_at.is_some() {
                c.state = Some("done".into());
            }
        }
        _ => return None,
    }
    if let Some(id) = &e.id {
        if a.handle.as_ref() != Some(id) {
            c.handle = Some(id.clone());
        }
    }
    if let Some(cwd) = &e.cwd {
        if a.cwd.as_ref() != Some(cwd) && a.worktree.as_ref() != Some(cwd) {
            c.worktree = Some(Some(cwd.clone()));
        }
    }
    Some(c)
}

/// Reconciles the agents still marked active (and the Claude ones listed) with reality. Returns those
/// that changed.
pub fn reconcile(
    conn: &Connection,
    sessions: Option<&[BgEntry]>,
    tmux_alive: &dyn Fn(&str) -> bool,
    at: i64,
) -> anyhow::Result<Vec<Agent>> {
    let mut changed = vec![];
    // Archived agents only while they may still change (one resumed from the archive).
    for a in list(conn, true, None)?
        .into_iter()
        .filter(|a| !a.is_archived() || a.is_active())
    {
        let c = match uses_tmux(&a.backend) {
            true => {
                if !a.is_active() {
                    continue;
                }
                match &a.handle {
                    Some(h) if !tmux_alive(h) => Some(Change {
                        state: Some("stopped".into()),
                        waiting_for: Some(None),
                        ended: true,
                        ..Change::default()
                    }),
                    _ => None,
                }
            }
            false => {
                let Some(list) = sessions else { continue };
                if a.handle.is_none() && a.session_id.is_none() {
                    continue;
                }
                let e = list.iter().find(|e| {
                    (a.session_id.is_some() && e.session_id == a.session_id)
                        || (a.handle.is_some() && e.id.is_some() && e.id == a.handle)
                });
                if e.is_none() && !a.is_active() {
                    continue;
                }
                change_for_entry(&a, e)
            }
        };
        if let Some(c) = c {
            if let Some(u) = update(conn, a.id, &c, at)? {
                changed.push(u);
            }
        }
    }
    Ok(changed)
}

/// Brings the recorded states in line with Claude Code and tmux (quietly keeps the recorded states
/// when Claude Code cannot be asked). Returns the agents that changed.
pub fn sync_all(conn: &Connection) -> anyhow::Result<Vec<Agent>> {
    let rows: Vec<Agent> = list(conn, true, None)?
        .into_iter()
        .filter(|a| !a.is_archived() || a.is_active())
        .collect();
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let sessions = if rows.iter().any(|a| a.backend == "claude-bg") {
        claude_sessions().ok()
    } else {
        None
    };
    reconcile(conn, sessions.as_deref(), &tmux_has, now())
}

/// True when tmux has a session of that name.
pub fn tmux_has(session: &str) -> bool {
    Command::new("tmux")
        .args(["has-session", "-t", session])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

// ---------------------------------------------------------------------------------------------
// `rovibe setup hooks`: the asset guard in the user's own Claude settings (optional)

/// Claude Code's user settings file.
pub fn claude_settings_file() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::util::home_dir().join(".claude"))
        .join("settings.json")
}

fn is_ours(hook: &Value) -> bool {
    hook["command"]
        .as_str()
        .is_some_and(|c| c.contains("rovibe") && c.ends_with(" assets guard"))
}

/// `settings` with RoVibe's guard removed, then added again unless `remove`. Other hooks are kept.
pub fn merge_guard(mut settings: Value, guard: Option<Value>) -> Value {
    if !settings.is_object() {
        settings = json!({});
    }
    let hooks = settings
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let pre = hooks
        .as_object_mut()
        .unwrap()
        .entry("PreToolUse")
        .or_insert_with(|| json!([]));
    if let Some(arr) = pre.as_array_mut() {
        for entry in arr.iter_mut() {
            if let Some(hs) = entry["hooks"].as_array_mut() {
                hs.retain(|h| !is_ours(h));
            }
        }
        arr.retain(|e| e["hooks"].as_array().is_none_or(|h| !h.is_empty()));
        if let Some(g) = guard {
            arr.push(g);
        }
    }
    let h = settings["hooks"].as_object_mut().unwrap();
    if h["PreToolUse"].as_array().is_some_and(|a| a.is_empty()) {
        h.remove("PreToolUse");
    }
    if h.is_empty() {
        settings.as_object_mut().unwrap().remove("hooks");
    }
    settings
}

/// Writes the merged settings, keeping a copy of the old file next to it. Returns the backup path
/// (`None` when nothing changed or there was no file).
pub fn install_guard(
    file: &Path,
    guard: Option<Value>,
    at: i64,
) -> anyhow::Result<(bool, Option<PathBuf>)> {
    let old = std::fs::read_to_string(file).ok();
    let current: Value = match &old {
        Some(s) if !s.trim().is_empty() => serde_json::from_str(s)
            .with_context(|| format!("{} is not valid JSON: fix it first", file.display()))?,
        _ => json!({}),
    };
    let merged = merge_guard(current.clone(), guard);
    if merged == current {
        return Ok((false, None));
    }
    let backup = match &old {
        Some(s) => {
            let b = file.with_file_name(format!(
                "{}.rovibe-backup-{}",
                file.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "settings.json".into()),
                crate::util::stamp(at)
            ));
            std::fs::write(&b, s)?;
            Some(b)
        }
        None => None,
    };
    if let Some(p) = file.parent() {
        std::fs::create_dir_all(p)?;
    }
    crate::util::write_atomic(
        file,
        (serde_json::to_string_pretty(&merged)? + "\n").as_bytes(),
    )?;
    Ok((true, backup))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::games::NewGame;

    #[test]
    fn chat_keeps_only_the_conversation() {
        let t = [
            r#"{"type":"user","message":{"content":"Add a shop"},"timestamp":"t1"}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"hook context"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Sure."},{"type":"tool_use","name":"Read"}]},"timestamp":"t2"}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","content":"file"}]}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Done."}]},"timestamp":"t3"}"#,
            r#"{"type":"assistant","isSidechain":true,"message":{"content":[{"type":"text","text":"intern"}]}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/clear</command-name>"}}"#,
            "not json",
        ]
        .join("\n");
        let m = chat_messages(&t);
        assert_eq!(m.len(), 2);
        assert_eq!(
            (m[0].role.as_str(), m[0].text.as_str()),
            ("user", "Add a shop")
        );
        assert_eq!(m[1].text, "Sure.\n\nDone.");
        assert_eq!(m[1].at.as_deref(), Some("t3"));
    }

    fn setup() -> (Connection, Config, Game, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        let conn = crate::db::open_in_memory().unwrap();
        let mut cfg = Config::default();
        cfg.environments.push(crate::config::Environment::new(
            "main",
            &d.path().to_string_lossy(),
        ));
        cfg.active_environment = Some("main".into());
        let g = games::add(
            &conn,
            &cfg,
            NewGame {
                name: "Boat Race".into(),
                ..NewGame::default()
            },
        )
        .unwrap();
        (conn, cfg, g, d)
    }

    fn agent(conn: &Connection, g: &Game) -> Agent {
        agent_with(conn, g, "s-1")
    }

    #[test]
    fn an_employee_works_in_one_session_at_a_time() {
        let (conn, _cfg, g, _d) = setup();
        let jack = |name: &str| {
            create(
                &conn,
                &NewAgent {
                    name: name.into(),
                    game_id: Some(g.id),
                    backend: "tmux".into(),
                    employee: Some("jack".into()),
                    ..NewAgent::default()
                },
                1,
            )
            .unwrap()
        };
        assert!(one_session_per_employee(&conn, "jack", "Jack").is_ok());
        // Busy (working, waiting for you): a second session is refused, and says which one to open.
        let a = jack("jack");
        let e = one_session_per_employee(&conn, "jack", "Jack").unwrap_err();
        assert!(format!("{e:#}").contains("« jack »"), "{e:#}");
        update(
            &conn,
            a.id,
            &Change {
                state: Some("waiting".into()),
                ..Change::default()
            },
            2,
        )
        .unwrap();
        assert!(one_session_per_employee(&conn, "jack", "Jack").is_err());
        // Idle after its turn: it is closed (the conversation is kept) and the new one may start.
        update(
            &conn,
            a.id,
            &Change {
                state: Some("done".into()),
                ..Change::default()
            },
            3,
        )
        .unwrap();
        assert_eq!(
            open_session(&conn, "jack").unwrap().map(|x| x.id),
            Some(a.id)
        );
        one_session_per_employee(&conn, "jack", "Jack").unwrap();
        assert_eq!(get(&conn, a.id).unwrap().state, "stopped");
        assert!(open_session(&conn, "jack").unwrap().is_none());
        // Someone else's sessions do not count.
        assert!(one_session_per_employee(&conn, "bob", "Bob").is_ok());
    }

    fn agent_with(conn: &Connection, g: &Game, sid: &str) -> Agent {
        create(
            conn,
            &NewAgent {
                name: free_name(conn, None, &g.slug).unwrap(),
                game_id: Some(g.id),
                task: Some("fix the shop".into()),
                cwd: Some("/w/boat".into()),
                backend: "claude-bg".into(),
                session_id: Some(sid.into()),
                ..NewAgent::default()
            },
            100,
        )
        .unwrap()
    }

    #[test]
    fn archive_restore_and_lists() {
        let (conn, _cfg, g, _d) = setup();
        let a = agent(&conn, &g);
        let b = agent_with(&conn, &g, "s-2");
        let a2 = set_archived(&conn, a.id, true, 500).unwrap();
        assert_eq!(a2.archived_at, Some(500));
        // Archiving again keeps the first date.
        assert_eq!(
            set_archived(&conn, a.id, true, 900).unwrap().archived_at,
            Some(500)
        );
        let ids = |l: Vec<Agent>| l.into_iter().map(|a| a.id).collect::<Vec<_>>();
        assert_eq!(ids(list(&conn, false, Some(g.id)).unwrap()), vec![b.id]);
        assert_eq!(ids(list(&conn, true, None).unwrap()), vec![b.id, a.id]);
        assert_eq!(ids(archived(&conn, Some(g.id)).unwrap()), vec![a.id]);
        assert!(!set_archived(&conn, a.id, false, 600).unwrap().is_archived());
        assert!(archived(&conn, None).unwrap().is_empty());
    }

    #[test]
    fn archive_idle_skips_busy_recent_and_open() {
        let (conn, _cfg, g, _d) = setup();
        let day = 86_400;
        let done_old = agent_with(&conn, &g, "s-1");
        update(&conn, done_old.id, &Change::state("done"), 1_000).unwrap();
        let stopped_old = agent_with(&conn, &g, "s-2");
        update(&conn, stopped_old.id, &Change::state("stopped"), 1_000).unwrap();
        let waiting_old = agent_with(&conn, &g, "s-3");
        update(&conn, waiting_old.id, &Change::state("waiting"), 1_000).unwrap();
        let done_recent = agent_with(&conn, &g, "s-4");
        update(&conn, done_recent.id, &Change::state("done"), 1_000 + day).unwrap();
        let open_old = agent_with(&conn, &g, "s-5");
        update(&conn, open_old.id, &Change::state("done"), 1_000).unwrap();

        let n = archive_idle(&conn, day, &[open_old.id], 1_000 + day + 10).unwrap();
        assert_eq!(n, 2);
        let arch: Vec<_> = archived(&conn, None)
            .unwrap()
            .iter()
            .map(|a| a.id)
            .collect();
        assert!(arch.contains(&done_old.id) && arch.contains(&stopped_old.id));
        assert_eq!(arch.len(), 2);
        // 0 hours: never.
        assert_eq!(archive_idle(&conn, 0, &[], i64::MAX / 2).unwrap(), 0);
    }

    #[test]
    fn writing_to_an_archived_agent_brings_it_back() {
        let (conn, _cfg, g, _d) = setup();
        let a = agent(&conn, &g);
        update(&conn, a.id, &Change::state("done"), 200).unwrap();
        let a = set_archived(&conn, a.id, true, 300).unwrap();
        // Resuming the session (opening it) leaves it archived.
        let resume =
            json!({"hook_event_name": "SessionStart", "session_id": "s-1", "source": "resume"});
        apply_hook(&conn, &resume, Some(a.id), 400).unwrap();
        assert!(get(&conn, a.id).unwrap().is_archived());
        // Already working: the prompt still brings it back.
        let prompt = json!({"hook_event_name": "UserPromptSubmit", "session_id": "s-1"});
        let e = apply_hook(&conn, &prompt, Some(a.id), 500)
            .unwrap()
            .unwrap();
        assert!(!e.agent.is_archived());
        assert_eq!(e.agent.state, "working");
    }

    #[test]
    fn delete_removes_the_row_and_its_files() {
        let (conn, _cfg, g, d) = setup();
        let paths = Paths::under(d.path());
        let a = agent(&conn, &g);
        let dir = paths.state_dir.join("agents").join(a.id.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        update(&conn, a.id, &Change::state("done"), 200).unwrap();
        let a = get(&conn, a.id).unwrap();
        delete(&conn, &paths, &a).unwrap();
        assert!(find(&conn, &a.name).unwrap().is_none());
        assert!(!dir.exists());
    }

    #[test]
    fn the_old_list_goes_once() {
        let (conn, _cfg, g, d) = setup();
        let paths = Paths::under(d.path());
        let old = agent(&conn, &g);
        let kept = create(
            &conn,
            &NewAgent {
                name: "lea".into(),
                game_id: Some(g.id),
                backend: "claude-bg".into(),
                employee: Some("lea".into()),
                ..NewAgent::default()
            },
            100,
        )
        .unwrap();
        // What migration 20 does to the rows of the old list.
        conn.execute("UPDATE agent SET legacy = 1 WHERE employee IS NULL", [])
            .unwrap();
        assert_eq!(legacy(&conn).unwrap().len(), 1);
        let (n, notes) = retire_legacy(&conn, &paths).unwrap();
        assert_eq!((n, notes.len()), (1, 0), "{notes:?}");
        assert!(find(&conn, &old.name).unwrap().is_none());
        assert!(find(&conn, &kept.name).unwrap().is_some());
        // New agents are not of the old list.
        agent(&conn, &g);
        assert!(legacy(&conn).unwrap().is_empty());
        assert_eq!(retire_legacy(&conn, &paths).unwrap().0, 0);
    }

    #[test]
    fn names_are_unique() {
        let (conn, _, g, _d) = setup();
        let a = agent(&conn, &g);
        assert_eq!(a.name, "boat-race-1");
        assert_eq!(free_name(&conn, None, &g.slug).unwrap(), "boat-race-2");
        assert_eq!(
            free_name(&conn, Some("Boat Race 1"), &g.slug).unwrap(),
            "boat-race-1-2"
        );
        assert_eq!(free_name(&conn, Some("UI"), &g.slug).unwrap(), "ui");
        assert_eq!(resolve(&conn, "boat-race-1").unwrap().id, a.id);
        assert_eq!(resolve(&conn, &format!("#{}", a.id)).unwrap().id, a.id);
        assert_eq!(resolve(&conn, "s-1").unwrap().id, a.id);
        assert!(find(&conn, "nobody").unwrap().is_none());
    }

    #[test]
    fn studio_calls_keep_the_studio_lock() {
        let (conn, _, g, _d) = setup();
        let a = agent(&conn, &g);
        let h = crate::locks::Holder {
            label: "agent:x".into(),
            agent_id: Some(a.id),
            owner: crate::procs::ProcId {
                pid: 1,
                starttime: 1,
            },
        };
        let rq = crate::locks::Request {
            resource: crate::locks::Resource::Studio,
            holder: &h,
            game_id: None,
            ttl_s: 3600,
            max_hold_s: 3600,
            idle_s: 300,
            holders: 1,
        };
        crate::locks::try_acquire(&conn, &rq, 100, &|_| true).unwrap();
        let deadline =
            || crate::locks::holders(&conn, crate::locks::Resource::Studio).unwrap()[0].deadline();
        assert_eq!(deadline(), 400);
        let call = |ev: &str, tool: &str, at: i64| {
            apply_hook(
                &conn,
                &json!({"hook_event_name": ev, "tool_name": tool}),
                Some(a.id),
                at,
            )
            .unwrap();
        };
        call("PostToolUse", "Bash", 350);
        assert_eq!(deadline(), 400);
        // A long Studio call is in use until it ends.
        call("PreToolUse", "mcp__roblox-studio__run_code", 350);
        assert!(deadline() > 1000);
        call("PostToolUse", "mcp__roblox-studio__run_code", 380);
        assert_eq!(deadline(), 680);

        // Studio calls without the lock are refused; RoVibe's own tools and other tools are not.
        let deny = |tool: &str, who: i64, at: i64| {
            studio_denial(
                &conn,
                &json!({"hook_event_name": "PreToolUse", "tool_name": tool}),
                Some(who),
                at,
            )
            .unwrap()
        };
        assert_eq!(deny("mcp__roblox-studio__run_code", a.id, 400), None);
        let b = agent_with(&conn, &g, "s-2");
        let r = deny("mcp__roblox-studio__run_code", b.id, 400).unwrap();
        assert!(r.contains("agent:x"), "{r}");
        assert_eq!(deny("mcp__rovibe__studio_switch", b.id, 400), None);
        assert_eq!(deny("Bash", b.id, 400), None);
        // Past its idle deadline: released for everyone, even if not reaped yet.
        let r = deny("mcp__roblox-studio__run_code", a.id, 700).unwrap();
        assert!(r.contains("lock_acquire studio"), "{r}");
    }

    #[test]
    fn studio_calls_name_the_open_place_of_the_agents_game() {
        let (conn, _, g, _d) = setup();
        let a = agent(&conn, &g);
        let h = crate::locks::Holder {
            label: "agent:x".into(),
            agent_id: Some(a.id),
            owner: crate::procs::ProcId {
                pid: 1,
                starttime: 1,
            },
        };
        let rq = crate::locks::Request {
            resource: crate::locks::Resource::Studio,
            holder: &h,
            game_id: None,
            ttl_s: 3600,
            max_hold_s: 3600,
            idle_s: 0,
            holders: 1,
        };
        crate::locks::try_acquire(&conn, &rq, 100, &|_| true).unwrap();
        let deny = |input: Value| studio_denial(&conn, &input, Some(a.id), 200).unwrap();
        let call = |id: &str| {
            json!({"hook_event_name": "PreToolUse", "tool_name": "mcp__roblox-studio__run_code",
                   "tool_input": {"studio_id": id, "code": "print(1)"}})
        };
        // Nothing recorded as open: no opinion.
        assert_eq!(deny(call("old")), None);
        conn.execute(
            "INSERT INTO studio_session (game_id, kind, studio_id, opened_at) VALUES (?1, 'world', 'new-id', 150)",
            [g.id],
        )
        .unwrap();
        assert_eq!(deny(call("new-id")), None);
        let r = deny(call("old")).unwrap();
        assert!(r.contains("new-id") && r.contains("out of date"), "{r}");
        // No studio_id given: fine.
        assert_eq!(
            deny(
                json!({"hook_event_name": "PreToolUse", "tool_name": "mcp__roblox-studio__list_roblox_studios"})
            ),
            None
        );
        // Studio now shows another game's place.
        conn.execute(
            "INSERT INTO game (slug, name, environment, folder_name, created_at, updated_at) VALUES ('other', 'Other Game', 'main', 'Other', 0, 0)",
            [],
        )
        .unwrap();
        let other = conn.last_insert_rowid();
        conn.execute("UPDATE studio_session SET closed_at = 160", [])
            .unwrap();
        conn.execute(
            "INSERT INTO studio_session (game_id, kind, studio_id, opened_at) VALUES (?1, 'world', 'x', 170)",
            [other],
        )
        .unwrap();
        let r = deny(call("x")).unwrap();
        assert!(
            r.contains("Other Game") && r.contains("studio_switch"),
            "{r}"
        );
    }

    #[test]
    fn two_studio_holders_each_use_their_own_studio() {
        let (conn, _, g, _d) = setup();
        let a = agent(&conn, &g);
        let b = agent_with(&conn, &g, "s-2");
        for (ag, pid) in [(&a, 1u32), (&b, 2)] {
            let h = crate::locks::Holder {
                label: format!("agent:{}", ag.name),
                agent_id: Some(ag.id),
                owner: crate::procs::ProcId { pid, starttime: 1 },
            };
            let rq = crate::locks::Request {
                resource: crate::locks::Resource::Studio,
                holder: &h,
                game_id: None,
                ttl_s: 3600,
                max_hold_s: 3600,
                idle_s: 0,
                holders: 2,
            };
            let (r, _) = crate::locks::try_acquire(&conn, &rq, 100, &|_| true).unwrap();
            assert!(matches!(r, crate::locks::Acquire::Acquired { .. }), "{r:?}");
            conn.execute(
                "INSERT INTO studio_session (game_id, kind, studio_id, opened_at, owner_pid, owner_starttime)
                 VALUES (?1, 'world', ?2, 150, ?3, 1)",
                rusqlite::params![g.id, format!("studio-{pid}"), pid],
            )
            .unwrap();
        }
        let call = |who: i64, id: &str| {
            studio_denial(
                &conn,
                &json!({"hook_event_name": "PreToolUse", "tool_name": "mcp__roblox-studio__run_code",
                        "tool_input": {"studio_id": id, "code": "print(1)"}}),
                Some(who),
                200,
            )
            .unwrap()
        };
        assert_eq!(call(a.id, "studio-1"), None);
        assert_eq!(call(b.id, "studio-2"), None);
        let r = call(a.id, "studio-2").unwrap();
        assert!(
            r.contains(&format!("agent:{}", b.name)) && r.contains("your own"),
            "{r}"
        );
        // An id no holder has: out of date for the caller, with its own id.
        let r = call(b.id, "gone").unwrap();
        assert!(r.contains("studio-2") && r.contains("out of date"), "{r}");
        // A third agent without a lock is still refused.
        let c3 = agent_with(&conn, &g, "s-3");
        assert!(call(c3.id, "studio-1").unwrap().contains("in use by"));
    }

    #[test]
    fn nothing_changes_the_place_on_roblox_in_a_cloud_session() {
        let (conn, _, g, _d) = setup();
        conn.execute("UPDATE game SET place_id = 777 WHERE id = ?1", [g.id])
            .unwrap();
        let a = agent(&conn, &g);
        let h = crate::locks::Holder {
            label: "agent:x".into(),
            agent_id: Some(a.id),
            owner: crate::procs::ProcId {
                pid: 1,
                starttime: 1,
            },
        };
        let rq = crate::locks::Request {
            resource: crate::locks::Resource::Studio,
            holder: &h,
            game_id: None,
            ttl_s: 3600,
            max_hold_s: 3600,
            idle_s: 0,
            holders: 1,
        };
        crate::locks::try_acquire(&conn, &rq, 100, &|_| true).unwrap();
        conn.execute(
            "INSERT INTO studio_session (game_id, kind, studio_id, opened_at, changed) VALUES (?1, 'cloud', 'c', 150, 0)",
            [g.id],
        )
        .unwrap();
        let input = |tool: &str, args: Value| {
            json!({"hook_event_name": "PreToolUse", "tool_name": format!("mcp__roblox-studio__{tool}"),
                   "tool_input": args})
        };
        let deny = |tool: &str, args: Value| {
            studio_denial(&conn, &input(tool, args), Some(a.id), 200).unwrap()
        };
        // Refused: anything that changes or saves the place.
        for (tool, args) in [
            (
                "execute_luau",
                json!({"studio_id": "c", "datamodel_type": "Edit", "code": "x"}),
            ),
            ("execute_luau", json!({"studio_id": "c", "code": "x"})),
            ("insert_asset", json!({"studio_id": "c", "assetId": 1})),
            ("multi_edit", json!({"studio_id": "c"})),
            ("save_place", json!({"studio_id": "c"})),
            (
                "open_cloud_invoke",
                json!({"studio_id": "c", "method": "PATCH", "endpoint": "/assets/v1/assets/777"}),
            ),
        ] {
            let r = deny(tool, args.clone()).unwrap_or_else(|| panic!("{tool} {args} allowed"));
            assert!(r.contains("studio_switch") && r.contains("world"), "{r}");
        }
        // 3D models are made in Blender: Studio's model makers are refused everywhere.
        for tool in ["generate_procedural_model", "generate_mesh"] {
            let r = deny(tool, json!({"studio_id": "c", "prompt": "boat"})).unwrap();
            assert!(r.contains("Blender"), "{r}");
        }
        // Allowed: Open Cloud uploads, play tests, reading, captures.
        for (tool, args) in [
            (
                "open_cloud_invoke",
                json!({"studio_id": "c", "method": "POST", "endpoint": "/assets/v1/assets"}),
            ),
            (
                "open_cloud_invoke",
                json!({"studio_id": "c", "method": "GET", "endpoint": "/assets/v1/assets/777/versions"}),
            ),
            (
                "execute_luau",
                json!({"studio_id": "c", "datamodel_type": "Server", "code": "x"}),
            ),
            (
                "execute_luau",
                json!({"studio_id": "c", "datamodel_type": "Client", "code": "x"}),
            ),
            (
                "start_stop_play",
                json!({"studio_id": "c", "is_start": true}),
            ),
            ("upload_image", json!({"studio_id": "c", "imagePaths": []})),
            (
                "screen_capture",
                json!({"studio_id": "c", "capture_id": "a"}),
            ),
            ("search_game_tree", json!({"studio_id": "c"})),
        ] {
            assert_eq!(deny(tool, args.clone()), None, "{tool} {args}");
        }
        // The same calls in the world are the agent's business.
        conn.execute("UPDATE studio_session SET kind = 'world'", [])
            .unwrap();
        assert_eq!(
            deny(
                "execute_luau",
                json!({"studio_id": "c", "datamodel_type": "Edit", "code": "x"})
            ),
            None
        );
        // A changing call that ran anyway (PostToolUse) marks the cloud session as changed.
        conn.execute("UPDATE studio_session SET kind = 'cloud'", [])
            .unwrap();
        let changed = || -> i64 {
            conn.query_row("SELECT changed FROM studio_session", [], |r| r.get(0))
                .unwrap()
        };
        let post = |tool: &str, args: Value| {
            let mut i = input(tool, args);
            i["hook_event_name"] = json!("PostToolUse");
            apply_hook(&conn, &i, Some(a.id), 210).unwrap();
        };
        post(
            "screen_capture",
            json!({"studio_id": "c", "capture_id": "a"}),
        );
        assert_eq!(changed(), 0);
        post("save_place", json!({"studio_id": "c"}));
        assert_eq!(changed(), 1);
    }

    #[test]
    fn hooks_drive_the_state() {
        let (conn, _, g, _d) = setup();
        let a = agent(&conn, &g);
        let hook =
            |v: Value, by_id: bool| apply_hook(&conn, &v, by_id.then_some(a.id), 200).unwrap();
        // Start in a worktree: recorded.
        let e = hook(
            json!({"hook_event_name":"SessionStart","session_id":"s-1","cwd":"/w/boat/.claude/worktrees/x","source":"startup"}),
            true,
        );
        assert!(
            e.is_none()
                || e.unwrap().agent.worktree.as_deref() == Some("/w/boat/.claude/worktrees/x")
        );
        assert_eq!(
            get(&conn, a.id).unwrap().worktree.as_deref(),
            Some("/w/boat/.claude/worktrees/x")
        );
        // Permission prompt → waiting, notified once.
        let e = hook(
            json!({"hook_event_name":"PermissionRequest","session_id":"s-1","tool_name":"Bash"}),
            false,
        )
        .unwrap();
        assert_eq!(e.agent.state, "waiting");
        assert_eq!(e.agent.waiting_for.as_deref(), Some("permission: Bash"));
        assert!(e.notify.is_some());
        assert!(
            hook(
                json!({"hook_event_name":"Notification","session_id":"s-1","notification_type":"permission_prompt","message":"Claude needs your permission to use Bash"}),
                false,
            )
            .is_none(),
            "already waiting: no second notification, the precise reason stays"
        );
        assert_eq!(
            get(&conn, a.id).unwrap().waiting_for.as_deref(),
            Some("permission: Bash")
        );
        // Tool ran → working again; further tool calls change nothing.
        let e = hook(
            json!({"hook_event_name":"PostToolUse","session_id":"s-1"}),
            false,
        )
        .unwrap();
        assert_eq!(e.agent.state, "working");
        assert!(e.agent.waiting_for.is_none());
        assert!(
            hook(
                json!({"hook_event_name":"PostToolUse","session_id":"s-1"}),
                false
            )
            .is_none()
        );
        // Stop → done with the summary.
        let e = hook(
            json!({"hook_event_name":"Stop","session_id":"s-1","last_assistant_message":"## Done\n\nThe shop now sells boats."}),
            false,
        )
        .unwrap();
        assert_eq!(e.agent.state, "done");
        assert_eq!(e.agent.last_message.as_deref(), Some("Done"));
        assert_eq!(e.notify.as_deref(), Some("finished: Done"));
        // Idle after done: not news.
        assert!(hook(json!({"hook_event_name":"Notification","session_id":"s-1","notification_type":"idle_prompt","message":"waiting"}), false).is_none());
        // New prompt → working; /clear keeps it alive under a new session id.
        hook(
            json!({"hook_event_name":"UserPromptSubmit","session_id":"s-1","prompt":"go on"}),
            true,
        );
        assert!(
            hook(
                json!({"hook_event_name":"SessionEnd","session_id":"s-1","reason":"clear"}),
                true
            )
            .is_none()
        );
        let e = hook(
            json!({"hook_event_name":"SessionStart","session_id":"s-2","cwd":"/w/boat/.claude/worktrees/x","source":"clear"}),
            true,
        );
        assert!(e.is_none() || e.unwrap().agent.session_id.as_deref() == Some("s-2"));
        assert_eq!(get(&conn, a.id).unwrap().session_id.as_deref(), Some("s-2"));
        // API error → failed.
        let e = hook(json!({"hook_event_name":"StopFailure","session_id":"s-2","error":"rate_limit","last_assistant_message":"API Error: Rate limit reached"}), false).unwrap();
        assert_eq!(e.agent.state, "failed");
        assert_eq!(
            e.agent.last_message.as_deref(),
            Some("rate_limit: API Error: Rate limit reached")
        );
        // Exit → stopped, ended.
        let e = hook(
            json!({"hook_event_name":"SessionEnd","session_id":"s-2","reason":"other"}),
            false,
        )
        .unwrap();
        assert_eq!(e.agent.state, "stopped");
        assert!(e.agent.ended_at.is_some());
        // Unknown sessions are ignored.
        assert!(hook(json!({"hook_event_name":"Stop","session_id":"zzz"}), false).is_none());
        let j = crate::journal::recent(&conn, None, 0, 10).unwrap();
        assert!(j.iter().any(|e| e.action == "agent.done"));
        assert!(j.iter().any(|e| e.action == "agent.stopped"));
    }

    #[test]
    fn reconcile_with_claude() {
        let (conn, _, g, _d) = setup();
        let a = agent(&conn, &g);
        let b = agent_with(&conn, &g, "s-9");
        let list = parse_bg_list(&json!([
            {"id":"bg1","sessionId":"s-1","state":"blocked","waitingFor":"permission prompt","cwd":"/w/boat","pid":42},
            {"id":"other","sessionId":"x","state":"working"}
        ]));
        let changed = reconcile(&conn, Some(&list), &|_| true, 300).unwrap();
        assert_eq!(changed.len(), 2);
        let a2 = get(&conn, a.id).unwrap();
        assert_eq!(a2.state, "waiting");
        assert_eq!(a2.waiting_for.as_deref(), Some("permission prompt"));
        assert_eq!(a2.handle.as_deref(), Some("bg1"));
        // b is not in Claude's list any more: stopped.
        let b2 = get(&conn, b.id).unwrap();
        assert_eq!(b2.state, "stopped");
        assert!(b2.ended_at.is_some());
        // Nothing new → no writes.
        assert!(
            reconcile(&conn, Some(&list), &|_| true, 301)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn reconcile_with_older_claude() {
        // Claude Code 2.1.14x: no id, no state, only running sessions with busy / idle.
        let (conn, _, g, _d) = setup();
        let a = agent(&conn, &g);
        let b = agent_with(&conn, &g, "s-2");
        let c = agent_with(&conn, &g, "s-3");
        update(
            &conn,
            a.id,
            &Change {
                handle: Some("bg1".into()),
                ..Change::default()
            },
            150,
        )
        .unwrap();
        update(&conn, b.id, &Change::state("done"), 150).unwrap();
        let list = parse_bg_list(&json!([
            {"pid": 10, "cwd": "/w/boat", "kind": "background", "startedAt": 1, "sessionId": "s-1", "name": "boat-race-1", "status": "busy"},
            {"pid": 11, "cwd": "/w/boat", "kind": "background", "startedAt": 1, "sessionId": "s-2", "status": "idle"}
        ]));
        assert_eq!(list.len(), 2);
        assert!(list[0].id.is_none());
        reconcile(&conn, Some(&list), &|_| true, 300).unwrap();
        let a2 = get(&conn, a.id).unwrap();
        assert_eq!(a2.state, "working");
        assert_eq!(
            a2.handle.as_deref(),
            Some("bg1"),
            "kept: the old list has no id"
        );
        assert_eq!(
            get(&conn, b.id).unwrap().state,
            "done",
            "idle does not override the hooks"
        );
        assert_eq!(
            get(&conn, c.id).unwrap().state,
            "stopped",
            "not running any more"
        );
    }

    #[test]
    fn launch_command_line() {
        let (conn, cfg, g, d) = setup();
        let paths = Paths::under(d.path());
        let a = agent(&conn, &g);
        let o = StartOptions {
            task: "-fix the shop".into(),
            model: Some("sonnet".into()),
            effort: Some("high".into()),
            ..StartOptions::default()
        };
        let l = plan_launch(
            &cfg,
            &paths,
            &g,
            &a,
            &o,
            Path::new("/usr/bin/rovibe"),
            d.path(),
        )
        .unwrap();
        assert_eq!(l.args[0], "--bg");
        // The library's books are given as a plugin of this session's own.
        let plugin = paths
            .state_dir
            .join("agents")
            .join(a.id.to_string())
            .join("livres");
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--plugin-dir" && w[1] == plugin.to_string_lossy())
        );
        assert!(
            paths
                .data_dir
                .join("bibliotheque/building-maps/SKILL.md")
                .is_file()
        );
        assert!(
            plugin
                .join("skills/roblox-vfx-animation/SKILL.md")
                .is_file()
        );
        assert_eq!(l.args.last().unwrap(), "-fix the shop");
        assert_eq!(l.args[l.args.len() - 2], "--");
        assert!(
            !l.args.contains(&"--session-id".to_string()),
            "claude --bg picks its own session id"
        );
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--model" && w[1] == "sonnet")
        );
        assert_eq!(l.env["ROVIBE_AGENT_ID"], a.id.to_string());
        let c = l.command();
        assert!(c.get_envs().all(|(k, _)| k != "ROVIBE_AGENT_ID"));
        assert_eq!(l.env["ROVIBE_GAME"], "boat-race");
        let s: Value = serde_json::from_str(
            &std::fs::read_to_string(
                paths
                    .state_dir
                    .join(format!("agents/{}/settings.json", a.id)),
            )
            .unwrap(),
        )
        .unwrap();
        // With ROVIBE_HOME set (a test home), the hook carries it in front.
        let hook = s["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(
            hook.ends_with(&format!("/usr/bin/rovibe agent hook --agent {}", a.id)),
            "{hook}"
        );
        assert_eq!(s["env"]["ROVIBE_AGENT_ID"], a.id.to_string());
        assert_eq!(s["env"]["ROVIBE_GAME"], "boat-race");
        // One effort for the whole session; nothing wakes a session left alone.
        assert_eq!(s["effortLevel"], "high");
        assert_eq!(s["env"]["CLAUDE_CODE_GOAL_CHECKIN_MINUTES"], "0");
        assert_eq!(s["crossSessionInbound"], "hold");
        let allow = s["permissions"]["allow"].as_array().unwrap();
        assert!(allow.iter().any(|t| t == "mcp__rovibe__memory_search"));
        assert!(
            !allow
                .iter()
                .any(|t| t == "mcp__rovibe__studio_switch" || t == "mcp__rovibe__lock_acquire")
        );
        let guard = s["hooks"]["PreToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(
            guard.contains(&format!(
                "ROVIBE_AGENT_ID={} ROVIBE_AGENT_LABEL=agent:",
                a.id
            )),
            "{guard}"
        );
        assert!(guard.ends_with("/usr/bin/rovibe assets guard"));
        // Every MCP tool goes through the guard (it also watches the tools seen making assets), and what
        // they make is captured into the library.
        assert_eq!(s["hooks"]["PreToolUse"][0]["matcher"], "^mcp__");
        let capture = &s["hooks"]["PostToolUse"][1];
        assert_eq!(capture["matcher"], "^mcp__");
        assert!(
            capture["hooks"][0]["command"]
                .as_str()
                .unwrap()
                .ends_with(&format!("assets capture --agent {}", a.id))
        );
        assert!(capture["hooks"][0].get("async").is_none());
        // `--mcp-config` (when present) is followed by an option, never by the task.
        if let Some(i) = l.args.iter().position(|x| x == "--mcp-config") {
            assert!(l.args[i + 2].starts_with("--"));
        }
        let mut cfg2 = cfg.clone();
        cfg2.agents.backend = "tmux".into();
        let l = plan_launch(
            &cfg2,
            &paths,
            &g,
            &a,
            &StartOptions {
                task: "x".into(),
                ..Default::default()
            },
            Path::new("/r"),
            d.path(),
        )
        .unwrap();
        assert_eq!(l.program, "tmux");
        assert!(l.args.contains(&format!("rovibe-{}", a.name)));
        assert!(!l.args.contains(&"--bg".to_string()));
        assert!(
            l.args
                .windows(2)
                .any(|w| w[0] == "--session-id" && w[1] == "s-1")
        );

        // A group's game: the session uploads for the group, whatever `[agents] env` says.
        let mut cfg3 = cfg.clone();
        cfg3.agents.env.insert("ROBLOX_USER_ID".into(), "7".into());
        let owned = Game {
            owner: Some(crate::cloud::Owner::Group(42)),
            ..g.clone()
        };
        let l = plan_launch(
            &cfg3,
            &paths,
            &owned,
            &a,
            &StartOptions::default(),
            Path::new("/r"),
            d.path(),
        )
        .unwrap();
        assert_eq!(l.env["ROBLOX_GROUP_ID"], "42");
        assert_eq!(l.env["ROBLOX_USER_ID"], "");
        assert!(l.args.iter().any(|x| x.contains("to the group 42")));

        // An employee: their rights become permission rules.
        let env = cfg.environment(&g.environment).unwrap();
        crate::team::hire(
            env,
            &crate::team::Hire {
                name: "Léa".into(),
                cli: "claude".into(),
                rights: vec!["studio".into()],
                expectation: "Builds shops.".into(),
                ..Default::default()
            },
            "en",
            false,
        )
        .unwrap();
        let e = create(
            &conn,
            &NewAgent {
                name: "lea".into(),
                game_id: Some(g.id),
                backend: "claude-bg".into(),
                employee: Some("lea".into()),
                ..NewAgent::default()
            },
            100,
        )
        .unwrap();
        plan_launch(
            &cfg,
            &paths,
            &g,
            &e,
            &StartOptions::default(),
            Path::new("/r"),
            d.path(),
        )
        .unwrap();
        let s: Value = serde_json::from_str(
            &std::fs::read_to_string(
                paths
                    .state_dir
                    .join(format!("agents/{}/settings.json", e.id)),
            )
            .unwrap(),
        )
        .unwrap();
        let rules = |k: &str| -> Vec<String> {
            s["permissions"][k]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default()
        };
        assert!(rules("allow").contains(&"mcp__rovibe__studio_switch".to_string()));
        assert!(rules("deny").contains(&"mcp__rovibe__publish_saved".to_string()));
        assert!(rules("deny").contains(&"mcp__rovibe__cloud_icon_set".to_string()));
        // Refused without the right, and never without a question.
        assert!(rules("deny").contains(&"mcp__rovibe__cloud_api_change".to_string()));
        assert!(rules("ask").contains(&"mcp__rovibe__cloud_api_change".to_string()));
        assert!(!rules("allow").contains(&"mcp__rovibe__cloud_api_change".to_string()));
    }

    #[test]
    fn the_brief_names_the_language() {
        let (conn, _, g, _d) = setup();
        let with = |l: Option<&str>| {
            let g = Game {
                language: l.map(Into::into),
                ..g.clone()
            };
            brief(&g, "lea")
        };
        assert!(with(Some("roblox-ts")).contains("TypeScript (roblox-ts), never Luau"));
        assert!(with(Some("luau")).contains("code is Luau"));
        let none = with(None);
        assert!(none.contains("the one its code already uses"));
        assert!(none.contains(&format!("set-language {} roblox-ts", g.slug)));
        drop(conn);
    }

    #[test]
    fn other_agent_clis_get_rovibe_tools_and_the_brief() {
        let (conn, cfg, g, d) = setup();
        let paths = Paths::under(d.path());
        let a = agent(&conn, &g);
        let o = StartOptions {
            task: "fix the shop".into(),
            model: Some("gpt-x".into()),
            ..StartOptions::default()
        };
        let codex = crate::config::builtin_cli("codex").unwrap();
        let l = plan_cli_launch(
            &cfg,
            &paths,
            &g,
            &a,
            &o,
            &codex,
            Some("# Game memory\nThe shop uses coins."),
            Path::new("/usr/bin/rovibe"),
            d.path(),
        )
        .unwrap();
        assert_eq!(l.program, "tmux");
        let i = l.args.iter().position(|x| x == "codex").unwrap();
        let args = &l.args[i + 1..];
        assert!(
            args.windows(2)
                .any(|w| w[0] == "-c" && w[1] == r#"mcp_servers.rovibe.command="/usr/bin/rovibe""#)
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "-c" && w[1] == r#"mcp_servers.rovibe.args=["mcp"]"#)
        );
        let env = args
            .iter()
            .find(|x| x.starts_with("mcp_servers.rovibe.env="))
            .unwrap();
        assert!(
            env.contains(&format!(r#""ROVIBE_AGENT_ID"="{}""#, a.id)),
            "{env}"
        );
        assert!(
            args.windows(2)
                .any(|w| w[0] == "--model" && w[1] == "gpt-x")
        );
        let first = args.last().unwrap();
        assert!(first.starts_with("You are the RoVibe agent"), "{first}");
        assert!(
            first.contains("The shop uses coins.") && first.ends_with("Your task:\nfix the shop")
        );
        assert!(!first.contains("mcp__rovibe__"));

        let mut cfg2 = cfg.clone();
        cfg2.agents.brief = false;
        let oc = crate::config::builtin_cli("opencode").unwrap();
        let l = plan_cli_launch(
            &cfg2,
            &paths,
            &g,
            &a,
            &o,
            &oc,
            None,
            Path::new("/r"),
            d.path(),
        )
        .unwrap();
        let i = l.args.iter().position(|x| x == "opencode").unwrap();
        assert_eq!(
            &l.args[i + 1..],
            ["--model", "gpt-x", "--prompt", "fix the shop"]
        );
        let conf = l
            .args
            .iter()
            .find_map(|x| x.strip_prefix("OPENCODE_CONFIG_CONTENT="))
            .unwrap();
        let v: Value = serde_json::from_str(conf).unwrap();
        assert_eq!(
            v["mcp"]["servers"]["rovibe"]["command"],
            json!(["/r", "mcp"])
        );
        assert_eq!(v["mcp"]["servers"]["rovibe"]["type"], "local");
        assert_eq!(
            v["mcp"]["servers"]["rovibe"]["environment"]["ROVIBE_GAME"],
            "boat-race"
        );
        assert!(uses_tmux("codex") && uses_tmux("tmux") && !uses_tmux("claude-bg"));
    }

    #[test]
    fn mcp_only_when_missing() {
        let cfg = Config::default();
        let env = BTreeMap::new();
        let r = Path::new("/r");
        assert!(session_mcp(&cfg, r, &env, &[]).unwrap()["mcpServers"]["rovibe"].is_object());
        assert!(session_mcp(&cfg, r, &env, &["rovibe".into()]).is_none());
        let mut c = cfg.clone();
        c.agents.mcp = "never".into();
        assert!(session_mcp(&c, r, &env, &[]).is_none());
    }

    #[test]
    fn subagents_parse() {
        let v = subagents_json();
        assert_eq!(v.as_object().unwrap().len(), 4);
        let c = &v["rovibe-checker"];
        assert_eq!(c["tools"], json!(["Read", "Grep", "Glob", "Bash"]));
        assert!(
            c["description"]
                .as_str()
                .unwrap()
                .starts_with("Reviews code")
        );
        assert!(c["prompt"].as_str().unwrap().starts_with("You check work"));
        assert!(
            v["rovibe-playtester"].get("tools").is_none(),
            "inherits every tool, MCP included"
        );
        // 3D in Blender is creation: the strong model; the others a well-scoped Sonnet.
        assert_eq!(
            (
                &v["rovibe-3d-artist"]["model"],
                &v["rovibe-3d-artist"]["effort"]
            ),
            (&json!("opus"), &json!("high"))
        );
        assert_eq!(v["rovibe-audio"]["model"], "sonnet");
        // The user's own choice wins, with or without an effort.
        let mine = BTreeMap::from([
            ("rovibe-checker".to_string(), "haiku".to_string()),
            ("rovibe-audio".to_string(), "opus:xhigh".to_string()),
        ]);
        let v = subagents_json_with(&mine);
        assert_eq!(v["rovibe-checker"]["model"], "haiku");
        assert!(v["rovibe-checker"].get("effort").is_none());
        assert_eq!(
            (&v["rovibe-audio"]["model"], &v["rovibe-audio"]["effort"]),
            (&json!("opus"), &json!("xhigh"))
        );
    }

    #[test]
    fn an_employee_works_with_their_model_or_rovibes_pick() {
        let (conn, cfg, g, d) = setup();
        let paths = Paths::under(d.path());
        let env = cfg.environments[0].clone();
        let hire = |name: &str, specialty: Option<&str>, model: Option<&str>| {
            crate::team::hire(
                &env,
                &crate::team::Hire {
                    name: name.into(),
                    cli: "claude".into(),
                    specialty: specialty.map(String::from),
                    model: model.map(String::from),
                    expectation: "Bien faire.".into(),
                    ..Default::default()
                },
                "fr",
                false,
            )
            .unwrap()
        };
        let lea = hire("Léa", Some("Stats et avis des joueurs"), None);
        assert_eq!(
            (
                lea.work.model.as_deref(),
                lea.work.effort.as_deref(),
                lea.work.auto
            ),
            (Some("sonnet"), Some("medium"), true)
        );
        let max = hire("Max", Some("Modélisation 3D dans Blender"), None);
        assert_eq!(
            (max.work.model.as_deref(), max.work.effort.as_deref()),
            (Some("opus"), Some("high"))
        );
        let zoe = hire("Zoé", None, Some("sonnet"));
        assert_eq!(
            (
                zoe.work.model.as_deref(),
                zoe.work.effort.as_deref(),
                zoe.work.auto
            ),
            (Some("sonnet"), None, false)
        );
        // Changed later: from the next session when none is running.
        let r = switch_work(
            &conn,
            &cfg,
            &paths,
            &env,
            "lea",
            Some("opus".into()),
            Some("xhigh".into()),
            true,
            Path::new("/usr/bin/rovibe"),
        )
        .unwrap();
        assert!(r.session.is_none() && r.ended.is_none());
        assert_eq!(
            (
                r.employee.work.model.as_deref(),
                r.employee.work.effort.as_deref()
            ),
            (Some("opus"), Some("xhigh"))
        );
        // Back to RoVibe's pick.
        let r = switch_work(
            &conn,
            &cfg,
            &paths,
            &env,
            "lea",
            Some("auto".into()),
            Some("auto".into()),
            false,
            Path::new("/usr/bin/rovibe"),
        )
        .unwrap();
        assert!(r.employee.work.auto);
        assert_eq!(r.employee.profile.model, None);
        let _ = g;
    }

    #[test]
    fn a_waiting_conversation_is_resolved() {
        let (conn, mut cfg, g, d) = setup();
        cfg.memory.coffee = false;
        let paths = Paths::under(d.path());
        let env = cfg.environments[0].clone();
        crate::team::hire(
            &env,
            &crate::team::Hire {
                name: "Léa".into(),
                expectation: "Bien faire.".into(),
                ..Default::default()
            },
            "fr",
            false,
        )
        .unwrap();
        let rovibe = Path::new("/usr/bin/rovibe");
        let resolve = || resolve_waiting(&conn, &cfg, &paths, &env, "lea", rovibe);
        // Nothing open, or a session that works: refused.
        assert!(format!("{:#}", resolve().unwrap_err()).contains("not waiting"));
        let a = create(
            &conn,
            &NewAgent {
                name: "lea".into(),
                game_id: Some(g.id),
                backend: "tmux".into(),
                session_id: Some("s-9".into()),
                employee: Some("lea".into()),
                ..NewAgent::default()
            },
            1,
        )
        .unwrap();
        assert!(format!("{:#}", resolve().unwrap_err()).contains("is working"));
        update(
            &conn,
            a.id,
            &Change {
                state: Some("waiting".into()),
                waiting_for: Some(Some("Je fais aussi le menu ?".into())),
                ..Change::default()
            },
            2,
        )
        .unwrap();
        let t = d.path().join("s-9.jsonl");
        std::fs::write(
            &t,
            [
                r#"{"type":"user","message":{"content":"Ajoute une boutique"},"timestamp":"t1"}"#,
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Fait. Je fais aussi le menu ?"}]},"timestamp":"t2"}"#,
            ]
            .join("\n"),
        )
        .unwrap();
        let note = transcript_note(&paths, a.id);
        std::fs::create_dir_all(note.parent().unwrap()).unwrap();
        std::fs::write(&note, t.to_string_lossy().as_bytes()).unwrap();
        let r = resolve().unwrap();
        assert_eq!((r.agent.state.as_str(), r.coffee), ("stopped", false));
        assert_eq!(r.agent.waiting_for, None);
        // Archived for the coffee break; out of the office's live sessions.
        let e = crate::team::current(&env, "lea").unwrap();
        assert_eq!(crate::coffee::pending(&env, &e).len(), 1);
        assert!(!get(&conn, a.id).unwrap().is_active());
        // Done: a second time is refused.
        assert!(resolve().is_err());
    }

    #[test]
    fn a_command_that_writes_a_lot_ends() {
        let sh = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            c
        };
        // More than any pipe holds, on both sides.
        let c =
            sh("head -c 300000 /dev/zero | tr '\\0' a; head -c 300000 /dev/zero | tr '\\0' b >&2");
        let (ok, out) = run_with_timeout(c, Duration::from_secs(20)).unwrap();
        assert!(ok);
        assert_eq!(out.len(), 600_000);
        assert!(out.starts_with('a') && out.ends_with('b'));
        // A child left behind with the pipe open does not hold the answer back.
        let t0 = Instant::now();
        let (ok, out) =
            run_with_timeout(sh("echo started; sleep 30 &"), Duration::from_secs(20)).unwrap();
        assert!(ok && out == "started\n" && t0.elapsed() < Duration::from_secs(15));
        // Too long: stopped and said.
        let e = run_with_timeout(sh("exec sleep 30"), Duration::from_secs(1)).unwrap_err();
        assert!(e.to_string().contains("no answer after 1 s"));
    }

    #[test]
    fn parse_outputs() {
        assert_eq!(
            parse_backgrounded("backgrounded · 7f3a2c · boat-race-1\n").as_deref(),
            Some("7f3a2c")
        );
        assert_eq!(parse_backgrounded("Workspace not trusted"), None);
        assert_eq!(
            summary("La sortie de la commande est :\n\n```\nhello-from-rovibe\n```").as_deref(),
            Some("La sortie de la commande est : hello-from-rovibe")
        );
        assert_eq!(strip_ansi("\u{1b}[1mbold\u{1b}[0m"), "bold");
        assert_eq!(
            summary("\n\n**Fixed** the bug.\nmore").as_deref(),
            Some("Fixed** the bug.")
        );
    }

    #[test]
    fn guard_merge_keeps_other_hooks() {
        let cfg = Config::default();
        let g = guard_hook(&cfg, Path::new("/bin/rovibe"));
        let user = json!({"model":"opus","hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"mine.sh"}]}],"Stop":[{"hooks":[{"type":"command","command":"x"}]}]}});
        let once = merge_guard(user.clone(), Some(g.clone()));
        let twice = merge_guard(once.clone(), Some(g.clone()));
        assert_eq!(once, twice);
        assert_eq!(once["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        assert_eq!(once["model"], "opus");
        assert_eq!(merge_guard(once, None), user);

        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("settings.json");
        std::fs::write(&f, serde_json::to_string(&user).unwrap()).unwrap();
        let (changed, backup) = install_guard(&f, Some(g.clone()), 1000).unwrap();
        assert!(changed);
        assert_eq!(
            serde_json::from_str::<Value>(&std::fs::read_to_string(backup.unwrap()).unwrap())
                .unwrap(),
            user
        );
        assert_eq!(install_guard(&f, Some(g), 1001).unwrap(), (false, None));
    }
}

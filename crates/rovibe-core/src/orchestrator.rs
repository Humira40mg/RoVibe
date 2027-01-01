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
    "live_summary",
    "feedback_list",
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
    /// The owner was told once that the Message Content intent is off.
    pub content_intent_told: bool,
    /// Channels where the owner talks to one agent (`/talk`): channel, [`crate::bot::Who::key`].
    pub talk: BTreeMap<String, String>,
    /// Messages of the owner whose answer has not come yet.
    pub follows: Vec<crate::bot::Follow>,
    /// Messages of the bot that speak for an agent (message, key), newest last: replying to one
    /// writes to that agent.
    pub said_by: Vec<(String, String)>,
    /// `/notify`: what replaces `[discord] events`, and the setting it replaced (once that one changes,
    /// it counts again).
    pub events: Option<(String, String)>,
}

/// How many messages of the bot are remembered as an agent's.
const SAID_BY: usize = 300;

impl State {
    /// Remembers that these messages of the bot speak for `key`.
    pub fn said(&mut self, messages: Vec<String>, key: &str) {
        self.said_by
            .extend(messages.into_iter().map(|m| (m, key.to_string())));
        let n = self.said_by.len().saturating_sub(SAID_BY);
        self.said_by.drain(..n);
    }

    /// The agent a message of the bot speaks for.
    pub fn speaker(&self, message: &str) -> Option<&str> {
        self.said_by
            .iter()
            .rev()
            .find(|(m, _)| m == message)
            .map(|(_, k)| k.as_str())
    }

    /// What to do when an agent finishes, waits or fails: `/notify`'s choice, else the setting.
    pub fn events_mode<'a>(&'a self, setting: &'a str) -> &'a str {
        match &self.events {
            Some((mode, was)) if was == setting => mode,
            _ => setting,
        }
    }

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
         files yourself: you run RoVibe's agents. Most are employees: the owner hired them, they have a \
         name, a specialty and a memory, and each works in one Claude Code session at a time. Your \
         `{SERVER}` tools: agents_overview (each game with its team, what each one is doing), agent_read \
         (someone's last full answer and their screen), agent_start (a mission for an employee on a game, or \
         a session without an employee), agent_send (the next task or an answer; delivered when they finish \
         their current turn, and it wakes an employee on a break) and agent_stop. The `rovibe` tools let you \
         read the games, their memory and their stats.\n\n\
         When the owner asks for work: pick the game (ask if it is unclear), then the employee of its team \
         whose specialty fits and who is free: agent_send when they already have the context, agent_start \
         with a mission for new work. Start a session without an employee only when the game has no team. \
         An agent does not see this conversation: write each task so it stands on its own \
         (goal, constraints, what done means). Several agents may work at once, on different games or on \
         separate parts of one game.\n\n\
         Messages starting with [RoVibe events] come from RoVibe, not from the owner: an agent finished, \
         is waiting for something, or failed. Read what it did (agent_read) when the one-line summary is \
         not enough, then tell the owner in a few lines what was done or what is needed. When the owner's \
         request is not finished and the next step is clear, give the agent its next task (agent_send) \
         instead of waiting for the owner; when it is unclear, or something risky or costly is next, ask \
         the owner. An agent waiting for a permission or a question cannot be answered from here: tell \
         the owner what it asks; whatever they want it to do instead, send it with agent_send (it replaces \
         the pending question). You cannot publish to players: when work is ready, tell the owner to \
         type /publish here (they confirm it with a button) or to publish from RoVibe. The owner can also \
         talk to an agent directly (/talk, /send, or a reply to its message): you do not see that, so read \
         the agent before you assume where it stands.\n\n\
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
        // The answer is for the bot: when the bot stops, the turn stops too.
        // SAFETY: die_with_parent only calls prctl.
        unsafe {
            use std::os::unix::process::CommandExt;
            c.pre_exec(die_with_parent);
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
    /// Its name for the owner: the employee's (the caller fills it in), else the session's.
    pub who: String,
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
                who: a.name.clone(),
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
            e.who,
            a.last_message.as_deref().unwrap_or("(no summary)")
        ),
        "waiting" | "blocked" => format!(
            "« {} » ({game}) is waiting: {}",
            e.who,
            a.waiting_for.as_deref().unwrap_or("needs you")
        ),
        _ => format!(
            "« {} » ({game}) failed: {}",
            e.who,
            a.last_message.as_deref().unwrap_or("unknown error")
        ),
    }
}

/// One line per event for the owner (no orchestrator).
pub fn notice(events: &[AgentEvent]) -> String {
    let short = |s: &Option<String>| s.as_deref().map_or(String::new(), |t| format!(" — {t}"));
    events
        .iter()
        .map(|e| {
            let a = &e.agent;
            let (icon, what, more) = match a.state.as_str() {
                "done" => ("✅", crate::tr!("finished"), short(&a.last_message)),
                "failed" => (
                    "❌",
                    crate::tr!("stopped on an error"),
                    short(&a.last_message),
                ),
                _ => ("✋", crate::tr!("waits for you"), short(&a.waiting_for)),
            };
            format!("{icon} **{}** · {what}{more}", e.who)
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

/// What became of a message given to someone ([`talk`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    /// They are on it.
    Now,
    /// They read it when their current turn ends.
    Queued,
    /// They had no session (or on another game): a new conversation started with it.
    Started,
}

/// Gives a message to someone, wherever they are: their session gets it (now, or at the end of its turn),
/// an employee without one starts a conversation with it (on `game`, else [`crate::bot::usual_game`]).
pub fn talk(
    ctx: &crate::Ctx,
    w: &crate::bot::Who,
    game: Option<&crate::games::Game>,
    text: &str,
    rovibe: &Path,
) -> anyhow::Result<(Agent, Said)> {
    anyhow::ensure!(!text.trim().is_empty(), "the message is empty");
    let here = w
        .reachable()
        .filter(|a| game.is_none_or(|g| a.game_id == Some(g.id)));
    if let Some(a) = here {
        // As it is now: it may have started or ended a turn since it was looked up.
        let a = agents::get(&ctx.db, a.id)?;
        let waits = must_wait(&a);
        send(&ctx.db, &ctx.config, &ctx.paths, &a, text, rovibe)?;
        let said = if waits { Said::Queued } else { Said::Now };
        return Ok((agents::get(&ctx.db, a.id)?, said));
    }
    let Some((_, e)) = w.employee() else {
        anyhow::bail!("« {} »'s session has ended", w.name());
    };
    let g = match game {
        Some(g) => g.clone(),
        None => crate::bot::usual_game(ctx, w)?,
    };
    let a = agents::start(
        &ctx.db,
        &ctx.config,
        &ctx.paths,
        &g,
        &agents::StartOptions {
            task: text.trim().to_string(),
            employee: Some(e.profile.slug.clone()),
            chat: true,
            permission_mode: ctx.config.discord.agent_permission_mode.clone(),
            ..Default::default()
        },
        rovibe,
    )?;
    Ok((a, Said::Started))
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
        if must_wait(&a) || crate::teamtalk::is_checking(paths, a.id) {
            continue;
        }
        let text = texts.join("\n\n");
        let result = agents::deliver(conn, cfg, paths, &a, &text, rovibe);
        for id in &ids {
            conn.execute("DELETE FROM agent_outbox WHERE id = ?1", [id])?;
        }
        notes.push(match result {
            Ok(_) => format!("📨 « {} » got the message waiting for them", a.name),
            Err(e) => format!(
                "⚠️ « {} » could not get the message waiting for them: {e:#}",
                a.name
            ),
        });
    }
    Ok(notes)
}

// ---------------------------------------------------------------------------------------------
// The bot process: the window runs it while it is open (`rovibe discord run --window <pid>`)

/// Takes the bot's lock: only one bot runs at a time. `None`: another one holds it. The lock goes
/// with the returned file (closed when the process ends, however it ends).
pub fn lock_bot(paths: &Paths) -> anyhow::Result<Option<std::fs::File>> {
    use std::os::unix::io::AsRawFd;
    let d = dir(paths);
    std::fs::create_dir_all(&d)?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(d.join("bot.lock"))?;
    // SAFETY: flock on a file descriptor we own.
    let r = unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    Ok((r == 0).then_some(f))
}

/// Whether a process still exists.
pub fn alive(pid: u32) -> bool {
    pid > 0 && Path::new(&format!("/proc/{pid}")).exists()
}

/// What the running bot reported, when a bot is running (its process is alive and is a bot).
pub fn running_bot(paths: &Paths) -> Option<BotStatus> {
    let s = read_status(paths)?;
    let cmd = std::fs::read(format!("/proc/{}/cmdline", s.pid)).ok()?;
    let cmd = String::from_utf8_lossy(&cmd);
    (cmd.contains("discord") && cmd.contains("run")).then_some(s)
}

/// Asks the kernel to end this child when its parent ends (call in `pre_exec`).
pub fn die_with_parent() -> std::io::Result<()> {
    // SAFETY: prctl with constant arguments, async-signal-safe.
    let r = unsafe {
        libc::prctl(
            libc::PR_SET_PDEATHSIG,
            libc::SIGTERM as libc::c_ulong,
            0,
            0,
            0,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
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
            employee: None,
            mission: None,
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
        assert!(notice(&ev).starts_with("✋ **g-2** · waits for you"));
    }

    #[test]
    fn remembers_who_a_message_speaks_for() {
        let mut s = State::default();
        for i in 0..SAID_BY + 5 {
            s.said(vec![format!("m{i}")], "main/lea");
        }
        assert_eq!(s.said_by.len(), SAID_BY);
        assert_eq!(s.speaker("m0"), None);
        assert_eq!(s.speaker(&format!("m{}", SAID_BY)), Some("main/lea"));
        // /notify counts until the setting itself changes.
        s.events = Some(("off".into(), "orchestrator".into()));
        assert_eq!(s.events_mode("orchestrator"), "off");
        assert_eq!(s.events_mode("notify"), "notify");
        // A state written by an older version still loads.
        let old: State = serde_json::from_str(r#"{"session_id":"x","auto_turns":2}"#).unwrap();
        assert_eq!(old.auto_turns, 2);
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
    fn one_bot_at_a_time() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        let first = lock_bot(&paths).unwrap();
        assert!(first.is_some());
        assert!(lock_bot(&paths).unwrap().is_none());
        drop(first);
        assert!(lock_bot(&paths).unwrap().is_some());
        assert!(alive(std::process::id()));
        assert!(!alive(0));
    }
}

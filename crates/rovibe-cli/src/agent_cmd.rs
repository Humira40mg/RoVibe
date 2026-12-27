//! `rovibe agent …` (plan §5) and `rovibe setup hooks`.

use std::io::Read;
use std::path::PathBuf;

use anyhow::Context;
use clap::Subcommand;
use rovibe_core::agents::{self, Agent, StartOptions};
use rovibe_core::util::now;
use rovibe_core::{Ctx, games, journal, ownership, teamtalk};
use serde_json::json;

use crate::{fmt_time, print_json};

#[derive(Subcommand)]
// Parsed once per run: the size of the `Start` variant does not matter.
#[allow(clippy::large_enum_variant)]
pub enum AgentCmd {
    /// Start an agent on a game: a Claude Code background session in the game's code folder.
    Start {
        #[arg(long)]
        game: String,
        /// What the agent should do (its first prompt). Without it the agent starts, says it is ready
        /// and waits (`[agents] start_prompt`).
        #[arg(long, default_value = "")]
        task: String,
        /// Short name (default: <game>-<n>).
        #[arg(long)]
        name: Option<String>,
        /// Claude model (alias such as `sonnet`, or a full name).
        #[arg(long)]
        model: Option<String>,
        /// Claude Code effort for the whole session (low, medium, high, xhigh).
        #[arg(long)]
        effort: Option<String>,
        /// Claude Code permission mode (manual, acceptEdits, auto, plan…).
        #[arg(long)]
        permission_mode: Option<String>,
        /// Run a Claude Code agent definition as the main agent.
        #[arg(long)]
        agent: Option<String>,
        /// claude-bg (default) or tmux, for Claude Code.
        #[arg(long)]
        backend: Option<String>,
        /// Agent CLI: claude (default from the config), codex, opencode, or a profile of [agents.clis].
        #[arg(long)]
        cli: Option<String>,
        /// Start in this folder instead of the game's code folder.
        #[arg(long)]
        cwd: Option<PathBuf>,
        /// Work as this employee of the team (`rovibe team list`): their CLI, model, name, playbook
        /// and memory, unless other options say otherwise.
        #[arg(long)]
        employee: Option<String>,
        /// Go on with this mission of the employee (`rovibe team missions <employee>`): a fresh session
        /// that reads its handover note. Without it, a task given to an employee becomes a new mission.
        #[arg(long, requires = "employee")]
        mission: Option<String>,
        /// A conversation with the employee, not a mission: the task is just the first message.
        #[arg(long, requires = "employee", conflicts_with = "mission")]
        chat: bool,
        /// Checks the new mission must pass before it is done (types, lint, format, build, playtest,
        /// views; repeat or separate with commas). Default: the config's `[checks] default`.
        #[arg(long = "check", value_delimiter = ',')]
        checks: Vec<String>,
        /// Open the session in this terminal right away.
        #[arg(long)]
        attach: bool,
    },
    /// Agents and their state (synced with `claude agents` first).
    List {
        /// Include archived agents.
        #[arg(long)]
        all: bool,
        /// Only archived agents.
        #[arg(long, conflicts_with = "all")]
        archived: bool,
        #[arg(long)]
        game: Option<String>,
        /// Do not ask Claude Code, show what the hooks recorded.
        #[arg(long)]
        no_sync: bool,
    },
    /// One agent in full.
    Show { agent: String },
    /// Open an agent's session in this terminal (detach with ← or Ctrl+Z; it keeps running).
    Attach { agent: String },
    /// Stop an agent's session. Its conversation is kept: `attach` resumes it.
    Stop { agent: String },
    /// Archive an agent: out of the window's list, under its game's "Archived" fold. Writing to it
    /// brings it back. A running agent is stopped first (its conversation is kept).
    Archive { agent: String },
    /// Bring an archived agent back to the list.
    Unarchive { agent: String },
    /// Delete an agent for good: stop it, take it off Claude Code's background list (`claude rm`) and
    /// remove it from RoVibe. Claude Code keeps the transcript (`claude --resume`).
    Delete { agent: String },
    /// Delete every agent of the old list, from before the team (the window does it once, after the
    /// update that brought the team). Claude Code keeps their transcripts.
    RetireOld,
    /// Give an agent a message: at once when it is idle, done or waiting, otherwise when its current
    /// turn ends (`agent flush`, run by the window and the Discord bot).
    Send { agent: String, text: String },
    /// Deliver the messages waiting for agents that are free now.
    Flush,
    /// The conversation of an agent's session (what you wrote and what it answered).
    Chat { agent: String },
    /// Remove an agent from RoVibe only (Claude Code keeps its session and conversation).
    Forget {
        agent: String,
        /// Also when it is still running.
        #[arg(long)]
        force: bool,
    },
    /// Bring the recorded states in line with Claude Code and tmux.
    Sync,
    /// Set an agent's state by hand.
    Status {
        agent: String,
        /// working, waiting, blocked, done, failed or stopped.
        state: String,
        #[arg(long)]
        note: Option<String>,
    },
    /// Claude Code hook handler: reads the hook JSON on stdin and updates the agent (used by `start`).
    Hook {
        #[arg(long)]
        agent: Option<i64>,
    },
    /// RoVibe's sub-agent definitions (checker, playtester, 3D artist, audio) as `--agents` JSON.
    Subagents,
    /// Writes RoVibe's bundled skills plugin if needed and prints its folder and skills (for
    /// `claude --plugin-dir <folder>` in your own sessions).
    Skills,
}

#[derive(Subcommand)]
pub enum SetupCmd {
    /// Add the asset guard (PreToolUse) to your own Claude Code settings, for sessions RoVibe did not
    /// start. Agents started by RoVibe get it anyway. Merged, idempotent, old file backed up.
    Hooks {
        /// Take it out again.
        #[arg(long)]
        remove: bool,
        /// Show the resulting settings without writing them.
        #[arg(long)]
        dry_run: bool,
        /// Settings file (default: ~/.claude/settings.json, or $CLAUDE_CONFIG_DIR/settings.json).
        #[arg(long)]
        file: Option<PathBuf>,
    },
}

fn rovibe_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rovibe"))
}

fn line(a: &Agent) -> String {
    let what = match a.state.as_str() {
        "waiting" | "blocked" => a.waiting_for.clone().unwrap_or_default(),
        "done" | "failed" => a.last_message.clone().unwrap_or_default(),
        _ => a.task.clone().unwrap_or_default(),
    };
    let what: String = what.chars().take(70).collect();
    format!(
        "#{:<4} {:<20} {:<14} {:<8} {}",
        a.id,
        a.name,
        a.game.as_deref().unwrap_or("-"),
        a.state,
        what
    )
}

/// Reconciles with Claude Code (and tmux) when there is something to reconcile.
fn sync(ctx: &Ctx) -> anyhow::Result<Vec<Agent>> {
    let rows: Vec<Agent> = agents::list(&ctx.db, true, None)?
        .into_iter()
        .filter(|a| !a.is_archived() || a.is_active())
        .collect();
    if rows.is_empty() {
        return Ok(vec![]);
    }
    let sessions = if rows.iter().any(|a| a.backend == "claude-bg") {
        match agents::claude_sessions() {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("rovibe: cannot ask Claude Code ({e:#}); showing recorded states");
                None
            }
        }
    } else {
        None
    };
    agents::reconcile(&ctx.db, sessions.as_deref(), &agents::tmux_has, now())
}

pub fn agent_cmd(c: AgentCmd, json: bool) -> anyhow::Result<()> {
    // The hook runs for every tool call: keep it lean and never fail the agent's turn.
    if let AgentCmd::Hook { agent } = c {
        if let Err(e) = hook(agent) {
            eprintln!("rovibe agent hook: {e:#}");
        }
        return Ok(());
    }
    let ctx = Ctx::open()?;
    match c {
        AgentCmd::Start {
            game,
            task,
            name,
            model,
            effort,
            permission_mode,
            agent,
            backend,
            cli,
            cwd,
            employee,
            mission,
            chat,
            checks,
            attach,
        } => {
            let g = games::get(&ctx.db, &game)?;
            let a = agents::start(
                &ctx.db,
                &ctx.config,
                &ctx.paths,
                &g,
                &StartOptions {
                    task,
                    name,
                    model,
                    effort,
                    permission_mode,
                    agent,
                    backend,
                    cli,
                    cwd,
                    resume: None,
                    employee,
                    mission,
                    extra_dirs: vec![],
                    chat,
                    checks: rovibe_core::checks::parse_list(&checks)?,
                },
                &rovibe_exe(),
            )?;
            if attach {
                return exec_attach(&a);
            }
            if json {
                return print_json(&a);
            }
            println!(
                "agent #{} « {} » started on {} ({})",
                a.id,
                a.name,
                g.slug,
                a.worktree.as_deref().or(a.cwd.as_deref()).unwrap_or("")
            );
            println!("open it: rovibe agent attach {}", a.name);
            Ok(())
        }
        AgentCmd::List {
            all,
            archived,
            game,
            no_sync,
        } => {
            if !no_sync {
                sync(&ctx)?;
            }
            let gid = match game {
                Some(g) => Some(games::get(&ctx.db, &g)?.id),
                None => None,
            };
            let list = if archived {
                agents::archived(&ctx.db, gid)?
            } else {
                agents::list(&ctx.db, all, gid)?
            };
            if json {
                return print_json(&list);
            }
            if list.is_empty() && archived {
                println!("no archived agent");
            } else if list.is_empty() {
                println!("no agent (start one: rovibe agent start --game <game> --task \"…\")");
            }
            for a in &list {
                println!("{}", line(a));
            }
            Ok(())
        }
        AgentCmd::Show { agent } => {
            let a = agents::resolve(&ctx.db, &agent)?;
            if json {
                return print_json(&a);
            }
            println!("#{} {} ({})", a.id, a.name, a.state);
            for (k, v) in [
                ("game", a.game.clone()),
                ("task", a.task.clone()),
                ("folder", a.cwd.clone()),
                ("worktree", a.worktree.clone()),
                ("backend", Some(a.backend.clone())),
                ("handle", a.handle.clone()),
                ("session", a.session_id.clone()),
                ("model", a.model.clone()),
                ("waiting for", a.waiting_for.clone()),
                ("last message", a.last_message.clone()),
                ("started", a.started_at.map(fmt_time)),
                ("updated", a.updated_at.map(fmt_time)),
                ("ended", a.ended_at.map(fmt_time)),
                ("archived", a.archived_at.map(fmt_time)),
            ] {
                if let Some(v) = v {
                    println!("  {k:<13} {v}");
                }
            }
            Ok(())
        }
        AgentCmd::Attach { agent } => {
            let a = agents::resolve(&ctx.db, &agent)?;
            exec_attach(&a)
        }
        AgentCmd::Stop { agent } => {
            let a = agents::resolve(&ctx.db, &agent)?;
            let a = agents::stop(&ctx.db, &a)?;
            if json {
                return print_json(&a);
            }
            println!(
                "« {} » stopped (resume it with: rovibe agent attach {})",
                a.name, a.name
            );
            Ok(())
        }
        AgentCmd::Archive { agent } => {
            let mut a = agents::resolve(&ctx.db, &agent)?;
            if a.is_active() {
                a = agents::stop(&ctx.db, &a)?;
            }
            let a = agents::set_archived(&ctx.db, a.id, true, now())?;
            journal::log(
                &ctx.db,
                "user",
                a.game_id,
                "agent.archive",
                &json!({ "agent": a.id, "name": a.name }),
            )?;
            if json {
                return print_json(&a);
            }
            println!(
                "« {} » archived (write to it, or `rovibe agent unarchive {}`, to bring it back)",
                a.name, a.name
            );
            Ok(())
        }
        AgentCmd::Unarchive { agent } => {
            let a = agents::resolve(&ctx.db, &agent)?;
            let a = agents::set_archived(&ctx.db, a.id, false, now())?;
            journal::log(
                &ctx.db,
                "user",
                a.game_id,
                "agent.unarchive",
                &json!({ "agent": a.id, "name": a.name }),
            )?;
            if json {
                return print_json(&a);
            }
            println!("« {} » is back in the list", a.name);
            Ok(())
        }
        AgentCmd::Delete { agent } => {
            let a = agents::resolve(&ctx.db, &agent)?;
            let notes = agents::delete(&ctx.db, &ctx.paths, &a)?;
            if json {
                return print_json(&json!({ "deleted": a.id, "name": a.name, "notes": notes }));
            }
            println!("« {} » deleted", a.name);
            for n in notes {
                println!("  note: {n}");
            }
            Ok(())
        }
        AgentCmd::Send { agent, text } => {
            let a = agents::resolve(&ctx.db, &agent)?;
            let said = rovibe_core::orchestrator::send(
                &ctx.db,
                &ctx.config,
                &ctx.paths,
                &a,
                &text,
                &rovibe_exe(),
            )?;
            if json {
                return print_json(&json!({ "agent": a.id, "result": said }));
            }
            println!("{said}");
            Ok(())
        }
        AgentCmd::Flush => {
            let notes =
                rovibe_core::orchestrator::flush(&ctx.db, &ctx.config, &ctx.paths, &rovibe_exe())?;
            if json {
                return print_json(&json!({ "delivered": notes }));
            }
            for n in notes {
                println!("{n}");
            }
            Ok(())
        }
        AgentCmd::Chat { agent } => {
            let a = agents::resolve(&ctx.db, &agent)?;
            let msgs = agents::transcript_path(&ctx.paths, a.id)
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|t| agents::chat_messages(&t))
                .unwrap_or_default();
            let env = a
                .game
                .as_deref()
                .and_then(|g| games::get(&ctx.db, g).ok())
                .and_then(|g| ctx.config.environment(&g.environment));
            let msgs = match env {
                Some(env) => teamtalk::conversation(&ctx.db, env, &a, msgs),
                None => msgs,
            };
            if json {
                return print_json(&msgs);
            }
            for m in msgs {
                let who = match (m.role.as_str(), &m.colleague) {
                    ("to_colleague", Some(c)) => format!("to {c}"),
                    ("colleague", Some(c)) => format!("from {c}"),
                    (r, _) => r.to_string(),
                };
                println!("## {who}\n{}\n", m.text);
            }
            Ok(())
        }
        AgentCmd::RetireOld => {
            let (n, notes) = agents::retire_legacy(&ctx.db, &ctx.paths)?;
            if json {
                return print_json(&json!({ "deleted": n, "notes": notes }));
            }
            println!("{n} agent(s) of the old list deleted");
            for n in notes {
                println!("  note: {n}");
            }
            Ok(())
        }
        AgentCmd::Forget { agent, force } => {
            let a = agents::resolve(&ctx.db, &agent)?;
            anyhow::ensure!(
                force || !a.is_active(),
                "« {} » is {}: stop it first, or pass --force",
                a.name,
                a.state
            );
            agents::forget(&ctx.db, a.id)?;
            let _ =
                std::fs::remove_dir_all(ctx.paths.state_dir.join("agents").join(a.id.to_string()));
            journal::log(
                &ctx.db,
                "user",
                a.game_id,
                "agent.forget",
                &json!({ "agent": a.id, "name": a.name }),
            )?;
            if json {
                return print_json(&json!({ "forgotten": a.id }));
            }
            println!("« {} » forgotten", a.name);
            Ok(())
        }
        AgentCmd::Sync => {
            let changed = sync(&ctx)?;
            if json {
                return print_json(&changed);
            }
            if changed.is_empty() {
                println!("up to date");
            }
            for a in &changed {
                println!("{}", line(a));
            }
            Ok(())
        }
        AgentCmd::Status { agent, state, note } => {
            let a = agents::resolve(&ctx.db, &agent)?;
            let waiting = matches!(state.as_str(), "waiting" | "blocked");
            let c = agents::Change {
                state: Some(state.clone()),
                waiting_for: Some(if waiting { note.clone() } else { None }),
                last_message: (!waiting && note.is_some()).then(|| note.clone()),
                ended: matches!(state.as_str(), "stopped" | "failed"),
                ..Default::default()
            };
            let a = agents::update(&ctx.db, a.id, &c, now())?.unwrap_or(a);
            if json {
                return print_json(&a);
            }
            println!("{}", line(&a));
            Ok(())
        }
        AgentCmd::Subagents => print_json(&agents::subagents_json()),
        AgentCmd::Skills => {
            let dir = rovibe_core::skillpack::ensure(&ctx.paths)?;
            let skills = rovibe_core::skillpack::skills();
            if json {
                return print_json(&json!({
                    "plugin": rovibe_core::skillpack::PLUGIN_NAME,
                    "dir": dir,
                    "skills": skills,
                    "loaded_by_agents": ctx.config.agents.skills,
                }));
            }
            println!("{}", dir.display());
            for s in skills {
                println!("  {}:{s}", rovibe_core::skillpack::PLUGIN_NAME);
            }
            if !ctx.config.agents.skills {
                println!("(agents.skills = false: agents do not load them)");
            }
            Ok(())
        }
        AgentCmd::Hook { .. } => unreachable!(),
    }
}

fn print_denial(reason: &str) {
    println!(
        "{}",
        json!({ "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        } })
    );
}

fn hook(agent: Option<i64>) -> anyhow::Result<()> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let v: serde_json::Value = serde_json::from_str(&input).context("hook input is not JSON")?;
    let ctx = Ctx::open()?;
    let denial = if ctx.config.locks.studio_enforce {
        agents::studio_denial(&ctx.db, &v, agent, now())?
    } else {
        None
    };
    if denial.is_none() {
        // An upload in another name than the game's owner (ownership.rs).
        if let Some(reason) = ownership::upload_denial(&ctx.db, &v, agent, now())? {
            let who = agent.and_then(|id| agents::get(&ctx.db, id).ok());
            let _ = journal::log(
                &ctx.db,
                &who.as_ref().map_or("agent".into(), |a| a.label()),
                who.as_ref().and_then(|a| a.game_id),
                "assets.upload_denied",
                &json!({ "tool": v["tool_name"], "agent": agent }),
            );
            print_denial(&reason);
            return Ok(());
        }
        // Claude Code's own message to a colleague: it would stay unread (teamtalk.rs).
        if let Some(reason) = teamtalk::native_denial(&ctx.db, &ctx.config, &v, agent)? {
            print_denial(&reason);
            return Ok(());
        }
    }
    if let Some(reason) = &denial {
        let who = agent
            .and_then(|id| agents::get(&ctx.db, id).ok())
            .map(|a| (a.label(), a.game_id));
        let _ = rovibe_core::journal::log(
            &ctx.db,
            who.as_ref().map_or("agent", |w| w.0.as_str()),
            who.as_ref().and_then(|w| w.1),
            "lock.studio_denied",
            &json!({ "tool": v["tool_name"], "agent": agent }),
        );
        print_denial(reason);
        // A refused call is no use of Studio: it must not keep a released lock alive.
        return Ok(());
    }
    let event = v["hook_event_name"].as_str().unwrap_or_default();
    // The office shows who finished until the user looks at the answer (one to a colleague is not theirs).
    // Before the state changes: the window reads both together.
    if let ("Stop" | "UserPromptSubmit", Ok(Some(a))) =
        (event, agents::hook_agent(&ctx.db, &v, agent))
    {
        let prompt = v["prompt"].as_str().unwrap_or_default();
        if event == "Stop" {
            if !teamtalk::colleague_turn(&ctx.db, a.id) {
                agents::mark_seen(&ctx.paths, a.id, false);
            }
        } else if teamtalk::parse(prompt).is_empty() {
            agents::mark_seen(&ctx.paths, a.id, true);
        }
    }
    let effect = agents::apply_hook(&ctx.db, &v, agent, now())?;
    // Who started this turn, the user or a colleague (teamtalk.rs), before anything looks at it.
    if event == "UserPromptSubmit" {
        if let Ok(Some(a)) = agents::hook_agent(&ctx.db, &v, agent) {
            teamtalk::on_prompt(&ctx.db, a.id, v["prompt"].as_str().unwrap_or_default())?;
        }
    }
    // A book of the library was opened: counted on its card.
    if v["hook_event_name"] == "PostToolUse" && v["tool_name"] == "Skill" {
        if let Some(skill) = v["tool_input"]["skill"].as_str() {
            let who = agent
                .and_then(|id| agents::get(&ctx.db, id).ok())
                .map(|a| a.employee.clone().unwrap_or(a.name))
                .unwrap_or_default();
            let places = rovibe_core::library::Places::new(&ctx.paths);
            let _ = rovibe_core::library::record_read(&places, skill, &who);
        }
    }
    // The memory's part (memhooks.rs): notes for the message, archives, coffee breaks.
    let who = match &effect {
        Some(e) => Some(e.agent.clone()),
        None => agents::hook_agent(&ctx.db, &v, agent).ok().flatten(),
    };
    if let Some(a) = &who {
        if let Some(out) =
            rovibe_core::memhooks::on_hook(&ctx.db, &ctx.config, a, &v, &rovibe_exe())
        {
            println!("{out}");
        }
    }
    // Sub-agents at work: the office's interns.
    if let Some(a) = &who {
        if let Err(e) = rovibe_core::interns::on_hook(&ctx.paths, a.id, &v) {
            eprintln!("rovibe: interns: {e:#}");
        }
    }
    // The asset reserve's inventory: new files in the game's folders, descriptions, vectors.
    if matches!(v["hook_event_name"].as_str(), Some("Stop" | "SessionEnd")) {
        if let Some(g) = who.as_ref().and_then(|a| a.game.as_deref()) {
            rovibe_core::inventory::spawn_if_due(&ctx.config, &rovibe_exe(), Some(g));
        }
    }
    // The chat window reads the session's transcript.
    if let (Some(a), Some(t)) = (&who, v["transcript_path"].as_str()) {
        agents::save_transcript_path(&ctx.paths, a.id, t);
    }
    // The orchestrator reads the whole answer, not only its first line.
    if let (Some(e), Some(text)) = (&effect, v["last_assistant_message"].as_str()) {
        if v["hook_event_name"] == "Stop" {
            agents::save_last_answer(&ctx.paths, e.agent.id, text);
        }
    }
    // The end of a turn answers the colleagues who asked something, and what waited for it goes out.
    if let (Some(a), "Stop" | "StopFailure" | "SessionEnd") = (&who, event) {
        if a.employee.is_some() {
            if event == "Stop" {
                let last = v["last_assistant_message"].as_str().unwrap_or_default();
                if let Err(e) = teamtalk::on_stop(&ctx.db, a, last) {
                    eprintln!("rovibe: colleagues' answers: {e:#}");
                }
            }
            if !teamtalk::due(&ctx.db)?.is_empty() || teamtalk::any_open(&ctx.db) {
                teamtalk::spawn(&rovibe_exe())?;
            }
        }
    }
    if v["hook_event_name"] == "SessionStart" {
        session_briefing(&ctx, &v, agent, effect.as_ref().map(|e| &e.agent));
    }
    if let Some(e) = effect {
        // A turn between colleagues ends without a word to the user; a permission it asks for does not.
        let theirs = event == "Stop" && teamtalk::colleague_turn(&ctx.db, e.agent.id);
        if let (Some(msg), true) = (&e.notify, ctx.config.agents.notify && !theirs) {
            let title = match &e.agent.game {
                Some(g) => format!("{} · {}", e.agent.name, g),
                None => e.agent.name.clone(),
            };
            agents::desktop_notify(&title, msg);
        }
    }
    Ok(())
}

/// Prints the game memory briefing and the list of the game's context documents as SessionStart
/// context (Claude adds a hook's `additionalContext` to the conversation). A resumed session already
/// has it.
fn session_briefing(ctx: &Ctx, input: &serde_json::Value, id: Option<i64>, agent: Option<&Agent>) {
    if input["source"] == "resume" {
        return;
    }
    let game = match agent {
        Some(a) => a.game.clone(),
        None => id
            .and_then(|id| agents::get(&ctx.db, id).ok())
            .and_then(|a| a.game),
    };
    let Some(game) = game else { return };
    let mut parts: Vec<String> = vec![];
    // The mission and its handover note first: after a compaction (`source: compact`) it is what the
    // shortened conversation needs most.
    let row = agent
        .cloned()
        .or_else(|| id.and_then(|id| agents::get(&ctx.db, id).ok()));
    if let (Some(a), Ok(g)) = (&row, games::get(&ctx.db, &game)) {
        if let Some(m) = agents::mission_briefing(&ctx.config, &g, a) {
            parts.push(m.trim_end().to_string());
        }
    }
    // A broken vault must never stop the session from starting.
    // The team part first: who the employee is, their playbook, the user's preferences (Claude Code
    // loads their MEMORY.md itself, as its auto memory).
    if ctx.config.memory.briefing {
        let employee = match agent {
            Some(a) => a.employee.clone(),
            None => id
                .and_then(|id| agents::get(&ctx.db, id).ok())
                .and_then(|a| a.employee),
        };
        if let Some(b) = games::get(&ctx.db, &game)
            .ok()
            .and_then(|g| ctx.config.environment(&g.environment).cloned())
            .and_then(|env| {
                rovibe_core::team::briefing(
                    &env,
                    employee.as_deref(),
                    false,
                    ctx.config.memory.briefing_chars,
                )
            })
        {
            parts.push(b.trim_end().to_string());
        }
    }
    // The colleagues they can write to.
    if let Some(c) = row.as_ref().and_then(|a| {
        let g = games::get(&ctx.db, &game).ok()?;
        teamtalk::briefing(
            &ctx.config,
            ctx.config.environment(&g.environment)?,
            a.employee.as_deref()?,
        )
    }) {
        parts.push(c.trim_end().to_string());
    }
    if ctx.config.memory.briefing {
        if let Ok(Some(b)) = rovibe_core::memory::briefing(
            &ctx.db,
            &ctx.config,
            &game,
            ctx.config.memory.briefing_chars,
        ) {
            parts.push(b.trim_end().to_string());
        }
    }
    if let Some(d) = games::get(&ctx.db, &game)
        .ok()
        .and_then(|g| rovibe_core::docs::briefing(&ctx.config, &g))
    {
        parts.push(d.trim_end().to_string());
    }
    // The game map: what the code and the world hold, and the problems they show.
    if let Some(m) = games::get(&ctx.db, &game).ok().and_then(|g| {
        rovibe_core::gamemap::briefing(
            &ctx.config,
            &ctx.paths,
            &g,
            rovibe_core::gamemap::BRIEFING_CHARS,
        )
    }) {
        parts.push(m.trim_end().to_string());
    }
    if parts.is_empty() {
        return;
    }
    println!(
        "{}",
        json!({ "hookSpecificOutput": { "hookEventName": "SessionStart", "additionalContext": parts.join("\n\n") } })
    );
}

fn exec_attach(a: &Agent) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    let argv = agents::attach_command(a);
    let mut c = std::process::Command::new(&argv[0]);
    c.args(&argv[1..]);
    // `claude attach` resumes a stopped session in its folder.
    if let Some(d) = a
        .worktree
        .as_deref()
        .or(a.cwd.as_deref())
        .filter(|d| std::path::Path::new(d).is_dir())
    {
        c.current_dir(d);
    }
    let err = c.exec();
    anyhow::bail!("cannot run {}: {err}", argv.join(" "))
}

pub fn setup_cmd(c: SetupCmd, json: bool) -> anyhow::Result<()> {
    match c {
        SetupCmd::Hooks {
            remove,
            dry_run,
            file,
        } => {
            let ctx = Ctx::open()?;
            let file = file.unwrap_or_else(agents::claude_settings_file);
            let guard = (!remove).then(|| agents::guard_hook(&ctx.config, &rovibe_exe()));
            if dry_run {
                let current = std::fs::read_to_string(&file)
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_else(|| json!({}));
                return print_json(&agents::merge_guard(current, guard));
            }
            let (changed, backup) = agents::install_guard(&file, guard, now())?;
            if changed {
                journal::log(
                    &ctx.db,
                    "user",
                    None,
                    if remove {
                        "setup.hooks_removed"
                    } else {
                        "setup.hooks"
                    },
                    &json!({ "file": file, "backup": backup }),
                )?;
            }
            if json {
                return print_json(&json!({ "file": file, "changed": changed, "backup": backup }));
            }
            match (changed, &backup) {
                (false, _) => println!("{}: already up to date", file.display()),
                (true, Some(b)) => println!(
                    "{} updated (previous copy: {})",
                    file.display(),
                    b.display()
                ),
                (true, None) => println!("{} written", file.display()),
            }
            Ok(())
        }
    }
}

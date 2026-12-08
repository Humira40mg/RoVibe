//! `rovibe discord …`: the Discord bot and its orchestrator (docs/DISCORD.md).

use std::collections::VecDeque;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::Subcommand;
use rovibe_core::discord::{self, Event, Incoming};
use rovibe_core::orchestrator::{self, AgentEvent, BotStatus, State, Turn};
use rovibe_core::util::now;
use rovibe_core::{Ctx, agents, secrets};
use serde_json::json;

const KEY: &str = "discord-bot";

#[derive(Subcommand)]
pub enum DiscordCmd {
    /// Save the bot token (read from stdin) and your Discord user id, and check the token.
    Setup {
        /// Your Discord user id: the only person the bot answers.
        #[arg(long)]
        owner: Option<String>,
        /// Read the bot token from stdin (it never goes on the command line).
        #[arg(long)]
        token_stdin: bool,
    },
    /// Turn the bot on: RoVibe's window runs it while it is open.
    Enable,
    /// Turn the bot off (a running bot stops at its next check).
    Disable,
    /// Settings and connection state.
    Status,
    /// Run the bot in this terminal (the window runs it this way while it is open).
    Run {
        /// Stop when this process (the window) ends.
        #[arg(long)]
        window: Option<u32>,
    },
    /// Send yourself a direct message from the bot (checks the token, your id and the shared server).
    Test {
        #[arg(default_value = "RoVibe test message: the bot can reach you.")]
        message: String,
    },
    /// Ask the orchestrator something here, without Discord (one turn, same conversation).
    Ask { text: String },
    /// Forget the orchestrator's conversation: the next message starts a new one.
    Reset,
}

fn rovibe_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rovibe"))
}

fn token(ctx: &Ctx) -> anyhow::Result<String> {
    Ok(secrets::get(&ctx.paths, KEY)?
        .context("no Discord bot token: run `rovibe discord setup --token-stdin` or use RoVibe › Discord bot…")?
        .0)
}

fn owner(ctx: &Ctx) -> anyhow::Result<String> {
    let o = ctx.config.discord.owner_id.trim().to_string();
    anyhow::ensure!(
        !o.is_empty(),
        "no owner set: the bot answers only you, so it needs your Discord user id \
         (`rovibe discord setup --owner <id>`)"
    );
    Ok(o)
}

pub fn discord_cmd(c: DiscordCmd, json_out: bool) -> anyhow::Result<()> {
    match c {
        DiscordCmd::Run { window } => run(window),
        DiscordCmd::Setup { owner, token_stdin } => {
            let mut ctx = Ctx::open()?;
            if let Some(o) = owner {
                ctx.config.discord.owner_id = o.trim().to_string();
                ctx.save_config()?;
                println!("owner set to {}", ctx.config.discord.owner_id);
            }
            if token_stdin {
                let mut t = String::new();
                std::io::stdin().read_to_string(&mut t)?;
                let t = t.trim().to_string();
                let (_, name) = discord::whoami(&t).context("checking the token with Discord")?;
                secrets::set(&ctx.paths, KEY, &t)?;
                println!("token saved for the bot « {name} »");
            }
            Ok(())
        }
        DiscordCmd::Enable => {
            let mut ctx = Ctx::open()?;
            token(&ctx)?;
            owner(&ctx)?;
            ctx.config.discord.enabled = true;
            ctx.save_config()?;
            if json_out {
                println!("{}", json!({ "enabled": true }));
            } else {
                println!(
                    "Discord bot on: it runs while RoVibe's window is open (reopen the window if it is open)"
                );
            }
            Ok(())
        }
        DiscordCmd::Disable => {
            let mut ctx = Ctx::open()?;
            ctx.config.discord.enabled = false;
            ctx.save_config()?;
            if json_out {
                println!("{}", json!({ "enabled": false }));
            } else {
                println!("Discord bot off (reopen the window if it is open)");
            }
            Ok(())
        }
        DiscordCmd::Status => {
            let ctx = Ctx::open()?;
            let tok = secrets::get(&ctx.paths, KEY)?;
            let st = orchestrator::read_status(&ctx.paths);
            let state = State::load(&ctx.paths);
            let v = json!({
                "enabled": ctx.config.discord.enabled,
                "owner_id": ctx.config.discord.owner_id,
                "token": tok.as_ref().map(|t| secrets::masked(&t.0)),
                "running": orchestrator::running_bot(&ctx.paths).is_some(),
                "bot": st,
                "conversation": state.session_id,
                "events": ctx.config.discord.events,
            });
            if json_out {
                println!("{}", serde_json::to_string_pretty(&v)?);
                return Ok(());
            }
            println!("enabled       {}", ctx.config.discord.enabled);
            println!(
                "owner         {}",
                if ctx.config.discord.owner_id.is_empty() {
                    "(not set)"
                } else {
                    &ctx.config.discord.owner_id
                }
            );
            println!(
                "token         {}",
                tok.map(|t| secrets::masked(&t.0))
                    .unwrap_or_else(|| "(not set)".into())
            );
            if let Some(s) = st {
                let running = orchestrator::running_bot(&ctx.paths).is_some();
                println!(
                    "bot           {}",
                    match (running, s.connected) {
                        (false, _) => "not running (it runs while RoVibe's window is open)".into(),
                        (true, true) => format!(
                            "running, connected{}",
                            s.bot_name.map(|n| format!(" as {n}")).unwrap_or_default()
                        ),
                        (true, false) => "running, not connected".to_string(),
                    }
                );
                if let Some(e) = s.error {
                    println!("last error    {e}");
                }
            }
            Ok(())
        }
        DiscordCmd::Test { message } => {
            let ctx = Ctx::open()?;
            let t = token(&ctx)?;
            let o = owner(&ctx)?;
            let ch = discord::dm_channel(&t, &o).context(
                "Discord would not open a direct message: invite the bot to a server you are in",
            )?;
            discord::send(&t, &ch, &message, None)?;
            if json_out {
                println!("{}", json!({ "sent": true }));
            } else {
                println!("sent");
            }
            Ok(())
        }
        DiscordCmd::Ask { text } => {
            let ctx = Ctx::open()?;
            let mut state = State::load(&ctx.paths);
            let r = turn_blocking(
                &ctx,
                &mut state,
                &format!("[Owner, from the terminal]\n{text}"),
            )?;
            state.save(&ctx.paths)?;
            println!("{}", r.text);
            Ok(())
        }
        DiscordCmd::Reset => {
            let ctx = Ctx::open()?;
            let mut state = State::load(&ctx.paths);
            state.session_id = None;
            state.save(&ctx.paths)?;
            println!("the orchestrator starts a new conversation with the next message");
            Ok(())
        }
    }
}

/// One turn, waiting for it; starts a new conversation when the old one cannot be resumed.
fn turn_blocking(
    ctx: &Ctx,
    state: &mut State,
    prompt: &str,
) -> anyhow::Result<orchestrator::TurnResult> {
    for retry in [false, true] {
        let session = if retry {
            None
        } else {
            state.session_id.clone()
        };
        let mut t = Turn::start(&ctx.config, &ctx.paths, session.as_deref(), prompt)?;
        let r = loop {
            if let Some(r) = t.poll() {
                break r;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        match r {
            Ok(r) if !r.is_error => {
                if r.session_id.is_some() {
                    state.session_id = r.session_id.clone();
                }
                return Ok(r);
            }
            Ok(_) | Err(_) if !retry && session.is_some() => continue,
            Ok(r) => anyhow::bail!("the orchestrator failed: {}", r.text),
            Err(e) => return Err(e),
        }
    }
    unreachable!()
}

const HELP: &str = "**RoVibe** — write what you want done; the orchestrator runs your agents.\n\
`!agents` the agents and what they do · `!stop` stop the current answer · `!new` start a new \
conversation · `!help` this message";

/// What the bot does with a message before the orchestrator sees it. `None`: for the orchestrator.
fn command(text: &str) -> Option<&'static str> {
    let t = text.trim().to_lowercase();
    let t = t.trim_start_matches(['!', '/']);
    if !text.trim_start().starts_with(['!', '/']) {
        return None;
    }
    Some(match t.split_whitespace().next().unwrap_or("") {
        "help" | "aide" => "help",
        "agents" | "status" => "agents",
        "stop" => "stop",
        "new" | "reset" | "nouveau" => "new",
        _ => return None,
    })
}

fn agents_text(ctx: &Ctx) -> String {
    let _ = agents::sync_all(&ctx.db);
    let list = agents::list(&ctx.db, false, None).unwrap_or_default();
    if list.is_empty() {
        return "No agent.".into();
    }
    list.iter()
        .take(25)
        .map(|a| {
            let icon = match a.state.as_str() {
                "working" => "🔄",
                "waiting" | "blocked" => "⏸️",
                "done" => "✅",
                "failed" => "❌",
                _ => "⏹️",
            };
            let what = match a.state.as_str() {
                "waiting" | "blocked" => a.waiting_for.clone(),
                "done" | "failed" => a.last_message.clone(),
                _ => a.task.clone(),
            }
            .unwrap_or_default();
            let what: String = what.chars().take(120).collect();
            format!(
                "{icon} **{}** ({}) {} — {what}",
                a.name,
                a.game.as_deref().unwrap_or("-"),
                a.state
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// A turn in flight: where its answer goes.
struct Running {
    turn: Turn,
    channel: String,
    reply_to: Option<String>,
    prompt: String,
    retried: bool,
    session: Option<String>,
    started: Instant,
    typing_at: Instant,
}

fn run(window: Option<u32>) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    let paths = ctx.paths.clone();
    // One bot at a time (two would answer every message twice).
    let Some(_lock) = orchestrator::lock_bot(&paths)? else {
        eprintln!("rovibe discord: a bot is already running");
        return Ok(());
    };
    let mut status = BotStatus {
        pid: std::process::id(),
        updated_at: now(),
        ..BotStatus::default()
    };
    // Settings that cannot work: say so in the status and stop without a restart loop.
    let setup = token(&ctx).and_then(|t| Ok((t, owner(&ctx)?)));
    let (token, owner) = match setup {
        Ok(x) => x,
        Err(e) => {
            status.error = Some(format!("{e:#}"));
            orchestrator::write_status(&paths, &status);
            eprintln!("rovibe discord: {e:#}");
            return Ok(());
        }
    };
    let (bot_id, bot_name) = match discord::whoami(&token) {
        Ok(x) => x,
        Err(e) if e.to_string().contains("HTTP 401") => {
            status.error = Some("Discord refused the bot token: paste it again".into());
            orchestrator::write_status(&paths, &status);
            eprintln!("rovibe discord: {e:#}");
            return Ok(());
        }
        // Offline: the gateway retries by itself.
        Err(e) => {
            eprintln!("rovibe discord: {e:#}");
            (String::new(), String::new())
        }
    };
    let _ = bot_id;
    status.bot_name = (!bot_name.is_empty()).then(|| bot_name.clone());
    orchestrator::write_status(&paths, &status);

    let mut state = State::load(&paths);
    if let Ok(ch) = discord::dm_channel(&token, &owner) {
        state.channel_id = Some(ch);
    }
    // Agents as they are now: only what changes from here on is news.
    let _ = agents::sync_all(&ctx.db);
    if let Ok(list) = agents::list(&ctx.db, true, None) {
        orchestrator::agent_events(&list, &mut state.seen);
    }
    state.save(&paths)?;

    let (tx, rx) = std::sync::mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    {
        let (token, owner, stop) = (token.clone(), owner.clone(), stop.clone());
        std::thread::spawn(move || discord::run_gateway(&token, &owner, tx, stop));
    }
    eprintln!("rovibe discord: running (owner {owner})");

    let mut owner_msgs: VecDeque<Incoming> = VecDeque::new();
    let mut events: Vec<AgentEvent> = vec![];
    let mut last_event = Instant::now();
    let mut running: Option<Running> = None;
    let mut greeted = false;
    let mut last_tick = Instant::now() - Duration::from_secs(60);
    let mut last_sync = Instant::now();

    loop {
        // The window closed: the bot goes with it.
        if window.is_some_and(|pid| !orchestrator::alive(pid)) {
            if let Some(mut r) = running.take() {
                r.turn.kill();
            }
            status.connected = false;
            status.busy = false;
            orchestrator::write_status(&paths, &status);
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            return Ok(());
        }
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Event::Ready { bot_name, .. }) => {
                status.connected = true;
                status.error = None;
                status.bot_name = Some(bot_name);
                status.updated_at = now();
                orchestrator::write_status(&paths, &status);
                if !greeted {
                    greeted = true;
                    if let Some(ch) = &state.channel_id {
                        let _ = discord::send(
                            &token,
                            ch,
                            "🟢 RoVibe is online. `!help` for commands.",
                            None,
                        );
                    }
                }
            }
            Ok(Event::Message(m)) => match command(&m.text) {
                Some("help") => {
                    let _ = discord::send(&token, &m.channel_id, HELP, Some(&m.message_id));
                }
                Some("agents") => {
                    let _ = discord::send(
                        &token,
                        &m.channel_id,
                        &agents_text(&ctx),
                        Some(&m.message_id),
                    );
                }
                Some("stop") => {
                    let text = match running.take() {
                        Some(mut r) => {
                            r.turn.kill();
                            "⏹️ Stopped."
                        }
                        None => "Nothing is running.",
                    };
                    owner_msgs.clear();
                    let _ = discord::send(&token, &m.channel_id, text, Some(&m.message_id));
                }
                Some("new") => {
                    state.session_id = None;
                    let _ = state.save(&paths);
                    let _ = discord::send(
                        &token,
                        &m.channel_id,
                        "🆕 New conversation.",
                        Some(&m.message_id),
                    );
                }
                _ => {
                    discord::react(&token, &m.channel_id, &m.message_id, "👀");
                    if m.direct {
                        state.channel_id = Some(m.channel_id.clone());
                    }
                    owner_msgs.push_back(m);
                }
            },
            Ok(Event::Resumed) => {
                status.connected = true;
                status.error = None;
                status.updated_at = now();
                orchestrator::write_status(&paths, &status);
            }
            Ok(Event::Disconnected(why)) => {
                status.connected = false;
                status.error = Some(why);
                status.updated_at = now();
                orchestrator::write_status(&paths, &status);
            }
            Ok(Event::Fatal(why)) => {
                status.connected = false;
                status.error = Some(why.clone());
                orchestrator::write_status(&paths, &status);
                eprintln!("rovibe discord: {why}");
                return Ok(());
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }

        // Every few seconds: what the agents did, and messages waiting for them.
        if last_tick.elapsed() >= Duration::from_secs(3) {
            last_tick = Instant::now();
            if last_sync.elapsed() >= Duration::from_secs(20) {
                last_sync = Instant::now();
                // Turned off meanwhile (window or `rovibe discord disable`): stop.
                let cfg = rovibe_core::Config::load_or_default(&paths.config_file());
                if cfg.is_ok_and(|c| !c.discord.enabled) && window.is_some() {
                    if let Some(mut r) = running.take() {
                        r.turn.kill();
                    }
                    status.connected = false;
                    orchestrator::write_status(&paths, &status);
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                    return Ok(());
                }
                let _ = agents::sync_all(&ctx.db);
            }
            if let Ok(list) = agents::list(&ctx.db, true, None) {
                let new = orchestrator::agent_events(&list, &mut state.seen);
                if !new.is_empty() {
                    last_event = Instant::now();
                    events.extend(new);
                    let _ = state.save(&paths);
                }
            }
            match orchestrator::flush(&ctx.db, &ctx.config, &paths, &rovibe_exe()) {
                Ok(notes) if !notes.is_empty() => {
                    if let Some(ch) = &state.channel_id {
                        let _ = discord::send(&token, ch, &notes.join("\n"), None);
                    }
                }
                _ => {}
            }
        }

        // The turn in flight.
        let polled = running.as_mut().and_then(|r| {
            if r.typing_at.elapsed() >= Duration::from_secs(8) {
                r.typing_at = Instant::now();
                discord::typing(&token, &r.channel);
            }
            r.turn.poll()
        });
        if let Some(result) = polled {
            {
                let r = running.take().expect("running turn");
                status.busy = false;
                orchestrator::write_status(&paths, &status);
                let failed_fast = r.started.elapsed() < Duration::from_secs(60);
                match result {
                    Ok(res) if !res.is_error => {
                        if res.session_id.is_some() {
                            state.session_id = res.session_id.clone();
                        }
                        let _ = state.save(&paths);
                        let text = if res.text.trim().is_empty() {
                            "(no answer)".into()
                        } else {
                            res.text
                        };
                        if let Err(e) =
                            discord::send(&token, &r.channel, &text, r.reply_to.as_deref())
                        {
                            eprintln!("rovibe discord: posting the answer: {e:#}");
                        }
                    }
                    // A conversation that cannot be resumed: once more in a new one.
                    other if !r.retried && r.session.is_some() && failed_fast => {
                        eprintln!(
                            "rovibe discord: resuming failed ({other:?}), starting a new conversation"
                        );
                        state.session_id = None;
                        match Turn::start(&ctx.config, &paths, None, &r.prompt) {
                            Ok(turn) => {
                                running = Some(Running {
                                    turn,
                                    retried: true,
                                    session: None,
                                    started: Instant::now(),
                                    ..r
                                });
                                status.busy = true;
                            }
                            Err(e) => {
                                let _ = discord::send(
                                    &token,
                                    &r.channel,
                                    &format!("⚠️ {e:#}"),
                                    r.reply_to.as_deref(),
                                );
                            }
                        }
                    }
                    Ok(res) => {
                        let _ = discord::send(
                            &token,
                            &r.channel,
                            &format!("⚠️ The orchestrator stopped: {}", res.text),
                            r.reply_to.as_deref(),
                        );
                    }
                    Err(e) => {
                        let _ = discord::send(
                            &token,
                            &r.channel,
                            &format!("⚠️ {e:#}"),
                            r.reply_to.as_deref(),
                        );
                    }
                }
            }
        }

        if running.is_some() {
            continue;
        }

        // Your messages first (with whatever the agents did meanwhile).
        if !owner_msgs.is_empty() {
            let msgs: Vec<Incoming> = owner_msgs.drain(..).collect();
            let last = msgs.last().cloned().expect("a message");
            let mut prompt = msgs
                .iter()
                .map(|m| format!("[Owner, via Discord]\n{}", m.text))
                .collect::<Vec<_>>()
                .join("\n\n");
            if !events.is_empty() {
                prompt.push_str("\n\n");
                prompt.push_str(&orchestrator::events_prompt(&events, &paths));
                events.clear();
            }
            state.auto_turns = 0;
            start_turn(
                &ctx,
                &token,
                &mut state,
                &mut running,
                &mut status,
                &last.channel_id,
                Some(last.message_id),
                prompt,
            );
            continue;
        }

        // Agent events, a few seconds after the last one (several finishing together make one turn).
        if !events.is_empty() && last_event.elapsed() >= Duration::from_secs(5) {
            let evs = std::mem::take(&mut events);
            let Some(ch) = state.channel_id.clone() else {
                continue;
            };
            match ctx.config.discord.events.as_str() {
                "off" => {}
                "notify" => {
                    let _ = discord::send(&token, &ch, &orchestrator::notice(&evs), None);
                }
                _ if state.auto_turns >= ctx.config.discord.max_auto_turns => {
                    let _ = discord::send(
                        &token,
                        &ch,
                        &format!(
                            "{}\n_(The orchestrator waits for you before handing out more work.)_",
                            orchestrator::notice(&evs)
                        ),
                        None,
                    );
                }
                _ => {
                    state.auto_turns += 1;
                    let prompt = orchestrator::events_prompt(&evs, &paths);
                    start_turn(
                        &ctx,
                        &token,
                        &mut state,
                        &mut running,
                        &mut status,
                        &ch,
                        None,
                        prompt,
                    );
                }
            }
            let _ = state.save(&paths);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn start_turn(
    ctx: &Ctx,
    token: &str,
    state: &mut State,
    running: &mut Option<Running>,
    status: &mut BotStatus,
    channel: &str,
    reply_to: Option<String>,
    prompt: String,
) {
    discord::typing(token, channel);
    match Turn::start(
        &ctx.config,
        &ctx.paths,
        state.session_id.as_deref(),
        &prompt,
    ) {
        Ok(turn) => {
            *running = Some(Running {
                turn,
                channel: channel.to_string(),
                reply_to,
                prompt,
                retried: false,
                session: state.session_id.clone(),
                started: Instant::now(),
                typing_at: Instant::now(),
            });
            status.busy = true;
            orchestrator::write_status(&ctx.paths, status);
        }
        Err(e) => {
            let _ = discord::send(
                token,
                channel,
                &format!("⚠️ Cannot run the orchestrator: {e:#}"),
                reply_to.as_deref(),
            );
        }
    }
    let _ = state.save(&ctx.paths);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_recognised_only_with_a_prefix() {
        assert_eq!(command("!help"), Some("help"));
        assert_eq!(command("/agents"), Some("agents"));
        assert_eq!(command("!STOP"), Some("stop"));
        assert_eq!(command("!new"), Some("new"));
        assert_eq!(command("stop the shop agent"), None);
        assert_eq!(command("!deploy"), None);
    }
}

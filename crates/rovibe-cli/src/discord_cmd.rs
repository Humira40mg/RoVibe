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
use rovibe_core::{Ctx, agents, asks, secrets};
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
                ctx.config.discord.enabled = true;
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

const HELP: &str = "**RoVibe** — just write what you want, in any message: the orchestrator answers \
and runs your agents (it starts them, gives them their next tasks, tells you when they finish).\n\
Slash commands: `/ask` ask the orchestrator · `/agents` what each agent is doing · `/games` your games · \
`/start` start an agent with a task · `/send` give an agent a message · `/read` an agent's last answer · \
`/stop-agent` stop an agent · `/stop` stop the current answer · `/new` new conversation · `/help` this message.";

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
    /// Asked with `/ask`: the answer replaces the "thinking…" message.
    interaction: Option<String>,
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
    let mut app_id = String::new();
    let mut last_tick = Instant::now() - Duration::from_secs(60);
    let mut last_sync = Instant::now();
    let mut posted = PostedAsks::default();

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
            Ok(Event::Ready {
                bot_name,
                app_id: app,
                ..
            }) => {
                if app_id != app {
                    app_id = app;
                    match discord::register(&token, &app_id) {
                        Ok(()) => eprintln!("rovibe discord: slash commands registered"),
                        Err(e) => {
                            eprintln!("rovibe discord: slash commands not registered: {e:#}")
                        }
                    }
                }
                status.connected = true;
                status.error = None;
                status.bot_name = Some(bot_name);
                status.updated_at = now();
                // No "online" message: the bot shows online in Discord, and RoVibe's window says so.
                orchestrator::write_status(&paths, &status);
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
            // Said once, not at every start.
            Ok(Event::ContentIntentMissing) if !state.content_intent_told => {
                state.content_intent_told = true;
                let _ = state.save(&paths);
                if let Some(ch) = &state.channel_id {
                    let _ = discord::send(
                        &token,
                        ch,
                        "ℹ️ To answer every message you write in a server, the bot needs the **Message \
                         Content Intent**: discord.com/developers › your application › Bot › Privileged \
                         Gateway Intents › Message Content Intent, then restart RoVibe. Until then: direct \
                         messages, messages that @mention the bot and slash commands work.",
                        None,
                    );
                }
            }
            Ok(Event::ContentIntentMissing) => {}
            Ok(Event::Interaction(i)) => {
                interaction(
                    &ctx,
                    &token,
                    &owner,
                    &i,
                    &mut owner_msgs,
                    &mut running,
                    &mut state,
                );
            }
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

        // A multiplayer test waits for the owner's yes.
        if status.connected {
            sync_asks(&ctx, &token, state.channel_id.as_deref(), &mut posted);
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
                        if let Err(e) = post(&token, &app_id, &r, &text) {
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
                                let _ = post(&token, &app_id, &r, &format!("⚠️ {e:#}"));
                            }
                        }
                    }
                    Ok(res) => {
                        let _ = post(
                            &token,
                            &app_id,
                            &r,
                            &format!("⚠️ The orchestrator stopped: {}", res.text),
                        );
                    }
                    Err(e) => {
                        let _ = post(&token, &app_id, &r, &format!("⚠️ {e:#}"));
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
            // Several questions answered together: the earlier "thinking…" point to the answer.
            for m in &msgs[..msgs.len() - 1] {
                if let Some(t) = &m.interaction {
                    let _ = discord::finish_interaction(
                        &token,
                        &app_id,
                        t,
                        "↪️ Answered together with your next message.",
                    );
                }
            }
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
                &app_id,
                &last.channel_id,
                Some(last.message_id).filter(|m| !m.is_empty()),
                last.interaction.clone(),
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
                        &app_id,
                        &ch,
                        None,
                        None,
                        prompt,
                    );
                }
            }
            let _ = state.save(&paths);
        }
    }
}

/// Posts an orchestrator answer where the question came from: in place of the `/ask` "thinking…",
/// else as a reply in its channel.
fn post(token: &str, app_id: &str, r: &Running, text: &str) -> anyhow::Result<()> {
    if let Some(t) = r.interaction.as_deref().filter(|_| !app_id.is_empty()) {
        // Interaction tokens last 15 minutes: past that, an ordinary message.
        if r.started.elapsed() < Duration::from_secs(14 * 60)
            && discord::finish_interaction(token, app_id, t, text).is_ok()
        {
            return Ok(());
        }
    }
    discord::send(token, &r.channel, text, r.reply_to.as_deref())
}

// ---------------------------------------------------------------------------------------------
// Multiplayer tests waiting for the owner's yes (core asks.rs): a message with two buttons.

/// A question posted on Discord, whose message follows what becomes of it.
struct PostedAsk {
    ask: asks::Ask,
    channel: String,
    message: String,
    shown: asks::State,
}

#[derive(Default)]
struct PostedAsks {
    list: Vec<PostedAsk>,
    /// Discord refused the last one: not before this.
    retry_at: Option<Instant>,
}

/// The question's message: who, which game, why, then where it stands.
fn ask_message(a: &asks::Ask, s: &asks::State, lang: &str) -> String {
    let mut t = format!("🎮 **{}**\n{}", asks::title(a, lang), a.game);
    if !a.why.is_empty() {
        t.push_str(&format!("\n> {}", a.why.replace('\n', " ")));
    }
    let end = match s {
        // Discord writes the time in the reader's own time zone.
        asks::State::Open => asks::details(lang, &format!("<t:{}:t>", a.until)),
        s => asks::state_text(s, lang),
    };
    let icon = match s {
        asks::State::Open => "",
        asks::State::Allowed(_) | asks::State::Started => "✅ ",
        asks::State::Failed(_) => "⚠️ ",
        asks::State::Refused(asks::By::Window | asks::By::Discord) => "❌ ",
        _ => "⌛ ",
    };
    t.push_str(&format!("\n\n{icon}{end}"));
    t
}

/// The question and the answer behind a button's id.
fn pressed(custom_id: &str) -> Option<(&str, bool)> {
    let (id, a) = custom_id.strip_prefix("ask:")?.rsplit_once(':')?;
    match a {
        "yes" => Some((id, true)),
        "no" => Some((id, false)),
        _ => None,
    }
}

/// Posts the new questions, and says under the posted ones what became of them.
fn sync_asks(ctx: &Ctx, token: &str, channel: Option<&str>, posted: &mut PostedAsks) {
    let lang = &ctx.config.ui.language;
    posted.list.retain_mut(|p| {
        let s = asks::state(&ctx.paths, &p.ask);
        if s != p.shown {
            let text = ask_message(&p.ask, &s, lang);
            logged(
                discord::edit_plain(token, &p.channel, &p.message, &text),
                "updating a question",
            );
            p.shown = s;
        }
        matches!(p.shown, asks::State::Open | asks::State::Allowed(_))
    });
    let Some(channel) = channel else { return };
    if posted.retry_at.is_some_and(|t| Instant::now() < t) {
        return;
    }
    for a in asks::open(&ctx.paths) {
        if posted.list.iter().any(|p| p.ask.id == a.id) {
            continue;
        }
        let (yes, no) = (format!("ask:{}:yes", a.id), format!("ask:{}:no", a.id));
        let buttons = discord::yes_no(
            (&yes, &asks::allow_label(lang)),
            (&no, &asks::refuse_label(lang)),
        );
        let text = ask_message(&a, &asks::State::Open, lang);
        match discord::send_buttons(token, channel, &text, &buttons) {
            Ok(message) => {
                posted.retry_at = None;
                posted.list.push(PostedAsk {
                    ask: a,
                    channel: channel.to_string(),
                    message,
                    shown: asks::State::Open,
                });
            }
            Err(e) => {
                eprintln!("rovibe discord: posting a question: {e:#}");
                posted.retry_at = Some(Instant::now() + Duration::from_secs(20));
                return;
            }
        }
    }
}

/// The owner pressed a button.
fn button(ctx: &Ctx, token: &str, i: &serde_json::Value) {
    let Some((id, allow)) = pressed(i["data"]["custom_id"].as_str().unwrap_or_default()) else {
        return;
    };
    let lang = &ctx.config.ui.language;
    let state = asks::answer(&ctx.paths, id, allow, asks::By::Discord);
    let text = match (state, asks::get(&ctx.paths, id)) {
        (Ok(s), Some(a)) => ask_message(&a, &s, lang),
        (Ok(s), None) => asks::state_text(&s, lang),
        (Err(e), _) => format!("⚠️ {e:#}"),
    };
    logged(
        discord::update_pressed(token, i, &text),
        "answering a button",
    );
}

/// Choices for an option being typed: games or agents whose name contains what is typed.
fn choices(ctx: &Ctx, what: &str, typed: &str) -> Vec<(String, String)> {
    let typed = typed.to_lowercase();
    let hit = |s: &str| typed.is_empty() || s.to_lowercase().contains(&typed);
    match what {
        "game" => rovibe_core::games::list_active(&ctx.db, None)
            .unwrap_or_default()
            .into_iter()
            .filter(|g| hit(&g.slug) || hit(&g.name))
            .map(|g| (g.name.clone(), g.slug))
            .collect(),
        "agent" => agents::list(&ctx.db, true, None)
            .unwrap_or_default()
            .into_iter()
            .filter(|a| hit(&a.name) || a.game.as_deref().is_some_and(hit))
            .map(|a| {
                (
                    format!(
                        "{} ({}, {})",
                        a.name,
                        a.game.as_deref().unwrap_or("-"),
                        a.state
                    ),
                    a.name,
                )
            })
            .collect(),
        _ => vec![],
    }
}

fn games_text(ctx: &Ctx) -> String {
    let list = rovibe_core::games::list_active(&ctx.db, None).unwrap_or_default();
    if list.is_empty() {
        return "No game yet: add one in RoVibe.".into();
    }
    list.iter()
        .map(|g| format!("🎮 **{}** (`{}`)", g.name, g.slug))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A slash command, or the autocompletion of one of its options. Only the owner gets anything.
fn interaction(
    ctx: &Ctx,
    token: &str,
    owner: &str,
    i: &serde_json::Value,
    owner_msgs: &mut VecDeque<Incoming>,
    running: &mut Option<Running>,
    state: &mut State,
) {
    let mine = discord::interaction_user(i) == Some(owner);
    // Autocompletion: the owner's games and agents; nothing for anyone else.
    if i["type"].as_u64() == Some(4) {
        let list = match (mine, discord::focused(i)) {
            (true, Some((what, typed))) => choices(ctx, what, typed),
            _ => vec![],
        };
        logged(discord::autocomplete(token, i, &list), "autocomplete");
        return;
    }
    if !matches!(i["type"].as_u64(), Some(2 | 3)) {
        return;
    }
    if !mine {
        logged(
            discord::reply_interaction(token, i, "🔒 This bot is private.", true),
            "answering a command",
        );
        return;
    }
    if i["type"].as_u64() == Some(3) {
        return button(ctx, token, i);
    }
    let arg = |n: &str| discord::option(i, n).unwrap_or("").trim().to_string();
    let channel = i["channel_id"]
        .as_str()
        .or_else(|| i["channel"]["id"].as_str())
        .unwrap_or_default()
        .to_string();
    let reply = |text: &str| {
        logged(
            discord::reply_interaction(token, i, text, false),
            "answering a command",
        );
    };
    let name = i["data"]["name"].as_str().unwrap_or_default();
    match name {
        "help" => reply(HELP),
        "games" => reply(&games_text(ctx)),
        "agents" => {
            let g = arg("game");
            let text = agents_text(ctx);
            if g.is_empty() {
                reply(&text);
            } else {
                let lines: Vec<&str> = text
                    .lines()
                    .filter(|l| l.contains(&format!("({g})")))
                    .collect();
                reply(&if lines.is_empty() {
                    format!("No agent on {g}.")
                } else {
                    lines.join("\n")
                });
            }
        }
        "stop" => {
            let text = match running.take() {
                Some(mut r) => {
                    r.turn.kill();
                    "⏹️ Stopped."
                }
                None => "Nothing is running.",
            };
            owner_msgs.clear();
            reply(text);
        }
        "new" => {
            state.session_id = None;
            let _ = state.save(&ctx.paths);
            reply("🆕 New conversation.");
        }
        "ask" => {
            let text = arg("message");
            if text.is_empty() {
                return reply("Write your question in the message option.");
            }
            if logged(discord::defer_interaction(token, i), "answering /ask") {
                if i["guild_id"].is_null() {
                    state.channel_id = Some(channel.clone());
                }
                owner_msgs.push_back(Incoming {
                    channel_id: channel,
                    message_id: String::new(),
                    text,
                    direct: i["guild_id"].is_null(),
                    interaction: i["token"].as_str().map(String::from),
                });
            }
        }
        "read" => {
            let text = match agents::resolve(&ctx.db, &arg("agent")) {
                Ok(a) => match agents::last_answer(&ctx.paths, a.id) {
                    Some(t) => format!("**{}** ({}):\n{t}", a.name, a.state),
                    None => match agents::screen(&a, 40) {
                        Ok(sc) => {
                            format!("**{}** ({}), its screen:\n```\n{sc}\n```", a.name, a.state)
                        }
                        Err(_) => format!(
                            "**{}** ({}): {}",
                            a.name,
                            a.state,
                            a.last_message.as_deref().unwrap_or("nothing to show yet")
                        ),
                    },
                },
                Err(e) => format!("⚠️ {e:#}"),
            };
            reply(&text);
        }
        // These take a few seconds: "thinking…" first, then the result in its place.
        "start" | "send" | "stop-agent" => {
            let app = i["application_id"].as_str().unwrap_or_default().to_string();
            let itok = i["token"].as_str().unwrap_or_default().to_string();
            if !logged(discord::defer_interaction(token, i), "answering a command") {
                return;
            }
            let result: anyhow::Result<String> = match name {
                "start" => rovibe_core::games::get(&ctx.db, &arg("game")).and_then(|g| {
                    let model = arg("model");
                    let a = agents::start(
                        &ctx.db,
                        &ctx.config,
                        &ctx.paths,
                        &g,
                        &agents::StartOptions {
                            task: arg("task"),
                            model: (!model.is_empty()).then_some(model),
                            permission_mode: ctx.config.discord.agent_permission_mode.clone(),
                            ..Default::default()
                        },
                        &rovibe_exe(),
                    )?;
                    Ok(format!(
                        "🚀 **{}** started on {}: I'll tell you when it finishes.",
                        a.name, g.name
                    ))
                }),
                "send" => agents::resolve(&ctx.db, &arg("agent")).and_then(|a| {
                    orchestrator::send(
                        &ctx.db,
                        &ctx.config,
                        &ctx.paths,
                        &a,
                        &arg("message"),
                        &rovibe_exe(),
                    )
                    .map(|t| format!("📨 {t}"))
                }),
                _ => agents::resolve(&ctx.db, &arg("agent")).and_then(|a| {
                    let a = agents::stop(&ctx.db, &a)?;
                    let _ = ctx
                        .db
                        .execute("DELETE FROM agent_outbox WHERE agent_id = ?1", [a.id]);
                    Ok(format!("⏹️ **{}** stopped.", a.name))
                }),
            };
            let text = result.unwrap_or_else(|e| format!("⚠️ {e:#}"));
            logged(
                discord::finish_interaction(token, &app, &itok, &text),
                "answering a command",
            );
        }
        _ => reply("Unknown command: /help lists them."),
    }
}

/// Discord refused an answer: say so in the bot's log (`<state>/logs/discord.log`). `true`: it went.
fn logged(r: anyhow::Result<()>, what: &str) -> bool {
    match r {
        Ok(()) => true,
        Err(e) => {
            eprintln!("rovibe discord: {what}: {e:#}");
            false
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
    app_id: &str,
    channel: &str,
    reply_to: Option<String>,
    interaction: Option<String>,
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
                interaction,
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
            if let Some(t) = &interaction {
                let _ = discord::finish_interaction(
                    token,
                    app_id,
                    t,
                    &format!("⚠️ Cannot run the orchestrator: {e:#}"),
                );
                return;
            }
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
    fn a_question_and_its_buttons() {
        assert_eq!(pressed("ask:17-4-9:yes"), Some(("17-4-9", true)));
        assert_eq!(pressed("ask:17-4-9:no"), Some(("17-4-9", false)));
        assert_eq!(pressed("ask:17-4-9:maybe"), None);
        assert_eq!(pressed("other:17-4-9:yes"), None);
        let a = asks::Ask {
            who: "Léa".into(),
            game: "Boat Game".into(),
            players: 2,
            until: 1700000000,
            why: "Checks that two\nboats do not spawn together".into(),
            ..Default::default()
        };
        let t = ask_message(&a, &asks::State::Open, "en");
        assert!(t.contains("Léa wants to run a test with 2 players"), "{t}");
        assert!(t.contains("> Checks that two boats"), "{t}");
        assert!(t.contains("<t:1700000000:t>"), "{t}");
        let t = ask_message(&a, &asks::State::Refused(asks::By::Window), "en");
        assert!(t.contains("❌ Refused") && !t.contains("<t:"), "{t}");
    }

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

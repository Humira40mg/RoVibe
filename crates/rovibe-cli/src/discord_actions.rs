//! What the owner does on Discord with a slash command, a button, a menu or a form (docs/DISCORD.md).
//!
//! Each one runs on its own thread with its own database connection, and tells Discord at once that it is
//! on it: Discord gives up after 3 seconds, and stopping or waking an agent takes longer. What belongs to
//! the bot's own loop (the orchestrator's turn, who is being followed) goes there as a [`Do`].

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Context;
use rovibe_core::bot::{self, Follow, Who};
use rovibe_core::discord::{self, GREY, Incoming, Out, RED};
use rovibe_core::games::Game;
use rovibe_core::orchestrator::{self, Said};
use rovibe_core::{Ctx, agents, attachments, games, journal, missionreport, team, tr};
use serde_json::{Value, json};

/// For the bot's loop.
pub enum Do {
    /// Stop the orchestrator's answer; what came of it goes back.
    Stop(Sender<String>),
    /// A new conversation with the orchestrator.
    New,
    /// A question for the orchestrator.
    Ask(Incoming),
    /// The channel's messages go to this agent (none: back to the orchestrator).
    Talk(String, Option<String>),
    /// Send the answer of this agent when it comes.
    Follow(Follow),
    /// These messages of the bot speak for this agent.
    Said(Vec<String>, String),
    /// What to do when an agent finishes, waits or fails, and the setting it replaces.
    Events(String, String),
    /// For the owner (messages delivered or lost).
    Notes(Vec<String>),
}

/// What every thread of the bot shares.
pub struct Bot {
    pub token: String,
    pub owner: String,
    pub todo: Sender<crate::discord_cmd::Msg>,
    /// The window that started the bot: the only one who can publish.
    pub window: Option<Link>,
    /// One message at a time goes to the agents: a session being resumed must not be resumed twice.
    pub giving: Mutex<()>,
}

pub fn rovibe_exe() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rovibe"))
}

/// Discord refused something: say so in the bot's log (`<state>/logs/discord.log`). `true`: it went.
pub fn logged<T>(r: anyhow::Result<T>, what: &str) -> bool {
    match r {
        Ok(_) => true,
        Err(e) => {
            eprintln!("rovibe discord: {what}: {e:#}");
            false
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The window

/// The pipe to the window (its discord.rs): one JSON object per line each way, matched by `id`.
#[derive(Default)]
pub struct Link {
    waiting: Mutex<HashMap<u64, Sender<Value>>>,
    next: AtomicU64,
    closed: AtomicBool,
}

impl Link {
    /// Reads the window's answers until it closes the pipe. Runs on its own thread.
    pub fn listen(&self) {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let Ok(v) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let Some(id) = v["id"].as_u64() else { continue };
            if let Some(tx) = self.lock().remove(&id) {
                let _ = tx.send(v);
            }
        }
        self.closed.store(true, Ordering::Relaxed);
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Sender<Value>>> {
        self.waiting.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ask(&self, mut what: Value) -> anyhow::Result<Value> {
        let gone = || tr!("RoVibe's window does not answer: close it and open it again.");
        anyhow::ensure!(!self.closed.load(Ordering::Relaxed), "{}", gone());
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        what["id"] = json!(id);
        let (tx, rx) = std::sync::mpsc::channel();
        self.lock().insert(id, tx);
        {
            let mut o = std::io::stdout().lock();
            writeln!(o, "{what}")?;
            o.flush()?;
        }
        // Discord takes the answer of a command during 15 minutes.
        let r = rx.recv_timeout(Duration::from_secs(13 * 60));
        self.lock().remove(&id);
        let v = r.map_err(|_| anyhow::anyhow!("{}", gone()))?;
        if let Some(e) = v["error"].as_str() {
            anyhow::bail!("{e}");
        }
        Ok(v)
    }
}

impl Bot {
    fn window(&self) -> anyhow::Result<&Link> {
        self.window
            .as_ref()
            .context(tr!("Publishing needs RoVibe's window: open it."))
    }

    pub fn tell(&self, d: Do) {
        let _ = self.todo.send(crate::discord_cmd::Msg::Do(d));
    }

    /// Posts in `channel`; where the bot cannot write (a server it is not in), in the owner's direct
    /// messages.
    pub fn post(&self, channel: &str, o: &Out) -> anyhow::Result<Vec<String>> {
        match discord::post(&self.token, channel, o, None) {
            Err(e) if e.to_string().contains("HTTP 403") || e.to_string().contains("HTTP 404") => {
                let dm = discord::dm_channel(&self.token, &self.owner)?;
                discord::post(&self.token, &dm, o, None)
            }
            r => r,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Giving work

/// The files sent with a message, copied where agents may read them.
fn keep_files(ctx: &Ctx, w: &Who, files: &[(String, String)]) -> anyhow::Result<Vec<PathBuf>> {
    let who = w.employee().map_or(w.name(), |(_, e)| &e.profile.slug);
    files
        .iter()
        .map(|(name, url)| {
            let bytes = discord::download(url)?;
            attachments::store_bytes(&ctx.paths, who, name, &bytes)
        })
        .collect()
}

fn game_of(ctx: &Ctx, slug: &str) -> anyhow::Result<Option<Game>> {
    if slug.is_empty() {
        return Ok(None);
    }
    games::get(&ctx.db, slug).map(Some)
}

/// Gives a message to someone and follows it: the answer goes to `channel`.
pub fn give(
    bot: &Bot,
    ctx: &Ctx,
    w: &Who,
    game: Option<&Game>,
    text: &str,
    files: &[(String, String)],
    channel: &str,
) -> anyhow::Result<(Said, bool)> {
    let text = attachments::compose(text, &keep_files(ctx, w, files)?);
    let since = bot::now_ms();
    let (a, said) = {
        let _one = bot.giving.lock().unwrap_or_else(|e| e.into_inner());
        orchestrator::talk(ctx, w, game, &text, &rovibe_exe())?
    };
    Ok((said, follow(bot, &a, channel, since)))
}

/// `false`: their CLI does not tell RoVibe what they answer.
fn follow(bot: &Bot, a: &agents::Agent, channel: &str, since: i64) -> bool {
    if !agents::has_hooks(&a.backend) {
        return false;
    }
    bot.tell(Do::Follow(Follow {
        agent: a.id,
        channel: channel.to_string(),
        since,
        told: None,
    }));
    true
}

pub fn said_text(w: &Who, (said, followed): (Said, bool)) -> String {
    let name = w.name();
    if !followed {
        return tr!(
            "📨 **{name}** got it. Their CLI does not send its answers here: /read shows the end of their screen.",
            name
        );
    }
    match said {
        Said::Now | Said::Started => tr!("📨 **{name}** got it: the answer comes here.", name),
        Said::Queued => tr!(
            "⏳ **{name}** is at work: they read it when their current turn ends, and the answer comes here.",
            name
        ),
    }
}

fn mission(
    bot: &Bot,
    ctx: &Ctx,
    w: &Who,
    game: &Game,
    o: agents::StartOptions,
    channel: &str,
) -> anyhow::Result<String> {
    let name = w.name();
    let (_, e) = w.employee().with_context(|| {
        tr!(
            "{name} is not an employee: missions are for your team.",
            name
        )
    })?;
    anyhow::ensure!(
        !w.session().is_some_and(agents::Agent::is_active),
        "{}",
        tr!(
            "{name} is busy: write to them with /send, or stop them first (/stop).",
            name
        )
    );
    let since = bot::now_ms();
    let a = {
        let _one = bot.giving.lock().unwrap_or_else(|e| e.into_inner());
        agents::start(
            &ctx.db,
            &ctx.config,
            &ctx.paths,
            game,
            &agents::StartOptions {
                employee: Some(e.profile.slug.clone()),
                permission_mode: ctx.config.discord.agent_permission_mode.clone(),
                ..o
            },
            &rovibe_exe(),
        )?
    };
    if !follow(bot, &a, channel, since) {
        return Ok(said_text(w, (Said::Started, false)));
    }
    Ok(tr!(
        "🚀 **{name}** starts the mission on {game}: the answer comes here.",
        name,
        game = game.name.as_str()
    ))
}

fn mission_game(ctx: &Ctx, w: &Who, m: &team::Mission) -> anyhow::Result<Game> {
    match &m.game {
        Some(g) => games::get(&ctx.db, g),
        None => bot::usual_game(ctx, w),
    }
}

// ---------------------------------------------------------------------------------------------
// Interactions

/// What to show, and the agent it speaks for (a reply to it goes to them).
struct Answer {
    out: Out,
    speaks: Option<String>,
}

impl<T: Into<Out>> From<T> for Answer {
    fn from(o: T) -> Answer {
        Answer {
            out: o.into(),
            speaks: None,
        }
    }
}

fn from(w: &Who, out: Out) -> Answer {
    Answer {
        out,
        speaks: Some(w.key()),
    }
}

/// A command, a button, a menu, a form, or the suggestions for an option being typed. Only the owner
/// gets anything.
pub fn on_interaction(bot: &Bot, i: &Value) {
    let mine = discord::interaction_user(i) == Some(bot.owner.as_str());
    let kind = i["type"].as_u64();
    if kind == Some(4) {
        let list = match (mine, discord::focused(i)) {
            (true, Some((what, typed))) => Ctx::open()
                .map(|ctx| choices(&ctx, what, typed))
                .unwrap_or_default(),
            _ => vec![],
        };
        logged(discord::autocomplete(&bot.token, i, &list), "autocomplete");
        return;
    }
    if !matches!(kind, Some(2 | 3 | 5)) {
        return;
    }
    if !mine {
        logged(
            discord::reply_interaction(&bot.token, i, tr!("🔒 This bot is private."), true),
            "answering a command",
        );
        return;
    }
    let id = i["data"]["custom_id"].as_str().unwrap_or_default();
    // These change the message they are under, or open a form: no "thinking…" first.
    if kind == Some(3) && direct_button(bot, i, id) {
        return;
    }
    if !logged(
        discord::defer_interaction(&bot.token, i),
        "answering a command",
    ) {
        return;
    }
    let r = Ctx::open().and_then(|ctx| match kind {
        Some(2) => command(bot, &ctx, i),
        Some(3) => pressed(bot, &ctx, i, id).map(Some),
        _ => form(bot, &ctx, i, id).map(Some),
    });
    let a = match r {
        Ok(None) => return,
        Ok(Some(a)) => a,
        Err(e) => format!("⚠️ {e:#}").into(),
    };
    let app = i["application_id"].as_str().unwrap_or_default();
    let itok = i["token"].as_str().unwrap_or_default();
    match discord::finish(&bot.token, app, itok, &a.out) {
        Ok(ids) => {
            if let Some(k) = a.speaks {
                bot.tell(Do::Said(ids, k));
            }
        }
        Err(e) => {
            eprintln!("rovibe discord: answering a command: {e:#}");
        }
    }
}

fn channel(i: &Value) -> &str {
    i["channel_id"]
        .as_str()
        .or_else(|| i["channel"]["id"].as_str())
        .unwrap_or_default()
}

/// `None`: the bot's loop answers (`/ask`).
fn command(bot: &Bot, ctx: &Ctx, i: &Value) -> anyhow::Result<Option<Answer>> {
    let arg = |n: &str| discord::option(i, n).unwrap_or("").trim().to_string();
    let who = || bot::find(ctx, &arg("agent"));
    let game = || games::get(&ctx.db, &arg("game"));
    let files: Vec<(String, String)> = discord::option_file(i, "file").into_iter().collect();
    let some_agent = || -> anyhow::Result<Option<Who>> {
        if arg("agent").is_empty() {
            Ok(None)
        } else {
            who().map(Some)
        }
    };
    Ok(Some(match i["data"]["name"].as_str().unwrap_or_default() {
        "help" => bot::help_view().into(),
        "agents" => bot::agents_view(ctx, game_of(ctx, &arg("game"))?.as_ref())?.into(),
        "talk" => match some_agent()? {
            Some(w) => talk_here(bot, &w, channel(i)),
            None => {
                bot.tell(Do::Talk(channel(i).to_string(), None));
                tr!("🔁 Your messages here go to the orchestrator again.").into()
            }
        },
        "send" => {
            let w = who()?;
            let g = game_of(ctx, &arg("game"))?;
            let said = give(
                bot,
                ctx,
                &w,
                g.as_ref(),
                &arg("message"),
                &files,
                channel(i),
            )?;
            from(&w, said_text(&w, said).into())
        }
        "read" => {
            let w = who()?;
            let n = discord::option_value(i, "messages").as_i64().unwrap_or(1);
            read(ctx, &w, n.clamp(1, 10) as usize)
        }
        "screen" => {
            let w = who()?;
            let o = bot::screen_view(ctx, &w)?;
            from(&w, o)
        }
        "mission" => {
            let w = who()?;
            let g = match game_of(ctx, &arg("game"))? {
                Some(g) => g,
                None => bot::usual_game(ctx, &w)?,
            };
            let o = agents::StartOptions {
                task: attachments::compose(&arg("task"), &keep_files(ctx, &w, &files)?),
                ..Default::default()
            };
            let t = mission(bot, ctx, &w, &g, o, channel(i))?;
            from(&w, t.into())
        }
        "missions" => bot::missions_view(ctx, some_agent()?.as_ref())?.into(),
        "resolve" => resolve(ctx, &who()?)?,
        "stop" => match some_agent()? {
            Some(w) => stop(bot, ctx, &w)?,
            None => {
                let (tx, rx) = std::sync::mpsc::channel();
                bot.tell(Do::Stop(tx));
                rx.recv_timeout(Duration::from_secs(20))?.into()
            }
        },
        "model" => model(bot, ctx, i, &who()?)?,
        "games" => bot::games_view(ctx)?.into(),
        "publish" => publish_check(bot, &game()?)?,
        "stats" => bot::stats_view(ctx, &game()?)?.into(),
        "feedback" => bot::feedback_view(ctx, &game()?)?.into(),
        "today" => bot::today_view(ctx)?.into(),
        "report" => bot::report_view(ctx, &who()?)?.into(),
        "new" => {
            bot.tell(Do::New);
            tr!("🆕 New conversation with the orchestrator.").into()
        }
        "notify" => {
            let mode = arg("mode");
            let said = match mode.as_str() {
                "orchestrator" => tr!(
                    "🔔 When an agent finishes, waits or fails, the orchestrator tells you and goes on with your request."
                ),
                "notify" => {
                    tr!("🔔 When an agent finishes, waits or fails, you get its own words.")
                }
                "off" => tr!(
                    "🔕 Nothing when an agent finishes, waits or fails. The answers to your own messages still come."
                ),
                m => anyhow::bail!("unknown mode « {m} »"),
            };
            bot.tell(Do::Events(mode, ctx.config.discord.events.clone()));
            said.into()
        }
        "ask" => {
            let text = arg("message");
            anyhow::ensure!(!text.is_empty(), "the message is empty");
            bot.tell(Do::Ask(Incoming {
                channel_id: channel(i).to_string(),
                message_id: String::new(),
                text,
                files: vec![],
                reply_to: None,
                direct: i["guild_id"].is_null(),
                interaction: i["token"].as_str().map(String::from),
            }));
            return Ok(None);
        }
        _ => tr!("Unknown command: /help lists them.").into(),
    }))
}

fn talk_here(bot: &Bot, w: &Who, channel: &str) -> Answer {
    bot.tell(Do::Talk(channel.to_string(), Some(w.key())));
    from(
        w,
        tr!(
            "💬 Your messages here now go straight to **{name}**. `/talk` without a name goes back to the orchestrator.",
            name = w.name()
        )
        .into(),
    )
}

fn read(ctx: &Ctx, w: &Who, n: usize) -> Answer {
    // Read here: the office stops showing it as not looked at.
    if let Some(a) = w.session().filter(|a| !a.is_active()) {
        agents::mark_seen(&ctx.paths, a.id, true);
    }
    from(w, bot::read_view(ctx, w, n))
}

fn resolve(ctx: &Ctx, w: &Who) -> anyhow::Result<Answer> {
    let name = w.name();
    let (env, e) = w
        .employee()
        .with_context(|| tr!("{name} is not an employee: stop it with /stop.", name))?;
    let env = ctx.config.environment(env).context("no environment")?;
    let r = agents::resolve_waiting(
        &ctx.db,
        &ctx.config,
        &ctx.paths,
        env,
        &e.profile.slug,
        &rovibe_exe(),
    )?;
    Ok(if r.coffee {
        tr!(
            "☕ Resolved: **{name}** goes on a coffee break. A message brings the conversation back.",
            name
        )
    } else {
        tr!(
            "☕ Resolved: **{name}** is on a break. A message brings the conversation back.",
            name
        )
    }
    .into())
}

fn stop(bot: &Bot, ctx: &Ctx, w: &Who) -> anyhow::Result<Answer> {
    let name = w.name();
    let a = w
        .session()
        .filter(|a| agents::OPEN.contains(&a.state.as_str()))
        .with_context(|| tr!("{name} is not working.", name))?;
    let _one = bot.giving.lock().unwrap_or_else(|e| e.into_inner());
    let a = agents::stop(&ctx.db, a)?;
    ctx.db
        .execute("DELETE FROM agent_outbox WHERE agent_id = ?1", [a.id])?;
    Ok(tr!(
        "⏹️ **{name}** stopped. A message brings the conversation back.",
        name
    )
    .into())
}

fn model(bot: &Bot, ctx: &Ctx, i: &Value, w: &Who) -> anyhow::Result<Answer> {
    let name = w.name();
    let (env, e) = w.employee().with_context(|| {
        tr!(
            "{name} is not an employee: its model was set when it started.",
            name
        )
    })?;
    let env = ctx.config.environment(env).context("no environment")?;
    let now = discord::option_value(i, "now").as_bool().unwrap_or(false);
    let opt = |n: &str| discord::option(i, n).map(|s| s.trim().to_string());
    let _one = bot.giving.lock().unwrap_or_else(|e| e.into_inner());
    let r = agents::switch_work(
        &ctx.db,
        &ctx.config,
        &ctx.paths,
        env,
        &e.profile.slug,
        opt("model"),
        opt("effort"),
        now,
        &rovibe_exe(),
    )?;
    let work = &r.employee.work;
    journal::log(
        &ctx.db,
        "user",
        None,
        "team.work",
        &json!({ "employee": e.profile.slug, "work": work, "now": now }),
    )?;
    let what = [work.model.clone(), work.effort.clone()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(", ");
    let what = if what.is_empty() { "—".into() } else { what };
    Ok(if r.session.is_some() {
        tr!(
            "🧠 **{name}** goes on with {what}, in a new conversation.",
            name,
            what
        )
    } else {
        tr!(
            "🧠 **{name}** works with {what} from their next session.",
            name,
            what
        )
    }
    .into())
}

/// `/publish`: what would go out, and the button that sends it.
fn publish_check(bot: &Bot, g: &Game) -> anyhow::Result<Answer> {
    let v = bot
        .window()?
        .ask(json!({ "do": "check", "game": g.slug }))?;
    let lines: Vec<&str> = v["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let (title, rows) = match v["check"].as_str() {
        Some(id) => (
            tr!("**Publish « {name} » to players?**", name = g.name.as_str()),
            vec![discord::row(&[
                (
                    format!("pub:go:{id}"),
                    if v["busy"] == true {
                        tr!("Publish anyway")
                    } else {
                        tr!("Publish to players")
                    }
                    .to_string(),
                    RED,
                ),
                (format!("pub:no:{id}"), tr!("Cancel").to_string(), GREY),
            ])],
        ),
        None => (
            tr!(
                "**« {name} » cannot be published now**",
                name = g.name.as_str()
            ),
            vec![],
        ),
    };
    Ok(Out {
        text: format!("{title}\n{}", lines.join("\n")),
        rows,
        file: None,
    }
    .into())
}

/// Buttons that change the message they are under or open a form. `false`: another button.
fn direct_button(bot: &Bot, i: &Value, id: &str) -> bool {
    let t = &bot.token;
    let show = |text: &str| logged(discord::update_pressed(t, i, text), "answering a button");
    let before: String = i["message"]["content"]
        .as_str()
        .unwrap_or_default()
        .chars()
        .take(1500)
        .collect();
    if let Some(a) = crate::discord_cmd::ask_pressed(id) {
        let text = Ctx::open()
            .map(|ctx| crate::discord_cmd::answer_ask(&ctx, a))
            .unwrap_or_else(|e| format!("⚠️ {e:#}"));
        show(&text);
    } else if id.starts_with("pub:no:") {
        show(&format!("{before}\n\n❌ {}", tr!("Not published.")));
    } else if let Some(check) = id.strip_prefix("pub:go:") {
        if !show(&format!("{before}\n\n⏳ {}", tr!("Publishing…"))) {
            return true;
        }
        let r = bot
            .window()
            .and_then(|w| w.ask(json!({ "do": "publish", "check": check })));
        let end = match r {
            Ok(v) => format!(
                "🚀 {}",
                tr!(
                    "« {name} » published: version {version}",
                    name = v["name"].as_str().unwrap_or_default(),
                    version = v["version"].as_i64().unwrap_or_default()
                )
            ),
            Err(e) => format!("⚠️ {}", tr!("Not published: {e}", e = format!("{e:#}"))),
        };
        let app = i["application_id"].as_str().unwrap_or_default();
        let itok = i["token"].as_str().unwrap_or_default();
        logged(
            discord::finish(t, app, itok, &format!("{before}\n\n{end}").into()),
            "saying what was published",
        );
    } else if let Some(key) = id.strip_prefix("ag:say:") {
        let name = Ctx::open()
            .and_then(|ctx| Ok(bot::find(&ctx, key)?.name().to_string()))
            .unwrap_or_else(|_| key.to_string());
        logged(
            discord::open_form(
                t,
                i,
                &format!("say:{key}"),
                &tr!("Write to {name}", name),
                tr!("Your message"),
            ),
            "opening a form",
        );
    } else if let Some(m) = id.strip_prefix("ms:back:") {
        logged(
            discord::open_form(
                t,
                i,
                &format!("back:{m}"),
                tr!("Send the mission back"),
                tr!("What to redo"),
            ),
            "opening a form",
        );
    } else {
        return false;
    }
    true
}

/// The other buttons and the menus: a new message answers.
fn pressed(bot: &Bot, ctx: &Ctx, i: &Value, id: &str) -> anyhow::Result<Answer> {
    let picked = i["data"]["values"][0].as_str().unwrap_or_default();
    let mission_shown = |id: &str| -> anyhow::Result<Answer> {
        let (w, m) = bot::find_mission(ctx, id)?;
        let o = bot::mission_view(ctx, &w, &m)?;
        Ok(from(&w, o))
    };
    match id {
        "open" => {
            let w = bot::find(ctx, picked)?;
            return Ok(from(&w, bot::card(ctx, &w)));
        }
        "mission" => return mission_shown(picked),
        _ => {}
    }
    let (kind, rest) = id.split_once(':').context("unknown button")?;
    let (what, id) = rest.split_once(':').context("unknown button")?;
    match (kind, what) {
        ("ag", "talk") => Ok(talk_here(bot, &bot::find(ctx, id)?, channel(i))),
        ("ag", "screen") => {
            let w = bot::find(ctx, id)?;
            let o = bot::screen_view(ctx, &w)?;
            Ok(from(&w, o))
        }
        ("ag", "resolve") => resolve(ctx, &bot::find(ctx, id)?),
        ("ag", "stop") => stop(bot, ctx, &bot::find(ctx, id)?),
        ("ms", "see") => mission_shown(id),
        ("ms", "ok") => {
            let (w, m) = bot::find_mission(ctx, id)?;
            let (env, e) = w.employee().context("not an employee")?;
            let env = ctx.config.environment(env).context("no environment")?;
            team::set_mission_state(env, &e.profile.slug, &m.id, "done", ctx.config.memory.git)?;
            Ok(tr!("✅ Mission accepted: {title}", title = m.title).into())
        }
        ("ms", "go") => {
            let (w, m) = bot::find_mission(ctx, id)?;
            go_on(bot, ctx, &w, &m, channel(i))
        }
        _ => anyhow::bail!("unknown button"),
    }
}

/// A fresh session on an open mission.
fn go_on(
    bot: &Bot,
    ctx: &Ctx,
    w: &Who,
    m: &team::Mission,
    channel: &str,
) -> anyhow::Result<Answer> {
    let g = mission_game(ctx, w, m)?;
    let o = agents::StartOptions {
        mission: Some(m.id.clone()),
        ..Default::default()
    };
    let t = mission(bot, ctx, w, &g, o, channel)?;
    Ok(from(w, t.into()))
}

/// What was typed in a form.
fn form(bot: &Bot, ctx: &Ctx, i: &Value, id: &str) -> anyhow::Result<Answer> {
    let text = discord::typed(i).unwrap_or_default().trim().to_string();
    anyhow::ensure!(!text.is_empty(), "the message is empty");
    if let Some(key) = id.strip_prefix("say:") {
        let w = bot::find(ctx, key)?;
        let said = give(bot, ctx, &w, None, &text, &[], channel(i))?;
        // The form is gone: what was written stays readable.
        let out = format!("> {}\n{}", bot::line_of(&text, 300), said_text(&w, said));
        return Ok(from(&w, out.into()));
    }
    let id = id.strip_prefix("back:").context("unknown form")?;
    let (w, m) = bot::find_mission(ctx, id)?;
    let name = w.name();
    // Before anything is written: a busy employee cannot start on it.
    anyhow::ensure!(
        !w.session().is_some_and(agents::Agent::is_active),
        "{}",
        tr!(
            "{name} is busy: write to them with /send, or stop them first (/stop).",
            name
        )
    );
    let (env, e) = w.employee().context("not an employee")?;
    let env = ctx.config.environment(env).context("no environment")?;
    missionreport::send_back(env, &e.profile.slug, &m.id, &text, ctx.config.memory.git)?;
    journal::log(
        &ctx.db,
        "user",
        None,
        "team.mission_send_back",
        &json!({ "employee": e.profile.slug, "mission": m.id }),
    )?;
    go_on(bot, ctx, &w, &m, channel(i))
}

/// Choices for an option being typed: games, agents or models whose name contains what is typed.
fn choices(ctx: &Ctx, what: &str, typed: &str) -> Vec<(String, String)> {
    let typed = typed.to_lowercase();
    let hit = |s: &str| typed.is_empty() || s.to_lowercase().contains(&typed);
    match what {
        "game" => games::list_active(&ctx.db, None)
            .unwrap_or_default()
            .into_iter()
            .filter(|g| hit(&g.slug) || hit(&g.name))
            .map(|g| (g.name.clone(), g.slug))
            .collect(),
        "agent" => bot::everyone(ctx, None)
            .map(|p| p.0)
            .unwrap_or_default()
            .iter()
            .map(|w| (bot::suggestion(ctx, w), w.key()))
            .filter(|(shown, key)| (hit(shown) || hit(key)) && key.chars().count() <= 100)
            .collect(),
        "model" => ["auto", "opus", "sonnet", "haiku"]
            .into_iter()
            .filter(|m| hit(m))
            .map(|m| (m.to_string(), m.to_string()))
            // Any other name Claude Code knows.
            .chain((!typed.is_empty()).then(|| (typed.clone(), typed.clone())))
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect(),
        _ => vec![],
    }
}

/// Messages the owner writes to an agent (a reply to it, or a channel in `/talk`), one after the other.
pub struct Direct {
    pub key: String,
    pub message: Incoming,
}

pub fn give_direct(bot: &Arc<Bot>, d: &Direct) {
    let m = &d.message;
    let r = Ctx::open().and_then(|ctx| {
        let w = bot::find(&ctx, &d.key)?;
        let said = give(bot, &ctx, &w, None, &m.text, &m.files, &m.channel_id)?;
        Ok((w, said))
    });
    let (text, key) = match r {
        // The 👀 is enough: the answer follows.
        Ok((_, (Said::Now | Said::Started, true))) => return,
        Ok((w, said)) => (said_text(&w, said), Some(w.key())),
        Err(e) => (format!("⚠️ {e:#}"), None),
    };
    match discord::post(&bot.token, &m.channel_id, &text.into(), Some(&m.message_id)) {
        Ok(ids) => {
            if let Some(k) = key {
                bot.tell(Do::Said(ids, k));
            }
        }
        Err(e) => eprintln!("rovibe discord: answering a message: {e:#}"),
    }
}

/// Keeps the agents' states true and delivers the messages that waited for the end of a turn. Runs on
/// its own thread: both can take many seconds.
pub fn keep_up(bot: &Bot, exe: &Path) {
    let mut n = 0u32;
    loop {
        if let Ok(ctx) = Ctx::open() {
            if n % 7 == 0 {
                let _ = agents::sync_all(&ctx.db);
            }
            let _one = bot.giving.lock().unwrap_or_else(|e| e.into_inner());
            match orchestrator::flush(&ctx.db, &ctx.config, &ctx.paths, exe) {
                Ok(notes) if !notes.is_empty() => bot.tell(Do::Notes(notes)),
                Ok(_) => {}
                Err(e) => eprintln!("rovibe discord: messages waiting: {e:#}"),
            }
        }
        n = n.wrapping_add(1);
        std::thread::sleep(Duration::from_secs(3));
    }
}

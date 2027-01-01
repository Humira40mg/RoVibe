//! What the Discord bot knows and says (docs/DISCORD.md): who an agent is, what each one is doing, their
//! last messages, missions, games and numbers, as messages with buttons. Nothing here talks to Discord or
//! changes anything: the `rovibe` binary does (`discord_cmd.rs`, `discord_actions.rs`).
//!
//! It also follows the messages the owner sends straight to an agent ([`Follow`]): the answer goes back
//! where the question was asked, in the agent's own words, without the orchestrator.

use std::path::PathBuf;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::Ctx;
use crate::agents::{self, Agent};
use crate::discord::{BLUE, GREEN, GREY, MAX_ID, Out, RED, menu, row};
use crate::games::{self, Game};
use crate::team::{self, Employee, Mission};
use crate::util::now;

/// Longest text of one message, with some room for its buttons' explanation.
const ROOM: usize = 1900;

/// First `max` characters, on one line.
pub fn line_of(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    cut(&s, max)
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max.saturating_sub(1)).chain(['…']).collect()
}

// ---------------------------------------------------------------------------------------------
// Who

/// Someone the owner can talk to.
#[derive(Debug, Clone)]
pub enum Who {
    /// An employee, with their newest session (running or not).
    Employee {
        env: String,
        employee: Box<Employee>,
        session: Option<Agent>,
    },
    /// A session that is nobody's (the orchestrator's, the Stats page's…).
    Session(Agent),
}

impl Who {
    /// How buttons and the bot's state name them: `environment/slug`, or `#12` for a session.
    pub fn key(&self) -> String {
        match self {
            Who::Employee { env, employee, .. } => format!("{env}/{}", employee.profile.slug),
            Who::Session(a) => format!("#{}", a.id),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Who::Employee { employee, .. } => &employee.profile.name,
            Who::Session(a) => &a.name,
        }
    }

    pub fn session(&self) -> Option<&Agent> {
        match self {
            Who::Employee { session, .. } => session.as_ref(),
            Who::Session(a) => Some(a),
        }
    }

    /// Their session when a message can reach it (it runs, or Claude Code can resume it).
    pub fn reachable(&self) -> Option<&Agent> {
        self.session()
            .filter(|a| a.is_active() || (a.backend == "claude-bg" && a.session_id.is_some()))
    }

    pub fn employee(&self) -> Option<(&str, &Employee)> {
        match self {
            Who::Employee { env, employee, .. } => Some((env, employee)),
            Who::Session(_) => None,
        }
    }

    fn waits(&self) -> bool {
        self.session()
            .is_some_and(|a| matches!(a.state.as_str(), "waiting" | "blocked"))
    }

    fn works(&self) -> bool {
        self.session().is_some_and(|a| a.state == "working")
    }
}

/// The newest session of an employee of `env`.
fn session_of(ctx: &Ctx, env: &str, slug: &str) -> anyhow::Result<Option<Agent>> {
    let games = games::list(&ctx.db, Some(env))?;
    Ok(agents::list(&ctx.db, true, None)?.into_iter().find(|a| {
        a.employee.as_deref() == Some(slug)
            && a.game_id.is_none_or(|g| games.iter().any(|x| x.id == g))
    }))
}

fn employee(ctx: &Ctx, env: &str, e: Employee) -> anyhow::Result<Who> {
    Ok(Who::Employee {
        session: session_of(ctx, env, &e.profile.slug)?,
        env: env.to_string(),
        employee: Box::new(e),
    })
}

/// The environments, the active one first.
fn environments(ctx: &Ctx) -> Vec<&crate::config::Environment> {
    let first = ctx.config.default_environment().map(|e| e.name.as_str());
    let mut v: Vec<_> = ctx.config.environments.iter().collect();
    v.sort_by_key(|e| Some(e.name.as_str()) != first);
    v
}

/// The person behind what the owner typed (a name), or a key ([`Who::key`]).
pub fn find(ctx: &Ctx, text: &str) -> anyhow::Result<Who> {
    let t = text.trim().trim_start_matches('@');
    anyhow::ensure!(
        !t.is_empty(),
        "{}",
        crate::tr!("Say which agent: /agents lists them.")
    );
    if let Some((env, slug)) = t.rsplit_once('/') {
        if let Some(e) = ctx.config.environment(env) {
            return employee(ctx, env, team::current(e, slug)?);
        }
    }
    if !t.starts_with('#') {
        for env in environments(ctx) {
            let hit = team::list(env, false)
                .unwrap_or_default()
                .into_iter()
                .find(|e| {
                    e.profile.slug == t.to_lowercase()
                        || e.profile.name.to_lowercase() == t.to_lowercase()
                });
            if let Some(e) = hit {
                return employee(ctx, &env.name, e);
            }
        }
    }
    let a = agents::find(&ctx.db, t)?.with_context(|| {
        crate::tr!(
            "No agent is called « {name} »: /agents lists them.",
            name = t
        )
    })?;
    Ok(of_agent(ctx, a))
}

/// The person a session belongs to.
pub fn of_agent(ctx: &Ctx, a: Agent) -> Who {
    let theirs = || -> Option<Who> {
        let slug = a.employee.as_deref()?;
        let env = match a.game.as_deref() {
            Some(g) => ctx
                .config
                .environment(&games::get(&ctx.db, g).ok()?.environment)?,
            None => ctx.config.default_environment()?,
        };
        Some(Who::Employee {
            env: env.name.clone(),
            employee: Box::new(team::get(env, slug).ok()?),
            session: Some(a.clone()),
        })
    };
    theirs().unwrap_or(Who::Session(a))
}

/// Everyone (of one game's team), those who wait for the owner first, then those at work; and what
/// could not be read (a disk that is not there).
pub fn everyone(ctx: &Ctx, game: Option<&Game>) -> anyhow::Result<(Vec<Who>, Vec<String>)> {
    let mut out = vec![];
    let mut problems = vec![];
    for env in environments(ctx) {
        if game.is_some_and(|g| g.environment != env.name) {
            continue;
        }
        let games = games::list(&ctx.db, Some(&env.name))?;
        let sessions = agents::list(&ctx.db, true, None)?;
        match team::list(env, false) {
            Ok(l) => out.extend(
                l.into_iter()
                    .filter(|e| team::works_on(&e.profile, game.map(|g| g.slug.as_str())))
                    .map(|e| Who::Employee {
                        env: env.name.clone(),
                        session: sessions
                            .iter()
                            .find(|a| {
                                a.employee.as_deref() == Some(e.profile.slug.as_str())
                                    && a.game_id.is_none_or(|g| games.iter().any(|x| x.id == g))
                            })
                            .cloned(),
                        employee: Box::new(e),
                    }),
            ),
            Err(e) => problems.push(format!("{e:#}")),
        }
    }
    out.extend(
        agents::list(&ctx.db, false, game.map(|g| g.id))?
            .into_iter()
            .filter(|a| a.employee.is_none())
            .map(Who::Session),
    );
    out.sort_by_key(|w| {
        if w.waits() {
            0
        } else if w.works() {
            1
        } else {
            2
        }
    });
    Ok((out, problems))
}

// ---------------------------------------------------------------------------------------------
// What they do

/// Icon, and what they are doing in a few words.
fn doing(ctx: &Ctx, w: &Who) -> (&'static str, String) {
    let Some(a) = w.session() else {
        return ("☕", crate::tr!("on a break").into());
    };
    let more = |label: &str, text: Option<&str>| match text.map(str::trim) {
        Some(t) if !t.is_empty() => format!("{label} — {}", line_of(t, 110)),
        _ => label.to_string(),
    };
    match a.state.as_str() {
        "working" => ("🔄", more(crate::tr!("at work"), a.task.as_deref())),
        "waiting" | "blocked" => (
            "✋",
            more(crate::tr!("waits for you"), a.waiting_for.as_deref()),
        ),
        "failed" => (
            "❌",
            more(crate::tr!("stopped on an error"), a.last_message.as_deref()),
        ),
        _ if agents::unseen(&ctx.paths, std::slice::from_ref(a), seen_as(a)).is_some() => (
            "✅",
            more(crate::tr!("finished"), a.last_message.as_deref()),
        ),
        "done" if w.employee().is_none() => (
            "✅",
            more(crate::tr!("finished"), a.last_message.as_deref()),
        ),
        _ => (
            "☕",
            more(crate::tr!("on a break"), a.last_message.as_deref()),
        ),
    }
}

fn seen_as(a: &Agent) -> &str {
    a.employee.as_deref().unwrap_or("")
}

fn game_name(ctx: &Ctx, slug: Option<&str>) -> Option<String> {
    Some(games::get(&ctx.db, slug?).ok()?.name)
}

fn head(ctx: &Ctx, w: &Who) -> String {
    let (icon, what) = doing(ctx, w);
    let game = w
        .session()
        .filter(|a| a.state != "stopped")
        .and_then(|a| game_name(ctx, a.game.as_deref()))
        .map(|g| format!(" · {g}"))
        .unwrap_or_default();
    format!("{icon} **{}**{game} · {what}", w.name())
}

/// `/agents`: one line each, and a menu to open one.
pub fn agents_view(ctx: &Ctx, game: Option<&Game>) -> anyhow::Result<Out> {
    let (all, problems) = everyone(ctx, game)?;
    let mut text = String::new();
    if all.is_empty() {
        text = crate::tr!("Nobody here yet: recruit someone on RoVibe's Team page.").into();
    }
    let mut hidden = 0;
    for w in &all {
        let l = head(ctx, w);
        if hidden > 0 || text.chars().count() + l.chars().count() > ROOM - 300 {
            hidden += 1;
            continue;
        }
        text.push_str(&l);
        text.push('\n');
    }
    if hidden > 0 {
        text.push_str(&crate::tr!("… and {n} more", n = hidden));
        text.push('\n');
    }
    let studio = crate::locks::holders(&ctx.db, crate::locks::Resource::Studio)?;
    if !studio.is_empty() {
        let who: Vec<String> = studio
            .iter()
            .map(|l| {
                l.holder_agent
                    .and_then(|id| agents::get(&ctx.db, id).ok())
                    .map(|a| of_agent(ctx, a).name().to_string())
                    .unwrap_or_else(|| l.holder_label.clone())
            })
            .collect();
        text.push_str(&crate::tr!("-# Studio: {who}", who = who.join(", ")));
        text.push('\n');
    }
    for p in problems {
        text.push_str(&format!("⚠️ {}\n", line_of(&p, 200)));
    }
    let list: Vec<(String, String, String)> = all
        .iter()
        .map(|w| {
            let (icon, what) = doing(ctx, w);
            (w.key(), format!("{icon} {}", w.name()), what)
        })
        .collect();
    Ok(Out {
        text,
        rows: if list.iter().any(|c| c.0.chars().count() <= MAX_ID) {
            vec![menu("open", crate::tr!("Open an agent…"), &list)]
        } else {
            vec![]
        },
        file: None,
    })
}

/// How someone shows among the suggestions of an option: name, game, what they are doing.
pub fn suggestion(ctx: &Ctx, w: &Who) -> String {
    let (icon, what) = doing(ctx, w);
    line_of(&format!("{icon} {} · {what}", w.name()), 100)
}

fn b(id: String, label: &str, style: u64) -> (String, String, u64) {
    (id, label.to_string(), style)
}

/// The buttons under what an agent says.
pub fn agent_buttons(w: &Who) -> Vec<serde_json::Value> {
    let k = w.key();
    let mut first = vec![
        b(format!("ag:say:{k}"), crate::tr!("Write"), BLUE),
        b(format!("ag:talk:{k}"), crate::tr!("Talk here"), GREY),
    ];
    if w.session()
        .is_some_and(|a| a.game_id.is_some() && a.is_active())
    {
        first.push(b(
            format!("ag:screen:{k}"),
            crate::tr!("See their screen"),
            GREY,
        ));
    }
    if w.waits() && w.employee().is_some() {
        first.push(b(format!("ag:resolve:{k}"), crate::tr!("Resolve"), GREY));
    }
    if w.session().is_some_and(Agent::is_active) {
        first.push(b(format!("ag:stop:{k}"), crate::tr!("Stop"), RED));
    }
    let mut rows = vec![row(&first)];
    if let (Some(m), false) = (
        w.session().and_then(|a| a.mission.as_deref()),
        w.session().is_some_and(Agent::is_active),
    ) {
        rows.push(mission_buttons(&k, m, false));
    }
    rows.retain(|r| r["components"].as_array().is_some_and(|c| !c.is_empty()));
    rows
}

/// One agent: what they are doing, their mission, their last message.
pub fn card(ctx: &Ctx, w: &Who) -> Out {
    let mut text = head(ctx, w);
    if let Some((_, e)) = w.employee() {
        let mut about: Vec<String> = vec![];
        about.extend(e.profile.specialty.clone());
        about.extend(e.work.model.clone());
        if !about.is_empty() {
            text.push_str(&format!("\n-# {}", about.join(" · ")));
        }
    }
    if let Some(m) = open_mission(ctx, w) {
        text.push_str(&format!("\n📌 {}", m.title));
    }
    if let Some(t) = last_words(ctx, w) {
        let left = ROOM.saturating_sub(text.chars().count() + 4);
        text.push_str(&format!("\n\n{}", cut(&t, left.min(1200))));
    }
    Out {
        text,
        rows: agent_buttons(w),
        file: None,
    }
}

fn open_mission(ctx: &Ctx, w: &Who) -> Option<Mission> {
    let (env, e) = w.employee()?;
    let id = w.session()?.mission.as_deref()?;
    team::mission(ctx.config.environment(env)?, &e.profile.slug, id)
        .ok()
        .filter(|m| m.state == "open")
}

/// Their last message: while they work, the last thing they said on the way; else their last answer.
pub fn last_words(ctx: &Ctx, w: &Who) -> Option<String> {
    let a = w.session()?;
    let on_the_way = || {
        let m = conversation(ctx, a).pop()?;
        let last = m.text.rsplit("\n\n").next()?.trim().to_string();
        (m.role == "assistant" && !last.is_empty()).then_some(last)
    };
    match a.state.as_str() {
        "working" => on_the_way(),
        "waiting" | "blocked" => on_the_way().or_else(|| a.waiting_for.clone()),
        _ => None,
    }
    .or_else(|| agents::last_answer(&ctx.paths, a.id))
    .or_else(|| conversation(ctx, a).pop().map(|m| m.text))
    .or_else(|| a.last_message.clone())
}

/// The end of a terminal's screen, in one message.
fn screen_block(t: &str) -> String {
    let t = t.trim_end().replace("```", "~~~");
    let skip = t.chars().count().saturating_sub(1600);
    format!("```\n{}\n```", t.chars().skip(skip).collect::<String>())
}

fn conversation(ctx: &Ctx, a: &Agent) -> Vec<agents::ChatMessage> {
    agents::transcript_path(&ctx.paths, a.id)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|t| agents::chat_messages(&t))
        .unwrap_or_default()
}

/// `/read`: their last message, or the last `n` of the conversation.
pub fn read_view(ctx: &Ctx, w: &Who, n: usize) -> Out {
    let mut text = head(ctx, w);
    let talk = match w.session() {
        Some(a) if n > 1 => conversation(ctx, a),
        _ => vec![],
    };
    if talk.is_empty() {
        text.push_str("\n\n");
        // Another CLI does not tell RoVibe what it says: the end of its screen does.
        let screen = w
            .session()
            .filter(|a| !agents::has_hooks(&a.backend))
            .and_then(|a| agents::screen(a, 40).ok())
            .map(|t| screen_block(&t));
        text.push_str(&match screen.or_else(|| last_words(ctx, w)) {
            Some(t) => cut(&t, 8000),
            None => crate::tr!("Nothing said yet.").into(),
        });
    }
    let max = 9000 / n.max(1);
    for m in &talk[talk.len().saturating_sub(n)..] {
        let who = match (m.role.as_str(), &m.colleague) {
            ("user", _) => crate::tr!("You").to_string(),
            ("colleague", Some(c)) => c.clone(),
            ("to_colleague", Some(c)) => format!("{} → {c}", w.name()),
            _ => w.name().to_string(),
        };
        // The end of a long message says more than its start.
        let t = m.text.trim();
        let len = t.chars().count();
        let t = if len > max {
            format!("…{}", t.chars().skip(len - max).collect::<String>())
        } else {
            t.to_string()
        };
        text.push_str(&format!("\n\n**{who}**\n{t}"));
    }
    Out {
        text,
        rows: agent_buttons(w),
        file: None,
    }
}

/// Discord refuses bigger files from a bot.
const MAX_PICTURE: u64 = 10 * 1024 * 1024;

/// `/screen`: the newest picture of their game's captures taken in their session, else the newest one.
pub fn screen_view(ctx: &Ctx, w: &Who) -> anyhow::Result<Out> {
    let a = w.session().with_context(|| {
        crate::tr!(
            "{name} has not worked yet: nothing to show.",
            name = w.name()
        )
    })?;
    let g = games::get(&ctx.db, a.game.as_deref().unwrap_or_default())?;
    let theirs = agents::latest_capture(&ctx.config, &g, a.started_at.unwrap_or(0));
    let (path, note): (PathBuf, String) = match theirs {
        Some(p) => (p, String::new()),
        None => match agents::latest_capture(&ctx.config, &g, 0) {
            Some(p) => (
                p,
                crate::tr!(
                    "\nNo picture from this session yet: this is the last one of {game}.",
                    game = g.name
                ),
            ),
            None => {
                return Ok(Out {
                    text: format!(
                        "{}\n{}",
                        head(ctx, w),
                        crate::tr!(
                            "No picture of {game} yet: they appear when an agent tests or looks at the game in Studio.",
                            game = g.name
                        )
                    ),
                    rows: agent_buttons(w),
                    file: None,
                });
            }
        },
    };
    let md = std::fs::metadata(&path)?;
    anyhow::ensure!(
        md.len() <= MAX_PICTURE,
        "{}",
        crate::tr!("The picture is too big for Discord (10 MB at most).")
    );
    let at = crate::team::mtime_s(&path);
    Ok(Out {
        // Discord writes the time in the reader's own time zone.
        text: format!("{} · <t:{at}:R>{note}", head(ctx, w)),
        rows: agent_buttons(w),
        file: Some((
            path.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "screen.png".into()),
            std::fs::read(&path)?,
        )),
    })
}

// ---------------------------------------------------------------------------------------------
// Missions

fn mission_id(key: &str, mission: &str) -> String {
    format!("{key}|{mission}")
}

/// The person and the mission behind a button or a choice (`environment/slug|mission`).
pub fn find_mission(ctx: &Ctx, id: &str) -> anyhow::Result<(Who, Mission)> {
    let (key, m) = id.rsplit_once('|').context("not a mission")?;
    let w = find(ctx, key)?;
    let (env, e) = w.employee().context("not an employee")?;
    let env = ctx.config.environment(env).context("no environment")?;
    let m = team::mission(env, &e.profile.slug, m)?;
    Ok((w, m))
}

fn mission_buttons(key: &str, mission: &str, details: bool) -> serde_json::Value {
    let id = mission_id(key, mission);
    let mut l = vec![
        b(
            format!("ms:ok:{id}"),
            crate::tr!("Accept the mission"),
            GREEN,
        ),
        b(format!("ms:back:{id}"), crate::tr!("Send back…"), GREY),
    ];
    if details {
        l.push(b(format!("ms:go:{id}"), crate::tr!("Continue"), GREY));
    } else {
        l.push(b(
            format!("ms:see:{id}"),
            crate::tr!("What it changed"),
            GREY,
        ));
    }
    row(&l)
}

/// `/missions`: the open ones, and a menu to open one.
pub fn missions_view(ctx: &Ctx, only: Option<&Who>) -> anyhow::Result<Out> {
    let everyone = match only {
        Some(w) => vec![w.clone()],
        None => everyone(ctx, None)?.0,
    };
    let mut lines = vec![];
    let mut list = vec![];
    for w in &everyone {
        let Some((env, e)) = w.employee() else {
            continue;
        };
        let Some(env) = ctx.config.environment(env) else {
            continue;
        };
        for m in team::missions(env, &e.profile.slug)? {
            if m.state != "open" {
                continue;
            }
            let here = w
                .session()
                .is_some_and(|a| a.is_active() && a.mission.as_deref() == Some(m.id.as_str()));
            let icon = if here { "🔄" } else { "📌" };
            let game = game_name(ctx, m.game.as_deref())
                .map(|g| format!(" · {g}"))
                .unwrap_or_default();
            lines.push(format!(
                "{icon} **{}** · {}{game}{}",
                line_of(&m.title, 80),
                w.name(),
                m.created
                    .as_deref()
                    .map(|d| format!(" · {d}"))
                    .unwrap_or_default()
            ));
            list.push((
                mission_id(&w.key(), &m.id),
                m.title.clone(),
                format!("{}{game}", w.name()),
            ));
        }
    }
    if lines.is_empty() {
        return Ok(crate::tr!("No open mission. /mission gives one.").into());
    }
    let shown: Vec<String> = lines.iter().take(15).cloned().collect();
    let mut text = shown.join("\n");
    if lines.len() > shown.len() {
        text.push('\n');
        text.push_str(&crate::tr!("… and {n} more", n = lines.len() - shown.len()));
    }
    list.retain(|c| c.0.chars().count() <= MAX_ID);
    Ok(Out {
        text,
        rows: if list.is_empty() {
            vec![]
        } else {
            vec![menu("mission", crate::tr!("Open a mission…"), &list)]
        },
        file: None,
    })
}

/// One mission: what it asked, whether the checks passed, the files it changed, the last answer.
pub fn mission_view(ctx: &Ctx, w: &Who, m: &Mission) -> anyhow::Result<Out> {
    use crate::missionreport::{self, Verdict};
    let (env, e) = w.employee().context("not an employee")?;
    let env = ctx.config.environment(env).context("no environment")?;
    let r = missionreport::report(env, &ctx.paths, Some(&ctx.db), &e.profile.slug, &m.id)?;
    let mut t = format!("📌 **{}** · {}\n", line_of(&m.title, 120), w.name());
    t.push_str(match r.verdict {
        Verdict::Passed => crate::tr!("✅ RoVibe's checks passed."),
        Verdict::Failing => crate::tr!("❌ RoVibe's checks do not all pass."),
        Verdict::Unchecked => crate::tr!("➖ Nothing was checked."),
    });
    let changed: Vec<_> = r.files.iter().filter(|f| f.status != "unchanged").collect();
    if !changed.is_empty() {
        t.push_str(&crate::tr!("\nFiles changed: {n}", n = changed.len()));
        for f in changed.iter().take(12) {
            t.push_str(&format!("\n- `{}` +{} −{}", f.rel, f.added, f.removed));
        }
        if changed.len() > 12 {
            t.push('\n');
            t.push_str(&crate::tr!("… and {n} more", n = changed.len() - 12));
        }
    }
    if let Some(a) = &r.last_answer {
        let left = ROOM.saturating_sub(t.chars().count() + 4);
        t.push_str(&format!("\n\n{}", cut(a.trim(), left)));
    }
    let picture = r
        .images
        .last()
        .filter(|p| std::fs::metadata(p).is_ok_and(|m| m.len() <= MAX_PICTURE));
    Ok(Out {
        text: t,
        rows: if m.state == "open" {
            vec![mission_buttons(&w.key(), &m.id, true)]
        } else {
            vec![]
        },
        file: picture.and_then(|p| {
            Some((
                p.file_name()?.to_string_lossy().into_owned(),
                std::fs::read(p).ok()?,
            ))
        }),
    })
}

// ---------------------------------------------------------------------------------------------
// Games

/// The game an employee's next session is about when the owner names none: the one they were on, else
/// their only game, else the only game there is.
pub fn usual_game(ctx: &Ctx, w: &Who) -> anyhow::Result<Game> {
    let (env, e) = w.employee().context("not an employee")?;
    let games: Vec<Game> = games::list_active(&ctx.db, Some(env))?
        .into_iter()
        .filter(|g| team::works_on(&e.profile, Some(&g.slug)))
        .collect();
    let last = w.session().and_then(|a| a.game_id);
    if let Some(g) = games.iter().find(|g| Some(g.id) == last) {
        return Ok(g.clone());
    }
    match games.as_slice() {
        [g] => Ok(g.clone()),
        [] => anyhow::bail!(
            "{}",
            crate::tr!("{name} has no game to work on.", name = w.name())
        ),
        l => anyhow::bail!(
            "{}",
            crate::tr!(
                "On which game? {name} works on {games}: fill the game option.",
                name = w.name(),
                games = l
                    .iter()
                    .map(|g| g.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        ),
    }
}

pub fn games_view(ctx: &Ctx) -> anyhow::Result<Out> {
    let games = games::list_active(&ctx.db, None)?;
    if games.is_empty() {
        return Ok(crate::tr!("No game yet: add one in RoVibe.").into());
    }
    let all = agents::list(&ctx.db, false, None)?;
    let mut lines = vec![];
    for g in &games {
        let busy: Vec<String> = all
            .iter()
            .filter(|a| a.game_id == Some(g.id) && a.is_active())
            .map(|a| of_agent(ctx, a.clone()).name().to_string())
            .collect();
        let mut l = format!("🎮 **{}**", g.name);
        if let Some(p) = g.place_id {
            l.push_str(&format!(" · <https://www.roblox.com/games/{p}>"));
        }
        if !busy.is_empty() {
            l.push_str(" · 🔄 ");
            l.push_str(&busy.join(", "));
        }
        let open = crate::feedback::counts(&ctx.db, Some(g.id)).map_or(0, |c| c.new);
        if open > 0 {
            l.push_str(&crate::tr!(" · 💬 {n} new feedback", n = open));
        }
        lines.push(l);
    }
    Ok(lines.join("\n").into())
}

fn percent(r: &crate::live::Retention) -> String {
    r.rate
        .map(|x| format!("{:.0} %", x * 100.0))
        .unwrap_or_else(|| "—".into())
}

/// `/stats`: the live numbers, or what Roblox shows everyone when the game sends none.
pub fn stats_view(ctx: &Ctx, g: &Game) -> anyhow::Result<Out> {
    use crate::live;
    let t = now();
    let stale = live::poll_state(&ctx.db, g.id)?.is_none_or(|p| t - p.polled_at > 30);
    if stale && g.universe_id.is_some() {
        let _ = live::poll_games(&ctx.db, &ctx.paths, std::slice::from_ref(g), false);
    }
    let s = live::snapshot(&ctx.db, g.id, now())?;
    let mut l = vec![format!("📊 **{}**", g.name)];
    if s.since.is_some() {
        l.push(crate::tr!(
            "Online now: **{n}** ({servers} servers), peak today {peak}",
            n = s.online,
            servers = s.servers,
            peak = s.peak_today
        ));
        l.push(crate::tr!(
            "Players today: **{n}**, {new} new",
            n = s.players_today,
            new = s.new_today
        ));
        l.push(crate::tr!(
            "Average session: {time}",
            time = live::duration(s.avg_session_s)
        ));
        l.push(crate::tr!(
            "Players who came back: {d1} the next day, {d7} after 7 days",
            d1 = percent(&s.d1),
            d7 = percent(&s.d7)
        ));
        if let Some(b) = s.last_batch.filter(|b| now() as f64 - b > 120.0) {
            l.push(crate::tr!(
                "-# Last news from the game's servers: {when}",
                when = format!("<t:{}:R>", b as i64)
            ));
        }
        return Ok(l.join("\n").into());
    }
    let u = g.universe_id.with_context(|| {
        crate::tr!(
            "{game} has no Roblox ids in RoVibe: no numbers to show.",
            game = g.name
        )
    })?;
    let v = crate::places::public_numbers(u)?;
    let n = |k: &str| v[k].as_i64().unwrap_or(0);
    l.push(crate::tr!(
        "Online now: **{n}** · {visits} visits · {favorites} favourites",
        n = n("playing"),
        visits = n("visits"),
        favorites = n("favorites")
    ));
    if let Some(p) = v["liked_percent"].as_i64() {
        l.push(crate::tr!("Liked by {p} % of voters", p));
    }
    l.push(
        crate::tr!("-# Public numbers from Roblox: the game sends no live stats to RoVibe yet.")
            .into(),
    );
    Ok(l.join("\n").into())
}

pub fn feedback_view(ctx: &Ctx, g: &Game) -> anyhow::Result<Out> {
    let list = crate::feedback::list(
        &ctx.db,
        &crate::feedback::Filter {
            game_id: Some(g.id),
            status: Some("open".into()),
            kind: None,
            limit: 8,
        },
    )?;
    if list.is_empty() {
        return Ok(crate::tr!("No unanswered feedback on {game}.", game = g.name).into());
    }
    let counts = crate::feedback::counts(&ctx.db, Some(g.id))?;
    let mut t = crate::tr!(
        "💬 **{game}**: {n} unanswered",
        game = g.name,
        n = counts.open
    );
    for f in &list {
        let icon = match f.kind.as_str() {
            "bug" => "🐞",
            "suggestion" => "💡",
            "praise" => "❤️",
            _ => "💬",
        };
        t.push_str(&format!(
            "\n{icon} **{}** <t:{}:R>\n> {}",
            f.name.clone().unwrap_or_else(|| f.user_id.to_string()),
            f.t as i64,
            line_of(&f.text, 180)
        ));
    }
    Ok(t.into())
}

/// `/today`: the day in a few lines.
pub fn today_view(ctx: &Ctx) -> anyhow::Result<Out> {
    let d = crate::today::digest(
        &ctx.db,
        &ctx.paths,
        ctx.config.default_environment(),
        crate::live::day_start(now()),
    )?;
    let mut t = String::new();
    let counts: Vec<String> = d
        .counts
        .iter()
        .filter(|c| c.1 > 0)
        .map(|(k, n)| format!("{} : **{n}**", crate::i18n::tr(k)))
        .collect();
    if counts.is_empty() && d.people.is_empty() && d.lines.is_empty() {
        return Ok(crate::tr!("Nothing yet today.").into());
    }
    t.push_str(&counts.join(" · "));
    for p in d.people.iter().take(12) {
        t.push_str(&format!(
            "\n👤 **{}** · {}",
            p.name,
            crate::usage::short(&p.usage)
        ));
    }
    if !d.lines.is_empty() {
        t.push('\n');
    }
    for l in d.lines.iter().take(12) {
        let mut line = format!(
            "\n<t:{}:t> {} {}",
            l.at,
            l.who
                .clone()
                .unwrap_or_else(|| crate::tr!("You").to_string()),
            crate::i18n::tr(l.what)
        );
        if let Some(g) = &l.game {
            line.push_str(&format!(" · {g}"));
        }
        if !l.detail.is_empty() {
            line.push_str(&format!(" — {}", line_of(&l.detail, 80)));
        }
        t.push_str(&line);
    }
    Ok(t.into())
}

/// `/report`: the newest report of a day of work, which counts as read.
pub fn report_view(ctx: &Ctx, w: &Who) -> anyhow::Result<Out> {
    let (env, e) = w.employee().with_context(|| {
        crate::tr!(
            "{name} is not an employee: only employees have reports.",
            name = w.name()
        )
    })?;
    let env = ctx.config.environment(env).context("no environment")?;
    let slug = &e.profile.slug;
    let Some(r) = team::reports(env, slug)?.into_iter().next() else {
        return Ok(crate::tr!(
            "No report from {name} yet: it is written after a day of work.",
            name = w.name()
        )
        .into());
    };
    let body = team::read_report(env, slug, &r.file)?;
    let _ = team::mark_report_read(env, slug, &r.file, true);
    Ok(format!(
        "📄 **{}** · {}\n\n{}",
        w.name(),
        crate::seance::day_label(&r.day, crate::i18n::language()),
        cut(body.trim(), 9000)
    )
    .into())
}

pub fn help_view() -> Out {
    crate::tr!("**RoVibe** — write what you want and the orchestrator answers: it runs your agents for you. To talk to one agent yourself:\n- `/agents` shows everyone; pick one to read, write or stop\n- `/talk` sends your next messages straight to one agent (`/talk` alone: back to the orchestrator)\n- **reply** to an agent's message to answer that agent\n- `/send` one message · `/read` their last message · `/screen` what they see in Studio\n\n**Work**: `/mission` give one · `/missions` accept or send back · `/resolve` · `/stop` · `/model`\n**Games**: `/games` · `/publish` · `/stats` · `/feedback`\n**The day**: `/today` · `/report`\n**Orchestrator**: `/ask` · `/stop` · `/new` · `/notify` what you are told when an agent finishes\n\nPictures and files sent with a message reach the agent too.").into()
}

// ---------------------------------------------------------------------------------------------
// Answers to the owner's direct messages

/// A message of the owner an agent has not answered yet.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Follow {
    /// The session.
    pub agent: i64,
    /// Where the answer goes.
    pub channel: String,
    /// Milliseconds: an answer written before is an older turn's.
    pub since: i64,
    /// The question already passed on, while they wait.
    pub told: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Not yet.
    Wait,
    /// The turn is over: their answer is ready.
    Answer,
    /// They need something from the owner.
    Question(String),
    Failed(String),
    /// Stopped: no answer will come.
    Over,
}

/// Where a follow stands. `queued`: the message still waits for the end of a turn; `answered`: when the last
/// answer was written, in milliseconds; `at`: the time just before `a` was read.
pub fn follow_step(
    f: &mut Follow,
    a: &Agent,
    queued: bool,
    answered: Option<i64>,
    at: i64,
) -> Step {
    if queued || a.state == "working" {
        f.since = at;
        f.told = None;
        return Step::Wait;
    }
    match a.state.as_str() {
        "waiting" | "blocked" => {
            let q = a.waiting_for.clone().unwrap_or_default();
            if f.told.as_deref() == Some(q.as_str()) {
                return Step::Wait;
            }
            f.told = Some(q.clone());
            Step::Question(q)
        }
        "failed" => Step::Failed(a.last_message.clone().unwrap_or_default()),
        "stopped" => Step::Over,
        // The hook records the end of the turn, then the answer: wait for it, not forever.
        _ if answered.is_some_and(|t| t >= f.since) => Step::Answer,
        _ if at / 1000 - a.updated_at.unwrap_or(0) > 60 => Step::Answer,
        _ => Step::Wait,
    }
}

/// When an agent's last answer was written, in milliseconds.
pub fn answered_at(ctx: &Ctx, agent: i64) -> Option<i64> {
    let t = std::fs::metadata(agents::last_answer_file(&ctx.paths, agent))
        .and_then(|m| m.modified())
        .ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The message for a step worth telling, with the buttons to answer.
pub fn step_view(ctx: &Ctx, a: &Agent, s: &Step) -> Option<Out> {
    let w = of_agent(ctx, a.clone());
    let name = w.name();
    let text = match s {
        Step::Wait | Step::Over => return None,
        Step::Answer => {
            let t = agents::last_answer(&ctx.paths, a.id)
                .or_else(|| a.last_message.clone())
                .unwrap_or_else(|| crate::tr!("(finished without a word)").into());
            format!("**{name}**\n{}", cut(&t, 9000))
        }
        Step::Question(q) => crate::tr!(
            "✋ **{name}** waits for you: {what}",
            name,
            what = cut(q, 1500)
        ),
        Step::Failed(e) => crate::tr!(
            "❌ **{name}** stopped on an error: {e}",
            name,
            e = cut(e, 1000)
        ),
    };
    Some(Out {
        text,
        rows: agent_buttons(&w),
        file: None,
    })
}

/// What a finished, waiting or failed agent has to tell, when the orchestrator is not asked to.
pub fn event_view(ctx: &Ctx, a: &Agent) -> Option<Out> {
    let step = match a.state.as_str() {
        "done" => Step::Answer,
        "waiting" | "blocked" => Step::Question(a.waiting_for.clone().unwrap_or_default()),
        "failed" => Step::Failed(a.last_message.clone().unwrap_or_default()),
        _ => return None,
    };
    step_view(ctx, a, &step)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Environment;
    use serde_json::json;

    fn world() -> (tempfile::TempDir, Ctx) {
        let t = tempfile::tempdir().unwrap();
        let mut ctx = Ctx::open_with(crate::Paths::under(t.path())).unwrap();
        ctx.config.memory.git = false;
        ctx.config
            .add_environment(Environment::new(
                "main",
                t.path().join("games").to_str().unwrap(),
            ))
            .unwrap();
        for g in ["Boat Race", "Tower"] {
            games::add(
                &ctx.db,
                &ctx.config,
                games::NewGame {
                    name: g.into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let env = ctx.config.environments[0].clone();
        for (n, games) in [("Léa", vec!["boat-race".to_string()]), ("Tom", vec![])] {
            team::hire(
                &env,
                &team::Hire {
                    name: n.into(),
                    cli: "claude".into(),
                    games,
                    expectation: "Good work".into(),
                    ..Default::default()
                },
                "en",
                false,
            )
            .unwrap();
        }
        (t, ctx)
    }

    fn session(ctx: &Ctx, employee: Option<&str>, name: &str, state: &str) -> Agent {
        let g = games::get(&ctx.db, "boat-race").unwrap();
        let a = agents::create(
            &ctx.db,
            &agents::NewAgent {
                name: name.into(),
                game_id: Some(g.id),
                backend: "claude-bg".into(),
                session_id: Some(format!("s-{name}")),
                employee: employee.map(String::from),
                task: Some("Build the dock".into()),
                ..Default::default()
            },
            now(),
        )
        .unwrap();
        agents::update(
            &ctx.db,
            a.id,
            &agents::Change {
                state: Some(state.into()),
                waiting_for: Some((state == "waiting").then(|| "Which colour?".into())),
                last_message: Some(Some("Dock built".into())),
                ..Default::default()
            },
            now(),
        )
        .unwrap();
        agents::get(&ctx.db, a.id).unwrap()
    }

    #[test]
    fn a_screen_stays_one_block() {
        let t = screen_block(&format!("old{}\n```end\n\n", "x".repeat(1700)));
        assert!(t.starts_with("```\nx") && t.ends_with("~~~end\n```"), "{t}");
        assert!(t.chars().count() < 1700);
    }

    #[test]
    fn finds_people_by_name_and_key() {
        let (_t, ctx) = world();
        let old = session(&ctx, Some("lea"), "lea", "stopped");
        let new = session(&ctx, Some("lea"), "lea-2", "working");
        let alone = session(&ctx, None, "boat-race-1", "done");
        for t in ["lea", "léa", "Léa", "@Léa", "main/lea", "lea-2"] {
            let w = find(&ctx, t).unwrap();
            assert_eq!(w.key(), "main/lea", "{t}");
            assert_eq!(w.session().unwrap().id, new.id, "{t}");
        }
        assert!(old.id < new.id);
        assert_eq!(
            find(&ctx, &format!("#{}", alone.id)).unwrap().name(),
            "boat-race-1"
        );
        assert!(find(&ctx, "nobody").is_err());
        // The game of the next session: their last, their only one, or a question.
        let w = find(&ctx, "lea").unwrap();
        assert_eq!(usual_game(&ctx, &w).unwrap().slug, "boat-race");
        let e = usual_game(&ctx, &find(&ctx, "tom").unwrap()).unwrap_err();
        assert!(e.to_string().contains("Boat Race, Tower"), "{e}");
    }

    #[test]
    fn who_waits_comes_first() {
        let (_t, ctx) = world();
        session(&ctx, None, "boat-race-1", "working");
        session(&ctx, Some("tom"), "tom", "waiting");
        let o = agents_view(&ctx, None).unwrap();
        let lines: Vec<&str> = o.text.lines().collect();
        assert!(lines[0].starts_with("✋ **Tom**"), "{}", o.text);
        assert!(lines[0].contains("Which colour?"));
        assert!(lines[1].starts_with("🔄 **boat-race-1**"), "{}", o.text);
        assert!(lines[2].starts_with("☕ **Léa**"), "{}", o.text);
        let menu = &o.rows[0]["components"][0];
        assert_eq!(menu["options"][0]["value"], "main/tom");
        // One game's team: Léa lists it, Tom works on every game.
        let g = games::get(&ctx.db, "tower").unwrap();
        let o = agents_view(&ctx, Some(&g)).unwrap();
        assert!(!o.text.contains("Léa") && o.text.contains("Tom"));
    }

    #[test]
    fn reads_the_last_message_and_the_conversation() {
        let (t, ctx) = world();
        let a = session(&ctx, Some("lea"), "lea", "done");
        agents::save_last_answer(&ctx.paths, a.id, "The dock is ready.\nIt has two lamps.");
        let w = find(&ctx, "lea").unwrap();
        let o = read_view(&ctx, &w, 1);
        assert!(o.text.contains("It has two lamps."), "{}", o.text);
        let tr = t.path().join("t.jsonl");
        let l = |role: &str, text: &str| {
            json!({ "type": role, "message": { "content": text } }).to_string()
        };
        std::fs::write(
            &tr,
            [
                l("user", "Build a dock"),
                l("assistant", "I start"),
                l("assistant", "Done"),
            ]
            .join("\n"),
        )
        .unwrap();
        agents::save_transcript_path(&ctx.paths, a.id, tr.to_str().unwrap());
        let o = read_view(&ctx, &w, 5);
        assert!(o.text.contains("**You**\nBuild a dock"), "{}", o.text);
        assert!(o.text.contains("**Léa**\nI start"), "{}", o.text);
        // While they work: what they said last on the way.
        agents::update(&ctx.db, a.id, &agents::Change::state("working"), now()).unwrap();
        let w = find(&ctx, "lea").unwrap();
        assert_eq!(last_words(&ctx, &w).as_deref(), Some("Done"));
        // Their buttons fit Discord's limits and name them.
        let id = agent_buttons(&w)[0]["components"][0]["custom_id"].clone();
        assert_eq!(id, "ag:say:main/lea");
    }

    #[test]
    fn missions_open_and_close() {
        let (_t, ctx) = world();
        let env = &ctx.config.environments[0];
        assert!(missions_view(&ctx, None).unwrap().rows.is_empty());
        let m = team::create_mission(
            env,
            "lea",
            &team::NewMission {
                instruction: "Paint the boats".into(),
                game: Some("boat-race".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let o = missions_view(&ctx, None).unwrap();
        assert!(o.text.contains("**Paint the boats** · Léa · Boat Race"));
        let id = o.rows[0]["components"][0]["options"][0]["value"]
            .as_str()
            .unwrap()
            .to_string();
        let (w, found) = find_mission(&ctx, &id).unwrap();
        assert_eq!(found.id, m.id);
        let v = mission_view(&ctx, &w, &found).unwrap();
        assert!(v.text.contains("Nothing was checked"), "{}", v.text);
        assert_eq!(v.rows.len(), 1);
    }

    #[test]
    fn an_answer_is_the_one_to_the_message_sent() {
        let (_t, ctx) = world();
        let mut a = session(&ctx, Some("lea"), "lea", "working");
        a.updated_at = Some(1_000);
        let mut f = Follow {
            agent: a.id,
            since: 999_000,
            ..Default::default()
        };
        // Queued behind the current turn, whose answer is not for this message.
        a.state = "done".into();
        assert_eq!(
            follow_step(&mut f, &a, true, Some(1_000_100), 1_000_200),
            Step::Wait
        );
        assert_eq!(
            follow_step(&mut f, &a, false, Some(1_000_100), 1_000_300),
            Step::Wait
        );
        a.state = "working".into();
        assert_eq!(follow_step(&mut f, &a, false, None, 1_001_000), Step::Wait);
        // A question on the way is told once.
        a.state = "waiting".into();
        a.waiting_for = Some("Blue or red?".into());
        assert_eq!(
            follow_step(&mut f, &a, false, None, 1_002_000),
            Step::Question("Blue or red?".into())
        );
        assert_eq!(follow_step(&mut f, &a, false, None, 1_003_000), Step::Wait);
        a.state = "done".into();
        assert_eq!(
            follow_step(&mut f, &a, false, Some(1_004_000), 1_004_100),
            Step::Answer
        );
        a.state = "failed".into();
        assert!(matches!(
            follow_step(&mut f, &a, false, None, 1_004_100),
            Step::Failed(_)
        ));
        a.state = "stopped".into();
        assert_eq!(follow_step(&mut f, &a, false, None, 1_004_100), Step::Over);
    }
}

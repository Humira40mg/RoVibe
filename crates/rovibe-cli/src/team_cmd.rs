//! `rovibe team …`: the employees (team.rs) and their coffee breaks (coffee.rs).

use clap::Subcommand;
use rovibe_core::config::Environment;
use rovibe_core::team::{self, Hire, NewMission, ProfileUpdate};
use rovibe_core::util::display_path;
use rovibe_core::{Ctx, coffee, journal, memory, seance, teamtalk};
use serde_json::json;

use crate::print_json;

fn rovibe_exe() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("rovibe"))
}

#[derive(Subcommand)]
pub enum TeamCmd {
    /// Hire an employee: an agent that lasts, learns your ways and reports to you.
    Hire {
        /// Their name.
        name: String,
        /// What you expect from them, in your words (they read it at every session).
        #[arg(long)]
        expect: String,
        /// Agent CLI: claude (default), codex, opencode, agy (Antigravity), or a profile of [agents.clis].
        #[arg(long)]
        cli: Option<String>,
        /// Claude model (`opus`, `sonnet`, `haiku`, a full name) or `auto` (the default: RoVibe picks it
        /// from the specialty).
        #[arg(long)]
        model: Option<String>,
        /// Effort: low, medium, high, xhigh, or auto.
        #[arg(long)]
        effort: Option<String>,
        /// What they focus on (default: everything).
        #[arg(long)]
        specialty: Option<String>,
        /// A character trait (repeat for several).
        #[arg(long = "trait")]
        traits: Vec<String>,
        /// A game they work on (repeat; default: every game).
        #[arg(long = "game")]
        games: Vec<String>,
        /// A right (repeat): studio, assets (their tools without asking), publish, cloud (refused without).
        #[arg(long = "right")]
        rights: Vec<String>,
        /// auto (lessons go into their playbook at once, the default) or ask (they wait for your yes).
        #[arg(long)]
        learning: Option<String>,
        /// Clone an employee: start with their playbook, memory and notes, and work like them (CLI,
        /// model, specialty, character, games, books, learning) unless the options above say otherwise.
        /// Their reports, missions and archives stay theirs; publish and cloud rights are not copied.
        #[arg(long = "from", value_name = "EMPLOYEE")]
        from: Option<String>,
        #[arg(long)]
        env: Option<String>,
    },
    /// Hire the video editor RoVibe comes with (they film the games and cut their presentation videos), in
    /// each environment that has games. The window does it at start; done once, and not when someone on the
    /// team already has that job.
    VideoEditor,
    /// The team (with --all, those who left too).
    List {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// One employee: profile, playbook, reports, missions.
    Show {
        employee: String,
        #[arg(long)]
        env: Option<String>,
    },
    /// Change a profile.
    Edit {
        employee: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        expect: Option<String>,
        #[arg(long)]
        cli: Option<String>,
        /// `auto` or empty: RoVibe's pick from the specialty.
        #[arg(long)]
        model: Option<String>,
        /// low, medium, high, xhigh; `auto` or empty: RoVibe's pick.
        #[arg(long)]
        effort: Option<String>,
        /// Empty to clear (does everything).
        #[arg(long)]
        specialty: Option<String>,
        /// Comma-separated; empty to clear.
        #[arg(long, value_delimiter = ',')]
        traits: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        games: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        rights: Option<Vec<String>>,
        #[arg(long)]
        learning: Option<String>,
        #[arg(long)]
        env: Option<String>,
    },
    /// The model and effort an employee works with. With --now, a running session moves to them: its
    /// conversation is archived, its mission's handover note written, and a new session goes on from
    /// that note (the old conversation is not read again by the new model).
    Work {
        employee: String,
        /// `opus`, `sonnet`, `haiku`, a full name, or `auto` (RoVibe's pick from the specialty).
        #[arg(long)]
        model: Option<String>,
        /// low, medium, high, xhigh, or auto.
        #[arg(long)]
        effort: Option<String>,
        /// Move their running session now (otherwise: from their next session).
        #[arg(long)]
        now: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// An employee leaves (their folder moves to _equipe/.anciens; nothing is deleted).
    Fire {
        employee: String,
        #[arg(long)]
        env: Option<String>,
    },
    /// Show an employee's look in the office, or give them new clothes and hair at random.
    Look {
        employee: String,
        /// Draw a new look at random.
        #[arg(long)]
        new: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// A former employee comes back, with everything they learned.
    Rehire {
        employee: String,
        #[arg(long)]
        env: Option<String>,
    },
    /// The playbook (CARNET.md): show it, or add, fix, remove, accept a lesson.
    Carnet {
        employee: String,
        /// Add a lesson.
        #[arg(long, conflicts_with_all = ["edit", "remove", "accept", "forget", "unforget"])]
        add: Option<String>,
        /// Fix a lesson (its id, e.g. c3) with --text.
        #[arg(long, requires = "text")]
        edit: Option<String>,
        #[arg(long)]
        text: Option<String>,
        /// Remove a lesson (its id).
        #[arg(long)]
        remove: Option<String>,
        /// Accept a proposed lesson (learning: ask).
        #[arg(long)]
        accept: Option<String>,
        /// Remove a lesson for good (its id): it goes to OUBLIS.md and is never learned again.
        #[arg(long)]
        forget: Option<String>,
        /// Allow a forgotten lesson again (its text): back in the playbook.
        #[arg(long)]
        unforget: Option<String>,
        /// List the forgotten lessons.
        #[arg(long)]
        forgotten: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// Reports of their days of work, newest first. With a file, print it and mark it read.
    Reports {
        employee: String,
        file: Option<String>,
        #[arg(long)]
        unread: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// Missions: list them, or give a new one.
    Missions {
        employee: String,
        /// A new mission: what to do.
        #[arg(long)]
        new: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        game: Option<String>,
        /// When it is done.
        #[arg(long)]
        done_when: Option<String>,
        /// Checks it must pass (types, lint, format, build, playtest, views). Default: `[checks] default`.
        #[arg(long = "check", value_delimiter = ',')]
        checks: Vec<String>,
        /// Set a mission's state: <id>=open|done|dropped.
        #[arg(long)]
        set: Option<String>,
        #[arg(long)]
        env: Option<String>,
    },
    /// A mission's report: what changed (with diffs), what the checks found, the screenshots. Accept it
    /// with `missions <employee> --set <id>=done`.
    Report {
        employee: String,
        mission: String,
        /// Put every file the agents changed back as it was before the mission.
        #[arg(long)]
        undo: bool,
        /// Send the mission back with this note (it opens again).
        #[arg(long)]
        send_back: Option<String>,
        #[arg(long)]
        env: Option<String>,
    },
    /// Resolve the conversation of an employee who waits for you when you have nothing more to say:
    /// it is archived (its mission stays open, with its handover note), the session stops and they go
    /// on their coffee break now. A message later resumes the conversation.
    Resolve {
        employee: String,
        #[arg(long)]
        env: Option<String>,
    },
    /// Coffee break: a small model reads the employee's latest sessions, writes the report of the day and
    /// updates their playbook and the game memory. Without an employee: everyone.
    PauseCafe {
        employee: Option<String>,
        /// Only what is due ([memory] report_after_min, coffee_after_sessions, coffee_min_hours).
        #[arg(long)]
        due: bool,
        /// Only the report of the day.
        #[arg(long, conflicts_with = "due")]
        report: bool,
        /// Show the command and the instructions, run nothing.
        #[arg(long)]
        dry_run: bool,
        /// Print nothing (started by RoVibe at the end of a session).
        #[arg(long)]
        quiet: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// What employees wrote to each other, latest last.
    Messages {
        /// Only those from or to this employee.
        employee: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        env: Option<String>,
    },
    /// Hand employees the messages of their colleagues that wait for them, waking those on a break
    /// (hooks and the window run it).
    Deliver {
        /// Let the turn that just ended settle first, and wait for its checks.
        #[arg(long)]
        settle: bool,
    },
    /// Claude Code hook (PostToolUse): colleagues' messages for an employee at work.
    #[command(hide = true)]
    Inbox {
        #[arg(long)]
        agent: i64,
    },
    /// Your preferences page (every employee reads it): where it is.
    Preferences {
        #[arg(long)]
        env: Option<String>,
    },
}

fn env_of<'a>(ctx: &'a Ctx, env: Option<&str>) -> anyhow::Result<&'a Environment> {
    memory::environment(&ctx.config, env)
}

fn lang(ctx: &Ctx) -> String {
    ctx.config.ui.language.clone()
}

fn print_change(c: &team::PlaybookChange, json: bool) -> anyhow::Result<()> {
    if json {
        return print_json(c);
    }
    println!(
        "{} {}{}  ({} lesson(s){})",
        c.bullet.id,
        c.bullet.text,
        if c.bullet.proposed {
            "  [waits for your yes]"
        } else {
            ""
        },
        c.count,
        if c.over_limit {
            ", over the limit: the weekly tidy condenses it"
        } else {
            ""
        }
    );
    Ok(())
}

/// The `team inbox` hook: it runs after every tool call, and never fails it.
fn inbox(agent: i64) -> anyhow::Result<()> {
    let mut input = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut input)?;
    let v: serde_json::Value = serde_json::from_str(&input)?;
    // A sub-agent's tool call: the message is for the employee, not for their intern.
    if v["agent_id"].is_string() {
        return Ok(());
    }
    let ctx = Ctx::open()?;
    let a = rovibe_core::agents::get(&ctx.db, agent)?;
    let Some(env) = a
        .game
        .as_deref()
        .and_then(|g| rovibe_core::games::get(&ctx.db, g).ok())
        .and_then(|g| ctx.config.environment(&g.environment))
    else {
        return Ok(());
    };
    if let Some(t) = teamtalk::take_inline(&ctx.db, env, &a, "turn")? {
        println!(
            "{}",
            json!({ "hookSpecificOutput": { "hookEventName": "PostToolUse", "additionalContext": t } })
        );
    }
    Ok(())
}

pub fn team_cmd(c: TeamCmd, json: bool) -> anyhow::Result<()> {
    if let TeamCmd::Inbox { agent } = c {
        if let Err(e) = inbox(agent) {
            eprintln!("rovibe team inbox: {e:#}");
        }
        return Ok(());
    }
    let ctx = Ctx::open()?;
    let git = ctx.config.memory.git;
    let max = ctx.config.memory.carnet_max;
    match c {
        TeamCmd::Hire {
            name,
            expect,
            cli,
            model,
            effort,
            specialty,
            traits,
            games,
            rights,
            learning,
            from,
            env,
        } => {
            let e = env_of(&ctx, env.as_deref())?;
            for g in &games {
                rovibe_core::games::get(&ctx.db, g)?;
            }
            let mut h = match &from {
                Some(f) => Hire::like(&team::get(e, f)?.profile),
                None => Hire {
                    cli: "claude".into(),
                    ..Hire::default()
                },
            };
            h.name = name;
            h.expectation = expect;
            if let Some(c) = cli {
                h.cli = c;
            }
            if model.is_some() {
                h.model = model;
            }
            if effort.is_some() {
                h.effort = effort;
            }
            if specialty.is_some() {
                h.specialty = specialty;
            }
            if !traits.is_empty() {
                h.traits = traits;
            }
            if !games.is_empty() {
                h.games = games;
            }
            if !rights.is_empty() {
                h.rights = rights;
            }
            if learning.is_some() {
                h.learning = learning;
            }
            let emp = team::hire(e, &h, &lang(&ctx), git)?;
            journal::log(
                &ctx.db,
                "user",
                None,
                "team.hire",
                &json!({ "employee": emp.profile.slug, "cloned_from": emp.profile.cloned_from }),
            )?;
            if json {
                return print_json(&emp);
            }
            if let Some(f) = &emp.profile.cloned_from {
                println!(
                    "cloned from {f}: {} lesson(s) in their playbook, memory and notes copied",
                    emp.playbook
                );
            }
            println!(
                "{} hired ({}): start them with `rovibe agent start --game <game> --employee {}`",
                emp.profile.name,
                display_path(&emp.dir),
                emp.profile.slug
            );
            Ok(())
        }
        TeamCmd::VideoEditor => {
            let mut hired = vec![];
            let mut notes = vec![];
            for e in &ctx.config.environments {
                let games = rovibe_core::games::list_active(&ctx.db, Some(&e.name))?;
                if games.is_empty() {
                    continue;
                }
                // An environment on a disk that is not there waits for the next time.
                match team::ensure_video_editor(e, &lang(&ctx), git) {
                    Ok(Some(emp)) => {
                        journal::log(
                            &ctx.db,
                            "rovibe",
                            None,
                            "team.hire",
                            &json!({ "employee": emp.profile.slug, "environment": e.name }),
                        )?;
                        hired.push(json!({
                            "environment": e.name,
                            "slug": emp.profile.slug,
                            "name": emp.profile.name,
                        }));
                    }
                    Ok(None) => {}
                    Err(x) => notes.push(format!("{x:#}")),
                }
            }
            if json {
                return print_json(&json!({ "hired": hired, "notes": notes }));
            }
            if hired.is_empty() {
                println!("nobody to hire");
            }
            for h in &hired {
                println!(
                    "{} joined the team of « {} »: video editor",
                    h["name"].as_str().unwrap_or_default(),
                    h["environment"].as_str().unwrap_or_default()
                );
            }
            for n in notes {
                println!("  note: {n}");
            }
            Ok(())
        }
        TeamCmd::List { all, env } => {
            let l = team::list(env_of(&ctx, env.as_deref())?, all)?;
            if json {
                return print_json(&l);
            }
            if l.is_empty() {
                println!("nobody yet: `rovibe team hire <name> --expect \"…\"`");
            }
            for e in l {
                println!(
                    "{:<14} {:<16} {:<8} {} lesson(s), {} unread report(s){}",
                    e.profile.slug,
                    e.profile.name,
                    e.profile.cli,
                    e.playbook,
                    e.unread_reports,
                    if e.former { "  (left)" } else { "" }
                );
            }
            Ok(())
        }
        TeamCmd::Show { employee, env } => {
            let e = env_of(&ctx, env.as_deref())?;
            let emp = team::get(e, &employee)?;
            let bullets = team::playbook(e, &employee).unwrap_or_default();
            let reports = team::reports(e, &employee)?;
            let missions = team::missions(e, &employee)?;
            if json {
                return print_json(&json!({
                    "employee": emp, "playbook": bullets, "reports": reports, "missions": missions,
                    "coffee": coffee::state(&emp.dir),
                }));
            }
            let p = &emp.profile;
            println!(
                "{} ({}){}",
                p.name,
                p.slug,
                if emp.former { ", left the team" } else { "" }
            );
            println!("  folder     {}", display_path(&emp.dir));
            println!(
                "  cli        {}{}{}{}",
                p.cli,
                emp.work
                    .model
                    .as_ref()
                    .map(|m| format!(" ({m}"))
                    .unwrap_or_default(),
                emp.work
                    .effort
                    .as_ref()
                    .map(|e| format!(", {e}"))
                    .unwrap_or_default(),
                match (&emp.work.model, emp.work.auto) {
                    (Some(_), true) => ", RoVibe's pick)",
                    (Some(_), false) => ")",
                    _ => "",
                }
            );
            println!(
                "  specialty  {}",
                p.specialty.as_deref().unwrap_or("everything")
            );
            if !p.traits.is_empty() {
                println!("  character  {}", p.traits.join(", "));
            }
            if let Some(f) = &p.cloned_from {
                println!("  clone of   {f}");
            }
            println!(
                "  games      {}",
                if p.games.is_empty() {
                    "all".into()
                } else {
                    p.games.join(", ")
                }
            );
            println!("  learning   {}", p.learning);
            println!("  expects    {}", p.expectation);
            println!("\nPlaybook:");
            for b in &bullets {
                println!(
                    "  {:<4} {}{}  (+{} -{})",
                    b.id,
                    b.text,
                    if b.proposed {
                        "  [waits for your yes]"
                    } else {
                        ""
                    },
                    b.useful,
                    b.harmful
                );
            }
            println!(
                "\nReports: {} ({} unread)",
                reports.len(),
                emp.unread_reports
            );
            for r in reports.iter().take(5) {
                println!(
                    "  {} {}{}",
                    r.file,
                    r.title,
                    if r.read { "" } else { "  •" }
                );
            }
            if !missions.is_empty() {
                println!("\nMissions:");
                for m in missions.iter().take(5) {
                    println!("  {} [{}] {}", m.id, m.state, m.title);
                }
            }
            Ok(())
        }
        TeamCmd::Edit {
            employee,
            name,
            expect,
            cli,
            model,
            effort,
            specialty,
            traits,
            games,
            rights,
            learning,
            env,
        } => {
            let clean = |v: Option<Vec<String>>| {
                v.map(|v| {
                    v.into_iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
            };
            let emp = team::update_profile(
                env_of(&ctx, env.as_deref())?,
                &employee,
                &ProfileUpdate {
                    name,
                    cli,
                    model,
                    effort,
                    specialty,
                    traits: clean(traits),
                    games: clean(games),
                    rights: clean(rights),
                    learning,
                    expectation: expect,
                    books_off: None,
                },
                git,
            )?;
            if json {
                return print_json(&emp);
            }
            println!("{} updated", emp.profile.name);
            Ok(())
        }
        TeamCmd::Resolve { employee, env } => {
            let e = env_of(&ctx, env.as_deref())?;
            let r = rovibe_core::agents::resolve_waiting(
                &ctx.db,
                &ctx.config,
                &ctx.paths,
                e,
                &employee,
                &rovibe_exe(),
            )?;
            if json {
                return print_json(&r);
            }
            println!(
                "« {} » resolved: {}",
                r.agent.name,
                if r.coffee {
                    "their coffee break started"
                } else {
                    "they are in the break room"
                }
            );
            Ok(())
        }
        TeamCmd::Work {
            employee,
            model,
            effort,
            now,
            env,
        } => {
            let e = env_of(&ctx, env.as_deref())?;
            let r = rovibe_core::agents::switch_work(
                &ctx.db,
                &ctx.config,
                &ctx.paths,
                e,
                &employee,
                model,
                effort,
                now,
                &rovibe_exe(),
            )?;
            journal::log(
                &ctx.db,
                "user",
                None,
                "team.work",
                &json!({ "employee": employee, "work": r.employee.work, "now": now }),
            )?;
            if json {
                return print_json(&r);
            }
            let w = &r.employee.work;
            println!(
                "{} works with {}{}{}",
                r.employee.profile.name,
                w.model.as_deref().unwrap_or("their CLI's default model"),
                w.effort
                    .as_ref()
                    .map(|e| format!(", effort {e}"))
                    .unwrap_or_default(),
                if w.auto { " (RoVibe's pick)" } else { "" }
            );
            match (&r.ended, &r.session) {
                (Some(old), Some(a)) => println!(
                    "session {old} ended; {} goes on from its handover note",
                    a.name
                ),
                _ => println!("from their next session"),
            }
            Ok(())
        }
        TeamCmd::Fire { employee, env } => {
            let emp = team::fire(env_of(&ctx, env.as_deref())?, &employee, git)?;
            journal::log(
                &ctx.db,
                "user",
                None,
                "team.fire",
                &json!({ "employee": employee }),
            )?;
            if json {
                return print_json(&emp);
            }
            println!(
                "{} left the team (kept in {})",
                emp.profile.name,
                display_path(&emp.dir)
            );
            Ok(())
        }
        TeamCmd::Look { employee, new, env } => {
            let emp = team::current(env_of(&ctx, env.as_deref())?, &employee)?;
            let look = if new {
                rovibe_core::look::reroll(&emp.dir)?
            } else {
                rovibe_core::look::get(&emp.dir)
            };
            if json {
                return print_json(&look);
            }
            println!(
                "{}: {}, {}, {}",
                emp.profile.name,
                look.top(),
                look.hairstyle(),
                look.extra()
            );
            Ok(())
        }
        TeamCmd::Rehire { employee, env } => {
            let emp = team::rehire(env_of(&ctx, env.as_deref())?, &employee, git)?;
            if json {
                return print_json(&emp);
            }
            println!("{} is back", emp.profile.name);
            Ok(())
        }
        TeamCmd::Carnet {
            employee,
            add,
            edit,
            text,
            remove,
            accept,
            forget,
            unforget,
            forgotten,
            env,
        } => {
            let e = env_of(&ctx, env.as_deref())?;
            if forgotten {
                let f = team::forgotten(e, &employee)?;
                if json {
                    return print_json(&f);
                }
                for x in f {
                    println!("{x}");
                }
                return Ok(());
            }
            let change = if let Some(t) = add {
                Some(team::playbook_add(e, &employee, &t, "user", git, max)?)
            } else if let Some(id) = edit {
                Some(team::playbook_edit(
                    e,
                    &employee,
                    &id,
                    text.as_deref().unwrap_or_default(),
                    git,
                    max,
                )?)
            } else if let Some(id) = remove {
                Some(team::playbook_remove(e, &employee, &id, git, max)?)
            } else if let Some(id) = accept {
                Some(team::playbook_accept(e, &employee, &id, git, max)?)
            } else if let Some(id) = forget {
                Some(team::playbook_forget(e, &employee, &id, git, max)?)
            } else if let Some(t) = unforget {
                Some(team::playbook_unforget(e, &employee, &t, git, max)?)
            } else {
                None
            };
            match change {
                Some(c) => print_change(&c, json),
                None => {
                    let b = team::playbook(e, &employee)?;
                    if json {
                        return print_json(&b);
                    }
                    for x in b {
                        println!(
                            "{:<4} {}{}",
                            x.id,
                            x.text,
                            if x.proposed {
                                "  [waits for your yes]"
                            } else {
                                ""
                            }
                        );
                    }
                    Ok(())
                }
            }
        }
        TeamCmd::Reports {
            employee,
            file,
            unread,
            env,
        } => {
            let e = env_of(&ctx, env.as_deref())?;
            if let Some(f) = file {
                let d = if employee == team::COMMON {
                    team::dir(e, team::COMMON)
                } else {
                    team::get(e, &employee)?.dir
                };
                let text = std::fs::read_to_string(d.join("rapports").join(&f))?;
                team::mark_report_read(e, &employee, &f, true)?;
                if json {
                    return print_json(&json!({ "file": f, "text": text }));
                }
                println!("{text}");
                return Ok(());
            }
            let l: Vec<_> = team::reports(e, &employee)?
                .into_iter()
                .filter(|r| !unread || !r.read)
                .collect();
            if json {
                return print_json(&l);
            }
            for r in l {
                println!("{}  {}{}", r.file, r.title, if r.read { "" } else { "  •" });
            }
            Ok(())
        }
        TeamCmd::Missions {
            employee,
            new,
            title,
            game,
            done_when,
            checks,
            set,
            env,
        } => {
            let e = env_of(&ctx, env.as_deref())?;
            if let Some(instruction) = new {
                let game = match game {
                    Some(g) => Some(rovibe_core::games::get(&ctx.db, &g)?.slug),
                    None => None,
                };
                let m = team::create_mission(
                    e,
                    &employee,
                    &NewMission {
                        title: title.unwrap_or_default(),
                        game,
                        instruction,
                        done_when,
                        checks: rovibe_core::checks::parse_list(&checks)?,
                    },
                    git,
                )?;
                if json {
                    return print_json(&m);
                }
                println!("mission {}", m.id);
                return Ok(());
            }
            if let Some(s) = set {
                let (id, state) = s
                    .split_once('=')
                    .ok_or_else(|| anyhow::anyhow!("--set <id>=open|done|dropped"))?;
                let m = team::set_mission_state(e, &employee, id, state, git)?;
                if json {
                    return print_json(&m);
                }
                println!("{} is {}", m.id, m.state);
                return Ok(());
            }
            let l = team::missions(e, &employee)?;
            if json {
                return print_json(&l);
            }
            for m in l {
                println!("{} [{}] {}", m.id, m.state, m.title);
            }
            Ok(())
        }
        TeamCmd::Report {
            employee,
            mission,
            undo,
            send_back,
            env,
        } => {
            use rovibe_core::missionreport as mr;
            let e = env_of(&ctx, env.as_deref())?;
            if undo {
                let files = mr::undo(&ctx.paths, &employee, &mission)?;
                journal::log(
                    &ctx.db,
                    "user",
                    None,
                    "team.mission_undo",
                    &json!({ "employee": employee, "mission": mission, "files": files }),
                )?;
                if json {
                    return print_json(&json!({ "undone": files }));
                }
                println!("{} file(s) put back as before the mission", files.len());
                return Ok(());
            }
            if let Some(note) = send_back {
                mr::send_back(e, &employee, &mission, &note, git)?;
                journal::log(
                    &ctx.db,
                    "user",
                    None,
                    "team.mission_send_back",
                    &json!({ "employee": employee, "mission": mission }),
                )?;
                if json {
                    return print_json(&json!({ "sent_back": mission }));
                }
                println!("{mission} is open again, with your note");
                return Ok(());
            }
            let r = mr::report(e, &ctx.paths, Some(&ctx.db), &employee, &mission)?;
            if json {
                return print_json(&json!({
                    "mission": r.mission,
                    "verdict": format!("{:?}", r.verdict).to_lowercase(),
                    "proofs": r.proofs,
                    "files": r.files.iter().map(|f| json!({
                        "file": f.rel, "status": f.status, "added": f.added, "removed": f.removed,
                    })).collect::<Vec<_>>(),
                    "images": r.images,
                    "undone_at": r.undone_at,
                }));
            }
            println!("{} [{}]", r.mission.title, r.mission.state);
            println!(
                "Checks: {}",
                match r.verdict {
                    mr::Verdict::Passed => "passed",
                    mr::Verdict::Failing => "failing",
                    mr::Verdict::Unchecked => "not checked",
                }
            );
            if r.undone_at.is_some() {
                println!("Undone: the files are back as before the mission.");
            }
            for f in &r.files {
                println!("\n{} ({}, +{} −{})", f.rel, f.status, f.added, f.removed);
                if !f.diff.is_empty() {
                    println!("{}", f.diff.trim_end());
                }
            }
            for i in &r.images {
                println!("screenshot: {}", display_path(i));
            }
            if let Some(a) = &r.last_answer {
                println!("\nLast answer:\n{a}");
            }
            Ok(())
        }
        TeamCmd::Messages {
            employee,
            limit,
            env,
        } => {
            let e = env_of(&ctx, env.as_deref())?;
            let l = teamtalk::list(&ctx.db, &e.name, employee.as_deref(), limit)?;
            if json {
                return print_json(&l);
            }
            if l.is_empty() {
                println!("no message between employees yet");
            }
            for m in l {
                println!(
                    "#{} {}  {} → {}{}\n{}",
                    m.id,
                    crate::fmt_time(m.created_at),
                    m.from_slug,
                    m.to_slug,
                    if m.delivered_at.is_none() {
                        "  (not read yet)"
                    } else {
                        ""
                    },
                    m.text
                );
                if let Some(a) = &m.answer {
                    println!(
                        "  {} → {}\n  {}",
                        m.to_slug,
                        m.from_slug,
                        a.replace('\n', "\n  ")
                    );
                }
                println!();
            }
            Ok(())
        }
        TeamCmd::Deliver { settle } => {
            let exe = rovibe_exe();
            if settle {
                std::thread::sleep(std::time::Duration::from_secs(3));
            }
            let mut notes = vec![];
            // The checks of a mission may hold the end of a turn for five minutes.
            for _ in 0..70 {
                if settle && rovibe_core::orchestrator::running_bot(&ctx.paths).is_none() {
                    // What the user wrote goes first.
                    rovibe_core::orchestrator::flush(&ctx.db, &ctx.config, &ctx.paths, &exe)?;
                }
                let (n, checking) = teamtalk::deliver_all(&ctx.db, &ctx.config, &ctx.paths, &exe)?;
                notes.extend(n);
                if !settle || !checking {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_secs(5));
            }
            if json {
                return print_json(&json!({ "delivered": notes }));
            }
            for n in notes {
                println!("{n}");
            }
            Ok(())
        }
        TeamCmd::Inbox { .. } => unreachable!("handled before the context opens"),
        TeamCmd::PauseCafe {
            employee,
            due,
            report,
            dry_run,
            quiet,
            env,
        } => {
            let e = env_of(&ctx, env.as_deref())?.clone();
            let who: Vec<team::Employee> = match &employee {
                Some(s) => vec![team::current(&e, s)?],
                None => team::list(&e, false)?,
            };
            let now = rovibe_core::util::now();
            let mut done = vec![];
            for emp in who {
                if due
                    && !coffee::due(&ctx.config, &e, &emp, now)
                    && !seance::due(&ctx.db, &ctx.config, &emp, now)
                {
                    continue;
                }
                if dry_run {
                    let p = coffee::plan(&ctx.config, &ctx.paths, &e, &emp, &rovibe_exe(), now)?;
                    if json {
                        done.push(json!(p));
                    } else {
                        println!(
                            "{} ({} sessions{}):",
                            emp.profile.name,
                            p.sessions.len(),
                            if p.tidy { ", weekly tidy" } else { "" }
                        );
                        println!("  {} {}", p.program, p.args[2..].join(" "));
                        println!("\n{}\n", p.args[1]);
                    }
                    continue;
                }
                match coffee::run(
                    &ctx.db,
                    &ctx.config,
                    &ctx.paths,
                    &e,
                    &emp.profile.slug,
                    &rovibe_exe(),
                    match (due, report) {
                        (true, _) => coffee::What::Due,
                        (_, true) => coffee::What::Report,
                        _ => coffee::What::Everything,
                    },
                ) {
                    Ok(o) => {
                        for f in &o.reports {
                            journal::log(
                                &ctx.db,
                                &format!("agent:{}", emp.profile.slug),
                                None,
                                "team.report",
                                &json!({ "employee": emp.profile.slug, "file": f }),
                            )?;
                            if !quiet && !json {
                                println!("{}: {}", emp.profile.name, display_path(f));
                            }
                        }
                        if !quiet && !json && !o.summary.is_empty() {
                            println!("{}: {}\n", emp.profile.name, o.summary);
                        }
                        done.push(json!(o));
                    }
                    Err(err) if employee.is_none() => {
                        if !quiet {
                            eprintln!("{}: {err:#}", emp.profile.name);
                        }
                    }
                    Err(err) => return Err(err),
                }
            }
            if json && !quiet {
                return print_json(&done);
            }
            if done.is_empty() && !quiet && !json {
                println!("no coffee break due");
            }
            Ok(())
        }
        TeamCmd::Preferences { env } => {
            let e = env_of(&ctx, env.as_deref())?;
            let f = team::ensure_preferences(e, &lang(&ctx))?;
            if json {
                return print_json(&json!({ "file": f }));
            }
            println!("{}", display_path(&f));
            Ok(())
        }
    }
}

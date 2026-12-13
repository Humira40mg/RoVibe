//! `rovibe stats …`: the Stats module in each game (instrumentation template, Live module updates),
//! annotations drawn on the live charts, API keys. The numbers themselves: `rovibe live …`.

use std::io::{BufRead, IsTerminal, Write};

use clap::Subcommand;
use rovibe_core::stats;
use rovibe_core::util::{display_path, now};
use rovibe_core::{Ctx, games, instrument, journal, secrets};
use serde_json::json;

use crate::print_json;

#[derive(Subcommand)]
pub enum StatsCmd {
    /// Mark a day on the charts (a publish, an update, an ad campaign, a new thumbnail).
    Annotate {
        #[arg(long)]
        game: String,
        /// YYYY-MM-DD (default: today).
        #[arg(long)]
        day: Option<String>,
        /// publish, update, ad_campaign, thumbnail or other.
        #[arg(long, default_value = "other")]
        kind: String,
        #[arg(long)]
        text: String,
        /// The memory note it is about.
        #[arg(long)]
        note: Option<String>,
    },
    /// Annotations of a game (yours, the agents', and the game's `update` memory notes).
    Annotations {
        #[arg(long)]
        game: String,
        #[arg(long, default_value_t = 90)]
        days: u32,
    },
    /// Remove an annotation by id.
    Unannotate { id: i64 },
    /// Add the RoVibe Stats module (analytics events) to a game's code, and the agents' skill.
    Instrument {
        #[arg(long, required_unless_present = "print")]
        game: Option<String>,
        /// Print the template files instead (to add them by hand).
        #[arg(long)]
        print: bool,
        #[arg(long, default_value = "luau")]
        language: String,
    },
    /// Bring every game's Live module (with LiveAuto and Feedback) up to this RoVibe's version and
    /// refresh the agents' rovibe-stats skill (the window does it by itself when
    /// `stats.update_live_module` is on). The game runs it from its next upload or publish.
    UpdateModule {
        /// Only this game.
        #[arg(long)]
        game: Option<String>,
    },
    /// API keys: set (read from stdin, never from the command line), show, rm.
    #[command(subcommand)]
    Key(KeyCmd),
    /// The old daily timer that fetched Roblox's analytics (no longer used): status, remove.
    #[command(subcommand)]
    Timer(TimerCmd),
}

#[derive(Subcommand)]
pub enum KeyCmd {
    /// Store a key, pasted on stdin (not echoed in a terminal).
    Set {
        #[arg(default_value = "analytics")]
        name: String,
    },
    /// Which keys exist and where they are kept (never the key itself).
    Show,
    Rm {
        #[arg(default_value = "analytics")]
        name: String,
    },
}

#[derive(Subcommand)]
pub enum TimerCmd {
    Remove,
    Status,
}

fn read_secret() -> anyhow::Result<String> {
    let stdin = std::io::stdin();
    let tty = stdin.is_terminal();
    let mut saved: Option<libc::termios> = None;
    if tty {
        eprint!("Paste the key, then Enter: ");
        let _ = std::io::stderr().flush();
        // SAFETY: plain termios calls on stdin's descriptor; the old state is restored below.
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut t) == 0 {
                saved = Some(t);
                t.c_lflag &= !libc::ECHO;
                libc::tcsetattr(0, libc::TCSANOW, &t);
            }
        }
    }
    let mut line = String::new();
    let r = stdin.lock().read_line(&mut line);
    if let Some(t) = saved {
        // SAFETY: restores the state read above.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, &t) };
        eprintln!();
    }
    r?;
    Ok(line.trim().to_string())
}

/// Today (UTC); `ROVIBE_TODAY=YYYY-MM-DD` pins it (tests, replaying a day).
fn today() -> String {
    std::env::var("ROVIBE_TODAY")
        .ok()
        .filter(|d| stats::parse_day(d).is_ok())
        .unwrap_or_else(|| stats::day_of(now()))
}

pub fn stats_cmd(c: StatsCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    match c {
        StatsCmd::Annotate {
            game,
            day,
            kind,
            text,
            note,
        } => {
            let g = games::get(&ctx.db, &game)?;
            let day = day.unwrap_or_else(today);
            let author = std::env::var("ROVIBE_AGENT_LABEL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "user".into());
            let id = stats::annotate(&ctx.db, g.id, &day, &kind, &text, note.as_deref(), &author)?;
            journal::log(
                &ctx.db,
                &author,
                Some(g.id),
                "stats.annotate",
                &json!({ "id": id, "day": day, "kind": kind }),
            )?;
            if json {
                return print_json(&json!({ "id": id }));
            }
            println!("annotation #{id} on {day}");
            Ok(())
        }
        StatsCmd::Annotations { game, days } => {
            let g = games::get(&ctx.db, &game)?;
            let a = stats::annotations(
                &ctx.db,
                &ctx.config,
                &g,
                &stats::add_days(&today(), -(days as i64))?,
            )?;
            if json {
                return print_json(&a);
            }
            for x in &a {
                println!(
                    "{} {:<11} {}{}{}",
                    x.day,
                    x.kind,
                    x.text,
                    x.note
                        .as_deref()
                        .map(|n| format!("  [[{n}]]"))
                        .unwrap_or_default(),
                    x.id.map(|i| format!("  #{i}")).unwrap_or_default()
                );
            }
            if a.is_empty() {
                println!("no annotation");
            }
            Ok(())
        }
        StatsCmd::Unannotate { id } => {
            let removed = stats::remove_annotation(&ctx.db, id)?;
            anyhow::ensure!(removed, "no annotation #{id}");
            if json {
                return print_json(&json!({ "removed": id }));
            }
            println!("removed #{id}");
            Ok(())
        }
        StatsCmd::Instrument {
            game,
            print,
            language,
        } => {
            if print {
                for (name, text) in instrument::template(&language) {
                    println!("==> {name} <==\n{text}");
                }
                return Ok(());
            }
            let g = games::get(&ctx.db, game.as_deref().unwrap_or_default())?;
            let r = instrument::install(&ctx.db, &ctx.config, &g)?;
            // RoVibe's own Live module, brought up to date when it is older.
            let live = instrument::update_live(&ctx.config, &g)?;
            journal::log(
                &ctx.db,
                "user",
                Some(g.id),
                "stats.instrument",
                &json!({ "module": r.module, "written": r.written, "live_updated": live }),
            )?;
            if json {
                let mut v = serde_json::to_value(&r)?;
                v["live_updated"] = serde_json::to_value(&live)?;
                return print_json(&v);
            }
            if let Some(u) = &live {
                println!(
                    "Live module v{} → v{} (live from the next upload or publish)",
                    u.from.map_or("?".into(), |v| v.to_string()),
                    u.to
                );
            }
            println!(
                "{} ({}) → {}",
                r.module,
                r.language,
                display_path(&r.folder)
            );
            for f in &r.written {
                println!("  wrote {}", display_path(f));
            }
            for f in &r.kept {
                println!("  kept  {} (already there)", display_path(f));
            }
            if let Some(n) = &r.note {
                println!("  memory note {n}");
            }
            Ok(())
        }
        StatsCmd::UpdateModule { game } => {
            let (done, failed) = match game {
                Some(slug) => {
                    let g = games::get(&ctx.db, &slug)?;
                    match instrument::update_live(&ctx.config, &g)? {
                        Some(u) => {
                            journal::log(
                                &ctx.db,
                                "user",
                                Some(g.id),
                                "stats.live_module_updated",
                                &json!({"from": u.from, "to": u.to, "folder": u.folder}),
                            )?;
                            (vec![u], vec![])
                        }
                        None => (vec![], vec![]),
                    }
                }
                None => instrument::update_live_all(&ctx.db, &ctx.config),
            };
            if json {
                return print_json(&json!({
                    "version": instrument::template_live_version(),
                    "updated": done,
                    "failed": failed,
                }));
            }
            for u in &done {
                println!(
                    "{}: Live module v{} → v{} in {} (live from the next upload or publish)",
                    u.game,
                    u.from.map_or("?".into(), |v| v.to_string()),
                    u.to,
                    display_path(&u.folder)
                );
            }
            for (g, e) in &failed {
                println!("{g}: {e}");
            }
            if done.is_empty() && failed.is_empty() {
                println!(
                    "every game's Live module is up to date (v{})",
                    instrument::template_live_version()
                );
            }
            Ok(())
        }
        StatsCmd::Key(k) => key_cmd(&ctx, k, json),
        StatsCmd::Timer(t) => timer_cmd(&ctx, t, json),
    }
}

fn key_cmd(ctx: &Ctx, k: KeyCmd, json: bool) -> anyhow::Result<()> {
    match k {
        KeyCmd::Set { name } => {
            let value = read_secret()?;
            let store = secrets::set(&ctx.paths, &name, &value)?;
            journal::log(
                &ctx.db,
                "user",
                None,
                "stats.key_set",
                &json!({ "name": name, "store": store }),
            )?;
            if json {
                return print_json(&json!({ "name": name, "store": store }));
            }
            match store {
                secrets::Store::SecretService => {
                    println!("{name} key saved in the desktop keyring")
                }
                _ => println!(
                    "{name} key saved in {} (readable by you only; no desktop keyring found)",
                    display_path(&ctx.paths.data_dir.join("keys").join(&name))
                ),
            }
            Ok(())
        }
        KeyCmd::Show => {
            let mut rows = vec![];
            for (name, what) in secrets::KEYS {
                let k = secrets::get(&ctx.paths, name)?;
                rows.push(json!({
                    "name": name, "permission": what,
                    "set": k.is_some(),
                    "store": k.as_ref().map(|x| x.1),
                    "key": k.as_ref().map(|x| secrets::masked(&x.0)),
                }));
            }
            if json {
                return print_json(&rows);
            }
            for r in rows {
                println!(
                    "{:<11} {:<12} {}",
                    r["name"].as_str().unwrap_or(""),
                    if r["set"] == true {
                        format!(
                            "{} ({})",
                            r["key"].as_str().unwrap_or(""),
                            r["store"].as_str().unwrap_or("")
                        )
                    } else {
                        "not set".into()
                    },
                    r["permission"].as_str().unwrap_or("")
                );
            }
            Ok(())
        }
        KeyCmd::Rm { name } => {
            let removed = secrets::remove(&ctx.paths, &name)?;
            if json {
                return print_json(&json!({ "removed": removed }));
            }
            println!(
                "{}",
                if removed {
                    "removed"
                } else {
                    "there was no such key"
                }
            );
            Ok(())
        }
    }
}

/// The daily timer earlier versions installed to fetch Roblox's analytics; kept only to remove it.
const STATS_TIMER: crate::daily_timer::Daily = crate::daily_timer::Daily {
    unit: "rovibe-stats",
    what: "fetch the games' Roblox analytics (no longer used: remove it)",
    args: "stats timer remove",
    journal: "stats.timer_install",
    hint: "rovibe stats timer remove",
};

fn timer_cmd(_ctx: &Ctx, t: TimerCmd, json: bool) -> anyhow::Result<()> {
    match t {
        TimerCmd::Remove => STATS_TIMER.remove(json),
        TimerCmd::Status => STATS_TIMER.status(json),
    }
}

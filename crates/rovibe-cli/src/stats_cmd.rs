//! `rovibe stats …`: Roblox analytics history (plan §7), annotations, the instrumentation template.

use std::io::{BufRead, IsTerminal, Write};
use std::path::PathBuf;

use clap::Subcommand;
use rovibe_core::stats::{self, DEFS};
use rovibe_core::util::{display_path, now};
use rovibe_core::{Ctx, games, instrument, journal, secrets};
use serde_json::json;

use crate::{fmt_time, print_json};

#[derive(Subcommand)]
pub enum StatsCmd {
    /// Fetch the last days of analytics from Roblox Open Cloud (needs the `analytics` key).
    Fetch {
        #[arg(long, required_unless_present = "all")]
        game: Option<String>,
        #[arg(long)]
        all: bool,
        /// Days to (re)fetch, default from the config (35).
        #[arg(long)]
        days: Option<u32>,
        /// Only these series (keys from `rovibe stats metrics`), comma-separated.
        #[arg(long, value_delimiter = ',')]
        only: Option<Vec<String>>,
    },
    /// The dashboard of a game: latest values, 7- and 28-day averages and changes.
    Show {
        #[arg(long)]
        game: String,
    },
    /// The stored days of one series.
    Series {
        #[arg(long)]
        game: String,
        /// A key from `rovibe stats metrics` (dau, d1, events…).
        #[arg(long)]
        metric: String,
        #[arg(long, default_value_t = 28)]
        days: u32,
    },
    /// The short text agents get from `stats_summary`.
    Summary {
        #[arg(long)]
        game: String,
    },
    /// The series RoVibe keeps, with their Roblox metric names.
    Metrics,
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
    /// API keys: set (read from stdin, never from the command line), show, rm.
    #[command(subcommand)]
    Key(KeyCmd),
    /// A daily systemd user timer running `rovibe stats fetch --all`.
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
    /// Write and start `rovibe-stats.timer` (daily, catches up after the computer was off).
    Install {
        /// Print the unit files only.
        #[arg(long)]
        print: bool,
    },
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

fn fetch_one(
    ctx: &Ctx,
    client: &stats::Client,
    g: &games::Game,
    days: u32,
    only: Option<&[&str]>,
) -> anyhow::Result<stats::FetchReport> {
    let r = stats::fetch(&ctx.db, client, g, &today(), days, only)?;
    journal::log(
        &ctx.db,
        "user",
        Some(g.id),
        "stats.fetch",
        &json!({ "points": r.points, "errors": r.errors }),
    )?;
    Ok(r)
}

pub fn stats_cmd(c: StatsCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    match c {
        StatsCmd::Fetch {
            game,
            all,
            days,
            only,
        } => {
            let key = secrets::get(&ctx.paths, "analytics")?
                .map(|k| k.0)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "no analytics key: create one on create.roblox.com (Open Cloud › API keys, \
                         universe.analytics:read on your experiences), then rovibe stats key set"
                    )
                })?;
            let client = stats::Client::new(&key);
            let days = days.unwrap_or(ctx.config.stats.fetch_days);
            let only: Option<Vec<&str>> = only
                .as_ref()
                .map(|o| o.iter().map(String::as_str).collect());
            if let Some(o) = &only {
                for k in o {
                    anyhow::ensure!(
                        stats::def(k).is_some(),
                        "unknown series « {k} » (rovibe stats metrics)"
                    );
                }
            }
            let list: Vec<games::Game> = if all {
                games::list(&ctx.db, None)?
                    .into_iter()
                    .filter(|g| g.universe_id.is_some())
                    .collect()
            } else {
                vec![games::get(&ctx.db, game.as_deref().unwrap_or_default())?]
            };
            let mut out = vec![];
            for g in &list {
                match fetch_one(&ctx, &client, g, days, only.as_deref()) {
                    Ok(r) => out.push(json!(r)),
                    Err(e) if all => out.push(json!({ "game": g.slug, "error": format!("{e:#}") })),
                    Err(e) => return Err(e),
                }
            }
            if json {
                return print_json(&out);
            }
            if out.is_empty() {
                println!("no game has a universe id (rovibe game edit <game> --universe <id>)");
            }
            for r in out {
                let g = r["game"].as_str().unwrap_or("");
                if let Some(e) = r["error"].as_str() {
                    println!("{g:<20} {e}");
                    continue;
                }
                println!(
                    "{g:<20} {} values, {} → {}",
                    r["points"],
                    r["from"].as_str().unwrap_or(""),
                    r["to"].as_str().unwrap_or("")
                );
                for (k, e) in r["errors"].as_object().into_iter().flatten() {
                    println!("  {k}: {}", e.as_str().unwrap_or(""));
                }
            }
            Ok(())
        }
        StatsCmd::Show { game } => {
            let g = games::get(&ctx.db, &game)?;
            let tiles = stats::tiles(&ctx.db, g.id, &today())?;
            let last = stats::last_fetch(&ctx.db, g.id)?;
            if json {
                return print_json(&json!({ "game": g.slug, "last_fetch": last, "tiles": tiles }));
            }
            match &last {
                Some(f) => println!("{} — fetched {}", g.name, fmt_time(f.at)),
                None => println!(
                    "{} — never fetched (rovibe stats fetch --game {})",
                    g.name, g.slug
                ),
            }
            for t in &tiles {
                let v = |x: Option<f64>| {
                    x.map(|x| stats::format_value(t.unit, x, t.fractions))
                        .unwrap_or_else(|| "–".into())
                };
                let pct = |x: Option<f64>| x.map(|x| format!("{x:+.0} %")).unwrap_or_default();
                let last = t
                    .last
                    .as_ref()
                    .map(|p| {
                        format!(
                            "{} {}{}",
                            p.day,
                            v(p.value),
                            p.status
                                .as_deref()
                                .map(|s| format!(" ({s})"))
                                .unwrap_or_default()
                        )
                    })
                    .unwrap_or_else(|| "no data".into());
                println!(
                    "  {:<20} 7 days {:>10} {:>6}   28 days {:>10} {:>6}   last {last}",
                    t.label,
                    v(t.avg7),
                    pct(t.delta7),
                    v(t.avg28),
                    pct(t.delta28)
                );
            }
            if let Some(f) = last {
                for (k, e) in f.errors {
                    println!("  ! {k}: {e}");
                }
            }
            Ok(())
        }
        StatsCmd::Series { game, metric, days } => {
            let g = games::get(&ctx.db, &game)?;
            let d = stats::def(&metric).ok_or_else(|| {
                anyhow::anyhow!("unknown series « {metric} » (rovibe stats metrics)")
            })?;
            let s = stats::series(
                &ctx.db,
                g.id,
                d,
                &stats::add_days(&today(), -(days as i64))?,
            )?;
            if json {
                return print_json(&s);
            }
            for x in &s {
                if !x.breakdown.is_empty() {
                    println!("{}", x.breakdown);
                }
                let fr = stats::rates_are_fractions(&x.points);
                for p in &x.points {
                    println!(
                        "  {} {:>12}{}",
                        p.day,
                        p.value
                            .map(|v| stats::format_value(d.unit, v, fr))
                            .unwrap_or_else(|| "–".into()),
                        p.status
                            .as_deref()
                            .map(|s| format!("  {s}"))
                            .unwrap_or_default()
                    );
                }
            }
            if s.is_empty() {
                println!("no value stored");
            }
            Ok(())
        }
        StatsCmd::Summary { game } => {
            let g = games::get(&ctx.db, &game)?;
            let s = stats::summary(&ctx.db, &ctx.config, &g, &today())?;
            if json {
                return print_json(&json!({ "summary": s }));
            }
            println!("{s}");
            Ok(())
        }
        StatsCmd::Metrics => {
            if json {
                return print_json(&DEFS);
            }
            for d in DEFS {
                println!(
                    "{:<13} {:<30} {}{}",
                    d.key,
                    d.metric,
                    d.label,
                    if d.breakdown.is_empty() {
                        String::new()
                    } else {
                        format!(" (by {})", d.breakdown.join(", "))
                    }
                );
            }
            Ok(())
        }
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
            journal::log(
                &ctx.db,
                "user",
                Some(g.id),
                "stats.instrument",
                &json!({ "module": r.module, "written": r.written }),
            )?;
            if json {
                return print_json(&r);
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

fn unit_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| rovibe_core::util::home_dir().join(".config"))
        .join("systemd/user")
}

fn units() -> (String, String) {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rovibe"));
    let home = std::env::var("ROVIBE_HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(|h| format!("Environment=ROVIBE_HOME={h}\n"))
        .unwrap_or_default();
    (
        format!(
            "[Unit]\nDescription=RoVibe: fetch the games' Roblox analytics\n\n[Service]\nType=oneshot\n{home}\
             ExecStart={} stats fetch --all\n",
            exe.display()
        ),
        "[Unit]\nDescription=RoVibe: daily analytics fetch\n\n[Timer]\nOnCalendar=daily\nRandomizedDelaySec=30min\n\
         Persistent=true\n\n[Install]\nWantedBy=timers.target\n"
            .to_string(),
    )
}

fn systemctl(args: &[&str]) -> anyhow::Result<String> {
    let out = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()?;
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn timer_cmd(ctx: &Ctx, t: TimerCmd, json: bool) -> anyhow::Result<()> {
    let dir = unit_dir();
    match t {
        TimerCmd::Install { print } => {
            let (service, timer) = units();
            if print {
                println!(
                    "==> rovibe-stats.service <==\n{service}\n==> rovibe-stats.timer <==\n{timer}"
                );
                return Ok(());
            }
            anyhow::ensure!(
                std::env::var_os("ROVIBE_NO_TIMERS").is_none(),
                "ROVIBE_NO_TIMERS is set: not installing a timer (use --print)"
            );
            std::fs::create_dir_all(&dir)?;
            rovibe_core::util::write_atomic(&dir.join("rovibe-stats.service"), service.as_bytes())?;
            rovibe_core::util::write_atomic(&dir.join("rovibe-stats.timer"), timer.as_bytes())?;
            systemctl(&["daemon-reload"])?;
            systemctl(&["enable", "--now", "rovibe-stats.timer"])?;
            journal::log(
                &ctx.db,
                "user",
                None,
                "stats.timer_install",
                &json!({ "dir": dir }),
            )?;
            if json {
                return print_json(&json!({ "installed": dir }));
            }
            println!(
                "rovibe-stats.timer enabled (daily) in {}",
                display_path(&dir)
            );
            Ok(())
        }
        TimerCmd::Remove => {
            let _ = systemctl(&["disable", "--now", "rovibe-stats.timer"]);
            let a = std::fs::remove_file(dir.join("rovibe-stats.timer")).is_ok();
            let b = std::fs::remove_file(dir.join("rovibe-stats.service")).is_ok();
            let _ = systemctl(&["daemon-reload"]);
            if json {
                return print_json(&json!({ "removed": a || b }));
            }
            println!(
                "{}",
                if a || b {
                    "removed"
                } else {
                    "no timer installed"
                }
            );
            Ok(())
        }
        TimerCmd::Status => {
            let installed = dir.join("rovibe-stats.timer").exists();
            let active = if installed {
                systemctl(&["is-active", "rovibe-stats.timer"])?
            } else {
                String::new()
            };
            let next = if installed {
                systemctl(&[
                    "show",
                    "rovibe-stats.timer",
                    "--property=NextElapseUSecRealtime",
                    "--value",
                ])?
            } else {
                String::new()
            };
            if json {
                return print_json(
                    &json!({ "installed": installed, "active": active, "next": next }),
                );
            }
            if installed {
                println!("rovibe-stats.timer: {active}, next run {next}");
            } else {
                println!("not installed (rovibe stats timer install)");
            }
            Ok(())
        }
    }
}

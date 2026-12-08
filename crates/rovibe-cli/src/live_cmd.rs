//! `rovibe live …`: the games' own real-time stats (live.rs).

use std::time::{Duration, Instant};

use clap::Subcommand;
use rovibe_core::util::now;
use rovibe_core::{Ctx, games, live};
use serde_json::json;

use crate::print_json;

#[derive(Subcommand)]
pub enum LiveCmd {
    /// Read what the games sent since the last read, once (and the backlog they saved while RoVibe
    /// was away).
    Poll {
        /// One game (default: every game with a universe id).
        #[arg(long)]
        game: Option<String>,
        /// Skip the data store backlog.
        #[arg(long)]
        no_backlog: bool,
    },
    /// Keep reading every few seconds and print the numbers (Ctrl+C to stop).
    Watch {
        #[arg(long)]
        game: Option<String>,
        /// Seconds between reads (default from the config: live.poll_seconds).
        #[arg(long)]
        every: Option<u32>,
    },
    /// Today's live numbers of a game: players online, sessions, new players, bounce, D1/D7,
    /// funnels, events, economy.
    Show {
        #[arg(long)]
        game: String,
    },
    /// Players online, per bucket.
    Online {
        #[arg(long)]
        game: String,
        /// How far back, in minutes.
        #[arg(long, default_value_t = 60)]
        minutes: i64,
        /// Bucket size, in minutes.
        #[arg(long, default_value_t = 1)]
        step: i64,
    },
}

fn selected(ctx: &Ctx, game: Option<&str>) -> anyhow::Result<Vec<games::Game>> {
    Ok(match game {
        Some(g) => {
            let g = games::get(&ctx.db, g)?;
            anyhow::ensure!(
                g.universe_id.is_some(),
                "« {} » has no universe id: rovibe game edit {} --universe <id>",
                g.name,
                g.slug
            );
            vec![g]
        }
        None => vec![],
    })
}

fn report(reports: &[live::PollReport]) {
    for r in reports {
        match &r.error {
            Some(e) => eprintln!("{}: {e}", r.game),
            None if r.batches > 0 || r.backlog > 0 => println!(
                "{}: {} batches, {} events{}",
                r.game,
                r.batches,
                r.events,
                if r.backlog > 0 {
                    format!(" ({} backlog entries)", r.backlog)
                } else {
                    String::new()
                }
            ),
            None => {}
        }
    }
}

pub fn live_cmd(c: LiveCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    match c {
        LiveCmd::Poll { game, no_backlog } => {
            let list = selected(&ctx, game.as_deref())?;
            let reports = live::poll_games(&ctx.db, &ctx.paths, &list, !no_backlog)?;
            live::prune(&ctx.db, ctx.config.live.keep_days, now())?;
            if json {
                print_json(&reports)?;
            } else {
                report(&reports);
                if reports.is_empty() {
                    println!("no game has a universe id");
                }
            }
            if reports.iter().any(|r| r.error.is_some()) {
                std::process::exit(1);
            }
        }
        LiveCmd::Watch { game, every } => {
            let list = selected(&ctx, game.as_deref())?;
            let every =
                Duration::from_secs(every.unwrap_or(ctx.config.live.poll_seconds).max(2) as u64);
            let backlog_every = Duration::from_secs(ctx.config.live.backlog_seconds.max(10) as u64);
            let mut last_backlog: Option<Instant> = None;
            loop {
                let backlog = last_backlog.is_none_or(|t| t.elapsed() >= backlog_every);
                if backlog {
                    last_backlog = Some(Instant::now());
                    live::prune(&ctx.db, ctx.config.live.keep_days, now())?;
                }
                let reports = live::poll_games(&ctx.db, &ctx.paths, &list, backlog)?;
                if json {
                    print_json(&reports)?;
                } else {
                    report(&reports);
                    if let [g] = list.as_slice() {
                        println!("{}", live::summary(&ctx.db, g.id, &g.name, now())?);
                    }
                }
                std::thread::sleep(every);
            }
        }
        LiveCmd::Show { game } => {
            let g = games::get(&ctx.db, &game)?;
            let t = now();
            if json {
                print_json(&json!({
                    "game": g.slug,
                    "snapshot": live::snapshot(&ctx.db, g.id, t)?,
                    "poll": live::poll_state(&ctx.db, g.id)?,
                }))?;
            } else {
                print!("{}", live::summary(&ctx.db, g.id, &g.name, t)?);
                if let Some(p) = live::poll_state(&ctx.db, g.id)? {
                    if let Some(e) = p.error {
                        println!("Last read failed: {e}");
                    }
                }
            }
        }
        LiveCmd::Online {
            game,
            minutes,
            step,
        } => {
            let g = games::get(&ctx.db, &game)?;
            let t = now();
            let series = live::online_series(&ctx.db, g.id, t - minutes * 60, t + 60, step * 60)?;
            if json {
                print_json(&series)?;
            } else {
                for (b, n) in series {
                    println!("{}  {n}", crate::fmt_time(b));
                }
            }
        }
    }
    Ok(())
}

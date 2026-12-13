//! `rovibe live …`: the games' own real-time stats (live.rs).

use std::time::{Duration, Instant};

use clap::Subcommand;
use rovibe_core::util::now;
use rovibe_core::{Ctx, games, live};
use serde_json::json;

use crate::print_json;

#[derive(Subcommand)]
pub enum LiveCmd {
    /// Read what the games sent since the last read, once: the queue, and the record they keep in
    /// their data store (the whole day after RoVibe was closed).
    Poll {
        /// One game (default: every game with a universe id).
        #[arg(long)]
        game: Option<String>,
        /// Only the queue (skip the data store record).
        #[arg(long)]
        queue_only: bool,
    },
    /// Keep reading every few seconds and print the numbers (Ctrl+C to stop).
    Watch {
        #[arg(long)]
        game: Option<String>,
        /// Seconds between reads (default from the config: live.poll_seconds).
        #[arg(long)]
        every: Option<u32>,
    },
    /// Today's live numbers of a game: players online, sessions, new players, bounce, D1/D7/D30,
    /// funnels, events, economy.
    Show {
        #[arg(long)]
        game: String,
        /// The last N days (today included) instead of today: totals, per-player numbers and one
        /// line per day.
        #[arg(long)]
        days: Option<u32>,
    },
    /// One number over time, as the Stats page charts it: hour by hour or day by day, with the stretch
    /// before it to compare.
    Chart {
        #[arg(long)]
        game: String,
        /// online, players, new, sessions, playtime, session, bounce, d1, d7, d30, event:<name>,
        /// earned:<currency>, spent:<currency>, funnel:<name>.
        #[arg(long)]
        metric: String,
        /// 24h, 7d, 30d, 90d or all.
        #[arg(long, default_value = "30d")]
        range: String,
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
            None if r.batches > 0 || r.record > 0 => println!(
                "{}: {} batches, {} events{}",
                r.game,
                r.batches,
                r.events,
                if r.record > 0 {
                    format!(
                        " ({} record entries{})",
                        r.record,
                        if r.record_left > 0 {
                            format!(", {} left for the next round", r.record_left)
                        } else {
                            String::new()
                        }
                    )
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
        LiveCmd::Poll { game, queue_only } => {
            let list = selected(&ctx, game.as_deref())?;
            let reports = live::poll_games(&ctx.db, &ctx.paths, &list, !queue_only)?;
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
            let record_every = Duration::from_secs(ctx.config.live.record_seconds.max(10) as u64);
            let mut last_record: Option<Instant> = None;
            let mut record_left = false;
            loop {
                let record = record_left || last_record.is_none_or(|t| t.elapsed() >= record_every);
                if record {
                    last_record = Some(Instant::now());
                    live::prune(&ctx.db, ctx.config.live.keep_days, now())?;
                }
                let reports = live::poll_games(&ctx.db, &ctx.paths, &list, record)?;
                record_left = reports.iter().any(|r| r.record_left > 0);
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
        LiveCmd::Show {
            game,
            days: Some(days),
        } => {
            let g = games::get(&ctx.db, &game)?;
            let t = now();
            if json {
                print_json(&json!({
                    "game": g.slug,
                    "period": live::period(&ctx.db, g.id, t, days)?,
                    "poll": live::poll_state(&ctx.db, g.id)?,
                }))?;
            } else {
                print!("{}", live::period_summary(&ctx.db, g.id, &g.name, t, days)?);
            }
        }
        LiveCmd::Show { game, days: None } => {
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
        LiveCmd::Chart {
            game,
            metric,
            range,
        } => {
            use rovibe_core::live_chart::{self, Metric, Range, Unit};
            let g = games::get(&ctx.db, &game)?;
            let m = Metric::parse(&metric).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown metric « {metric} »: online, players, new, sessions, playtime, session, bounce, \
                     d1, d7, d30, event:<name>, earned:<currency>, spent:<currency>, funnel:<name>"
                )
            })?;
            let r = Range::parse(&range).ok_or_else(|| {
                anyhow::anyhow!("unknown range « {range} »: 24h, 7d, 30d, 90d or all")
            })?;
            let c = live_chart::chart(&ctx.db, g.id, &m, r, now())?;
            if json {
                return print_json(&c);
            }
            let show = |v: Option<f64>| match (v, c.unit) {
                (None, _) => "—".to_string(),
                (Some(v), Unit::Seconds) => live::duration(Some(v)),
                (Some(v), Unit::Rate) => format!("{:.1} %", v * 100.0),
                (Some(v), _) => format!("{v:.0}"),
            };
            println!(
                "{} of « {} », {} ({}): {}",
                m.key(),
                g.name,
                c.range.key(),
                if c.hourly { "by hour" } else { "by day" },
                show(c.total)
            );
            if let Some(d) = c.change() {
                println!(
                    "  {} the stretch before ({}){}",
                    if d >= 0.0 { "up on" } else { "down on" },
                    show(c.previous_total),
                    if c.unit == Unit::Rate {
                        format!(", {d:+.1} points")
                    } else {
                        format!(", {d:+.0} %")
                    }
                );
            }
            for b in &c.buckets {
                println!("{}  {}", crate::fmt_time(b.start), show(b.value));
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

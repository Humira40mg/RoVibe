//! `rovibe lock …` and `rovibe studio …` (plan §6.1, §6.2).

use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::Subcommand;
use rovibe_core::locks::{self, Acquire, Holder, Resource};
use rovibe_core::procs::{self, ProcId};
use rovibe_core::{Ctx, games, studiobridge, worlds};
use rovibe_mcp::ops;

use crate::{fmt_time, parse_duration, print_json};

#[derive(Subcommand)]
pub enum LockCmd {
    /// Take a lock; with --wait, wait in the FIFO queue.
    Acquire {
        /// studio or gpu
        resource: String,
        #[arg(long)]
        game: Option<String>,
        /// Lifetime before expiry unless renewed: 15m, 1h… (default from the config).
        #[arg(long)]
        ttl: Option<String>,
        /// How long to wait in the queue (default: answer at once).
        #[arg(long)]
        wait: Option<String>,
        #[command(flatten)]
        who: Who,
    },
    /// Extend a lock you hold (never past its hard cap).
    Renew {
        resource: String,
        #[arg(long)]
        ttl: Option<String>,
        #[command(flatten)]
        who: Who,
    },
    /// Release a lock you hold. Releasing studio saves the place and backs up the world.
    Release {
        resource: String,
        #[command(flatten)]
        who: Who,
    },
    /// Who holds what, until when, and who waits.
    Status,
    /// Free a lock someone else holds. For people only: needs a terminal and --i-am-human.
    Break {
        resource: String,
        /// Whose lock, when several hold it: its label (`agent:boat-ui`, `user`) or owner pid.
        #[arg(long)]
        holder: Option<String>,
        #[arg(long)]
        i_am_human: bool,
    },
    /// How many may hold a lock at once (each studio holder gets its own Studio window). Without a
    /// number, prints it. Default 1.
    Holders {
        /// studio or gpu
        resource: String,
        /// 1 to 8
        count: Option<u32>,
    },
    /// Free expired or orphaned locks and run their effects (run by the systemd timers).
    Reap,
}

#[derive(clap::Args)]
pub struct Who {
    /// Owner process of the lock (default: the agent session running this command, else your shell).
    #[arg(long)]
    owner_pid: Option<u32>,
    /// Label shown in the status bar and journal (default: `user`, or the agent's label).
    #[arg(long = "as")]
    label: Option<String>,
}

impl Who {
    fn owner(&self) -> anyhow::Result<ProcId> {
        match self.owner_pid {
            Some(p) => ProcId::of(p).with_context(|| format!("no process {p}")),
            None => procs::command_owner().context("cannot identify the calling process"),
        }
    }

    fn holder(&self) -> anyhow::Result<Holder> {
        let label = self
            .label
            .clone()
            .or_else(|| {
                std::env::var("ROVIBE_AGENT_LABEL")
                    .ok()
                    .filter(|s| !s.is_empty())
            })
            .map(|s| {
                if s == "user" || s.starts_with("agent:") {
                    s
                } else {
                    format!("agent:{s}")
                }
            })
            .unwrap_or_else(|| {
                if procs::run_by_agent() {
                    format!("agent:{}", self.owner().map(|o| o.pid).unwrap_or(0))
                } else {
                    "user".into()
                }
            });
        Ok(Holder {
            label,
            agent_id: std::env::var("ROVIBE_AGENT_ID")
                .ok()
                .and_then(|s| s.parse().ok()),
            owner: self.owner()?,
        })
    }
}

#[derive(Subcommand)]
pub enum StudioCmd {
    /// Open a game in Studio (saving and closing what was open) and print its studio_id.
    /// You must hold the studio lock. When several hold it, the others' places are left open.
    Switch {
        #[arg(long)]
        game: String,
        /// The game's world file (default).
        #[arg(long, conflicts_with_all = ["scratch", "cloud"])]
        world: bool,
        /// A throwaway copy of the world.
        #[arg(long, conflicts_with = "cloud")]
        scratch: bool,
        /// The place on Roblox.
        #[arg(long)]
        cloud: bool,
        #[command(flatten)]
        who: Who,
    },
    /// Studio instances open right now (through the Studio MCP server).
    List,
    /// Back up a game's world file now (keeps the newest N).
    Backup { game: String },
    /// Backups of a game's world.
    Backups { game: String },
    /// RoVibe's Studio plugin: multiplayer tests, world differences, the "Ask your team" panel.
    #[command(subcommand)]
    Plugin(PluginCmd),
    /// Run the local bridge the Studio plugin talks to (127.0.0.1, `[studio] bridge_port`). Started by
    /// itself when needed; stops after hours without the plugin.
    Bridge,
    /// End the open Studio session: save, back up the world, check its size.
    End {
        /// The studio lock owner whose session ends (default: the newest session).
        #[arg(long)]
        owner_pid: Option<u32>,
        /// That owner's start time (`/proc` ticks), when it may have exited already (the window).
        #[arg(long, hide = true, requires = "owner_pid")]
        owner_start: Option<u64>,
    },
}

#[derive(Subcommand)]
pub enum PluginCmd {
    /// Write the plugin into Studio's local plugins folder (found in the Wine prefix, or --dir).
    Install {
        /// Studio's plugins folder (Studio: Plugins > Plugins Folder).
        #[arg(long)]
        dir: Option<std::path::PathBuf>,
    },
    /// Is the plugin talking to RoVibe?
    Status,
}

fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?)
}

fn ttl_s(s: &Option<String>) -> anyhow::Result<Option<i64>> {
    s.as_deref().map(parse_duration).transpose()
}

fn left(t: i64) -> String {
    let d = t - rovibe_core::util::now();
    if d <= 0 {
        "expired".into()
    } else if d < 120 {
        format!("{d} s")
    } else {
        format!("{} min", d / 60)
    }
}

pub fn lock_cmd(c: LockCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Mutex::new(Ctx::open()?);
    let rt = runtime()?;
    match c {
        LockCmd::Acquire {
            resource,
            game,
            ttl,
            wait,
            who,
        } => {
            let resource: Resource = resource.parse()?;
            let wait = Duration::from_secs(
                wait.as_deref()
                    .map(parse_duration)
                    .transpose()?
                    .unwrap_or(0)
                    .max(0) as u64,
            );
            let r = rt.block_on(ops::acquire(
                &ctx,
                ops::AcquireArgs {
                    resource,
                    holder: who.holder()?,
                    game,
                    ttl_s: ttl_s(&ttl)?,
                    wait,
                },
            ))?;
            if json {
                return print_json(&r);
            }
            match r {
                Acquire::Acquired { lock } => println!(
                    "{resource} acquired by {} until {} UTC (hard cap {} UTC)",
                    lock.holder_label,
                    fmt_time(lock.expires_at),
                    fmt_time(lock.max_until)
                ),
                Acquire::AlreadyHeld { lock } => println!(
                    "you already hold {resource} ({} left) — use `rovibe lock renew {resource}` to extend",
                    left(lock.expires_at)
                ),
                Acquire::Queued { position, held_by } => {
                    let by = if held_by.is_empty() {
                        "free, but others are first in line".to_string()
                    } else {
                        format!(
                            "held by {}",
                            held_by
                                .iter()
                                .map(|l| format!(
                                    "{} ({} left)",
                                    l.holder_label,
                                    left(l.deadline())
                                ))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    };
                    bail!("{resource} is {by}; you would be #{position} in the queue (use --wait)");
                }
            }
            Ok(())
        }
        LockCmd::Renew { resource, ttl, who } => {
            let l = ops::renew(&ctx, resource.parse()?, who.owner()?, ttl_s(&ttl)?)?;
            if json {
                return print_json(&l);
            }
            println!(
                "{resource} renewed until {} UTC{}",
                fmt_time(l.expires_at),
                if l.expires_at == l.max_until {
                    " (hard cap reached)"
                } else {
                    ""
                }
            );
            Ok(())
        }
        LockCmd::Release { resource, who } => {
            let label = who.holder()?.label;
            let r = rt.block_on(ops::release(
                &ctx,
                resource.parse()?,
                locks::Release::Mine(who.owner()?),
                &label,
            ))?;
            if json {
                return print_json(&r);
            }
            println!("{resource} released");
            print_session_end(r.session_end.as_ref());
            Ok(())
        }
        LockCmd::Status => {
            rt.block_on(ops::reap(&ctx))?;
            let (s, allowed) = {
                let c = ctx.lock().unwrap();
                (
                    locks::status(&c.db)?,
                    Resource::ALL.map(|r| c.lock_holders(r)),
                )
            };
            if json {
                let mut v = serde_json::to_value(&s)?;
                v["holders_allowed"] =
                    serde_json::json!({ "studio": allowed[0], "gpu": allowed[1] });
                return print_json(&v);
            }
            for (r, n) in Resource::ALL.into_iter().zip(allowed) {
                let held: Vec<&locks::Lock> = s.locks.iter().filter(|l| l.resource == r).collect();
                if n > 1 {
                    println!("{:<7} {}/{n} held", r.as_str(), held.len());
                } else if held.is_empty() {
                    println!("{:<7} free", r.as_str());
                }
                for l in held {
                    println!(
                        "{:<7} {} — {} left (until {} UTC, cap {} UTC{}), pid {}",
                        if n > 1 { "" } else { r.as_str() },
                        l.holder_label,
                        left(l.deadline()),
                        fmt_time(l.expires_at),
                        fmt_time(l.max_until),
                        l.idle_deadline()
                            .map(|d| format!(
                                ", released at {} UTC unless Studio is used",
                                fmt_time(d)
                            ))
                            .unwrap_or_default(),
                        l.owner_pid
                    );
                }
                for (i, w) in s.queue.iter().filter(|w| w.resource == r).enumerate() {
                    println!(
                        "        #{} {} (pid {})",
                        i + 1,
                        w.holder_label,
                        w.owner_pid
                    );
                }
            }
            Ok(())
        }
        LockCmd::Break {
            resource,
            holder,
            i_am_human,
        } => {
            if !i_am_human || !procs::stdin_is_tty() || procs::run_by_agent() {
                bail!(
                    "`lock break` is for people: run it yourself in a terminal with --i-am-human (or use the window)"
                );
            }
            let resource: Resource = resource.parse()?;
            let target = {
                let c = ctx.lock().unwrap();
                pick_holder(
                    &locks::holders(&c.db, resource)?,
                    holder.as_deref(),
                    resource,
                )?
            };
            let r = rt.block_on(ops::release(
                &ctx,
                resource,
                locks::Release::Break(target),
                "user",
            ))?;
            if json {
                return print_json(&r);
            }
            println!("{resource} lock of {} broken", r.lock.holder_label);
            print_session_end(r.session_end.as_ref());
            Ok(())
        }
        LockCmd::Holders { resource, count } => {
            let resource: Resource = resource.parse()?;
            let mut c = ctx.lock().unwrap();
            if let Some(n) = count {
                anyhow::ensure!(
                    (1..=rovibe_core::config::MAX_LOCK_HOLDERS).contains(&n),
                    "between 1 and {}",
                    rovibe_core::config::MAX_LOCK_HOLDERS
                );
                c.config = rovibe_core::Config::load_or_default(&c.paths.config_file())?;
                c.config.locks.set_holders(resource, n);
                c.save_config()?;
            }
            let n = c.lock_holders(resource);
            if json {
                return print_json(&serde_json::json!({ "resource": resource, "holders": n }));
            }
            println!("{resource}: {n} at once");
            Ok(())
        }
        LockCmd::Reap => {
            let r = rt.block_on(ops::reap(&ctx))?;
            if json {
                return print_json(&r);
            }
            for x in &r {
                println!(
                    "{} of {} freed ({:?})",
                    x.lock.resource, x.lock.holder_label, x.reason
                );
            }
            Ok(())
        }
    }
}

/// The holder `lock break` frees: the only one, or the one named by label or pid.
fn pick_holder(held: &[locks::Lock], which: Option<&str>, res: Resource) -> anyhow::Result<ProcId> {
    let found: Vec<&locks::Lock> = match which {
        Some(w) => held
            .iter()
            .filter(|l| {
                l.holder_label == w
                    || l.holder_label == format!("agent:{w}")
                    || l.owner_pid.to_string() == w
            })
            .collect(),
        None => held.iter().collect(),
    };
    match found.as_slice() {
        [l] => Ok(l.owner()),
        [] if held.is_empty() => bail!("the {res} lock is not held"),
        [] => bail!(
            "no holder « {} » (held by {})",
            which.unwrap_or(""),
            locks::labels(held)
        ),
        _ => bail!(
            "several hold {res} ({}): say whose with --holder <label or pid>",
            held.iter()
                .map(|l| format!("{} pid {}", l.holder_label, l.owner_pid))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn print_session_end(e: Option<&ops::SessionEnd>) {
    let Some(e) = e else { return };
    for s in &e.saves {
        println!(
            "  save {}: {}{}",
            s.name,
            s.status,
            s.message
                .as_deref()
                .map(|m| format!(" — {m}"))
                .unwrap_or_default()
        );
    }
    if let Some(b) = &e.backup {
        println!(
            "  backup {} ({:.1} MB)",
            rovibe_core::util::display_path(&b.path),
            b.size_bytes as f64 / 1048576.0
        );
    }
    if let Some(n) = &e.note {
        println!("  {n}");
    }
}

pub fn studio_cmd(c: StudioCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Mutex::new(Ctx::open()?);
    let rt = runtime()?;
    match c {
        StudioCmd::Switch {
            game,
            world: _,
            scratch,
            cloud,
            who,
        } => {
            let target = if scratch {
                ops::Target::Scratch
            } else if cloud {
                ops::Target::Cloud
            } else {
                ops::Target::World
            };
            let r = rt.block_on(ops::studio_switch(&ctx, &game, target, who.owner()?))?;
            if json {
                return print_json(&r);
            }
            println!(
                "{} {} — studio_id {}",
                if r.reused { "already open:" } else { "opened" },
                r.name,
                r.studio_id
            );
            Ok(())
        }
        StudioCmd::List => {
            let cmd = ctx.lock().unwrap().config.studio.studio_mcp_command();
            let list = rt.block_on(async {
                let m = rovibe_mcp::studio_client::StudioMcp::spawn(&cmd, Duration::from_secs(10))
                    .await?;
                let l = m.list().await;
                m.close().await;
                l
            })?;
            if json {
                return print_json(&list);
            }
            if list.is_empty() {
                println!("no Studio instance with a place open");
            }
            for s in list {
                println!("{}  {}  {}", s.id, s.name, s.mode.unwrap_or_default());
            }
            Ok(())
        }
        StudioCmd::Plugin(PluginCmd::Install { dir }) => {
            let c = ctx.lock().unwrap();
            let f = studiobridge::install_plugin(&c.config, dir.as_deref())?;
            let exe = std::env::current_exe().unwrap_or_else(|_| "rovibe".into());
            studiobridge::ensure_running(&c.config, &exe)?;
            if json {
                return print_json(&serde_json::json!({ "file": f }));
            }
            println!(
                "plugin written to {}: restart Studio (or reload plugins), then allow it to reach 127.0.0.1",
                rovibe_core::util::display_path(&f)
            );
            Ok(())
        }
        StudioCmd::Plugin(PluginCmd::Status) => {
            let c = ctx.lock().unwrap();
            let seen = studiobridge::plugin_seen(&c.paths);
            let on = studiobridge::connected(&c.paths).is_some();
            let bridge = studiobridge::running(&c.config);
            if json {
                return print_json(&serde_json::json!({
                    "bridge": bridge, "connected": on, "seen": seen,
                    "version": studiobridge::PLUGIN_VERSION,
                }));
            }
            println!(
                "bridge: {}",
                if bridge {
                    format!("listening on 127.0.0.1:{}", c.config.studio.bridge_port)
                } else {
                    "not running".into()
                }
            );
            match (on, seen) {
                (true, Some(s)) => println!(
                    "plugin: connected (place « {} », version {})",
                    s.place, s.version
                ),
                (false, Some(s)) => println!("plugin: last seen {}", fmt_time(s.at)),
                _ => println!("plugin: never seen (rovibe studio plugin install)"),
            }
            Ok(())
        }
        StudioCmd::Bridge => {
            let (cfg, paths) = {
                let c = ctx.lock().unwrap();
                (c.config.clone(), c.paths.clone())
            };
            let exe = std::env::current_exe().unwrap_or_else(|_| "rovibe".into());
            studiobridge::serve(&cfg, &paths, &exe)
        }
        StudioCmd::Backup { game } => {
            let c = ctx.lock().unwrap();
            let g = games::get(&c.db, &game)?;
            let b = worlds::backup(&c.db, &c.config, &g, rovibe_core::util::now())?;
            let v = worlds::size_verdict(&c.config, b.size_bytes);
            if json {
                return print_json(&serde_json::json!({ "backup": b, "size": v }));
            }
            println!(
                "{} ({:.1} MB, {:?})",
                rovibe_core::util::display_path(&b.path),
                b.size_bytes as f64 / 1048576.0,
                v
            );
            Ok(())
        }
        StudioCmd::Backups { game } => {
            let c = ctx.lock().unwrap();
            let g = games::get(&c.db, &game)?;
            let l = worlds::list_backups(&c.db, g.id)?;
            if json {
                return print_json(&l);
            }
            for b in l {
                println!(
                    "{}  {:>6.1} MB  {}",
                    fmt_time(b.created_at),
                    b.size_bytes as f64 / 1048576.0,
                    rovibe_core::util::display_path(&b.path)
                );
            }
            Ok(())
        }
        StudioCmd::End {
            owner_pid,
            owner_start,
        } => {
            let owner = match (owner_pid, owner_start) {
                (Some(pid), Some(starttime)) => Some(ProcId { pid, starttime }),
                (Some(pid), None) => {
                    Some(ProcId::of(pid).with_context(|| format!("no process {pid}"))?)
                }
                _ => None,
            };
            let r = rt.block_on(ops::end_session(&ctx, owner, "ended"))?;
            if json {
                return print_json(&r);
            }
            match r {
                None => println!("no Studio session open"),
                Some(e) => print_session_end(Some(&e)),
            }
            Ok(())
        }
    }
}

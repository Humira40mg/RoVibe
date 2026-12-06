//! `rovibe backup`: archives of what RoVibe owns (database, config, game memory, optionally the asset
//! libraries), kept in a folder with automatic pruning, a daily timer, and restore.

use std::path::PathBuf;

use anyhow::bail;
use clap::Subcommand;
use rovibe_core::backup::{self, Contents};
use rovibe_core::util::{display_path, now};
use rovibe_core::{Ctx, Paths, journal};
use serde_json::json;

use crate::daily_timer::Daily;
use crate::{absolute, print_json};

#[derive(Subcommand)]
pub enum BackupCmd {
    /// Write an archive now (default: `rovibe-<time>.tar.zst` in the backup folder, old ones pruned).
    Now {
        /// Write this file instead (never pruned).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Include the asset libraries (default: `[backup] libraries` in config.toml).
        #[arg(long, conflicts_with = "no_libraries")]
        libraries: bool,
        #[arg(long)]
        no_libraries: bool,
    },
    /// Archives in the backup folder, newest first.
    List,
    /// Restore an archive: the database and config are replaced (the current ones are kept next to them and
    /// in a `rovibe-before-restore-…` archive), memory and library files are written back. Close the window first.
    Restore {
        file: PathBuf,
        #[arg(long)]
        yes: bool,
    },
    /// A daily systemd user timer running `rovibe backup now`.
    #[command(subcommand)]
    Timer(TimerCmd),
}

#[derive(Subcommand)]
pub enum TimerCmd {
    /// Write and start `rovibe-backup.timer` (daily, catches up after the computer was off).
    Install {
        /// Print the unit files only.
        #[arg(long)]
        print: bool,
    },
    Remove,
    Status,
}

const BACKUP_TIMER: Daily = Daily {
    unit: "rovibe-backup",
    what: "back up the database, config and game memory",
    args: "backup now",
    journal: "backup.timer_install",
    hint: "rovibe backup timer install",
};

fn mb(b: u64) -> String {
    format!("{:.1} MB", b as f64 / 1048576.0)
}

pub fn backup_cmd(c: BackupCmd, json: bool) -> anyhow::Result<()> {
    if let BackupCmd::Restore { file, yes } = c {
        if !yes {
            bail!(
                "restoring replaces the database and config.toml: close the window, then run again with --yes"
            );
        }
        let file = absolute(&file)?;
        let paths = Paths::from_env();
        paths.ensure()?;
        let cfg = rovibe_core::Config::load_or_default(&paths.config_file())?;
        // First, what is there now, so a restore can always be undone.
        let safety = {
            let conn = rovibe_core::db::open(&paths.db_file())?;
            let dir = backup::default_dir(&paths, &cfg);
            let out = dir.join(format!(
                "rovibe-before-restore-{}.tar.zst",
                rovibe_core::util::stamp(now())
            ));
            backup::backup_with(
                &conn,
                &cfg,
                &out,
                now(),
                &Contents::full(&paths.config_file(), false),
            )?
        };
        let r = backup::restore_with(
            &paths.db_file(),
            Some(&paths.config_file()),
            &cfg,
            &file,
            now(),
        )?;
        if let Ok(ctx) = Ctx::open() {
            let _ = journal::log(
                &ctx.db,
                "user",
                None,
                "backup.restore",
                &json!({ "archive": display_path(&file), "before": safety.archive }),
            );
        }
        if json {
            return print_json(&json!({ "restore": r, "before_restore": safety.archive }));
        }
        println!("database restored: {}", r.database);
        if let Some(p) = &r.previous_config {
            println!("config.toml restored (previous kept as {p})");
        }
        for (e, p) in &r.vaults {
            println!("game memory of « {e} » restored into {p}");
        }
        for (e, p) in &r.libraries {
            println!("library of « {e} » restored into {p}");
        }
        for e in &r.skipped {
            println!("skipped « {e} »: no environment of that name in the config");
        }
        println!("what was there before: {}", safety.archive);
        return Ok(());
    }
    let ctx = Ctx::open()?;
    let dir = backup::default_dir(&ctx.paths, &ctx.config);
    match c {
        BackupCmd::Restore { .. } => unreachable!(),
        BackupCmd::Now {
            out,
            libraries,
            no_libraries,
        } => {
            let libs = if libraries {
                true
            } else if no_libraries {
                false
            } else {
                ctx.config.backup.libraries
            };
            let auto = out.is_none();
            let file = match out {
                Some(f) => absolute(&f)?,
                None => dir.join(backup::auto_name(now())),
            };
            let r = backup::backup_with(
                &ctx.db,
                &ctx.config,
                &file,
                now(),
                &Contents::full(&ctx.paths.config_file(), libs),
            )?;
            let pruned = if auto {
                backup::prune(&dir, ctx.config.backup.keep)
            } else {
                vec![]
            };
            journal::log(
                &ctx.db,
                "user",
                None,
                "backup.done",
                &json!({ "archive": r.archive, "bytes": r.bytes, "libraries": libs, "pruned": pruned.len() }),
            )?;
            if json {
                let mut v = json!(r);
                v["pruned"] = json!(pruned);
                return print_json(&v);
            }
            println!("{} ({})", r.archive, mb(r.bytes));
            println!(
                "  database, {}, game memory of {} environment(s){}",
                if r.config {
                    "config.toml"
                } else {
                    "no config.toml"
                },
                r.vaults.len(),
                if libs {
                    format!(", {} asset librar(ies)", r.libraries.len())
                } else {
                    ", asset libraries not included (--libraries)".into()
                }
            );
            if !pruned.is_empty() {
                println!(
                    "  {} older archive(s) deleted (keep = {})",
                    pruned.len(),
                    ctx.config.backup.keep
                );
            }
            Ok(())
        }
        BackupCmd::List => {
            let l = backup::list(&dir);
            if json {
                let v: Vec<_> = l
                    .iter()
                    .map(|(p, b, t)| json!({ "file": display_path(p), "bytes": b, "modified": t }))
                    .collect();
                return print_json(&json!({ "dir": display_path(&dir), "archives": v }));
            }
            if l.is_empty() {
                println!("no archive in {} (rovibe backup now)", display_path(&dir));
            }
            for (p, b, _) in l {
                println!("{:>9}  {}", mb(b), display_path(&p));
            }
            Ok(())
        }
        BackupCmd::Timer(t) => match t {
            TimerCmd::Install { print } => BACKUP_TIMER.install(&ctx, print, json),
            TimerCmd::Remove => BACKUP_TIMER.remove(json),
            TimerCmd::Status => BACKUP_TIMER.status(json),
        },
    }
}

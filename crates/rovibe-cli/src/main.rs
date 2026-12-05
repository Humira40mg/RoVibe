//! `rovibe`: every RoVibe action from the shell (and for agents and scripts), with `--json` output.
//! Without a subcommand it opens the window (`rovibe-app`). This binary must never link a GUI library.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand};
use rovibe_core::config::{Environment, FOLDER_KEYS};
use rovibe_core::util::{display_path, now};
use rovibe_core::{Ctx, Paths, games, journal};

#[derive(Parser)]
#[command(
    name = "rovibe",
    version,
    about = "Control room for multi-agent Roblox development"
)]
struct Cli {
    /// Machine-readable output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Environments: where code, assets and worlds are saved.
    #[command(subcommand)]
    Env(EnvCmd),
    /// The game registry.
    #[command(subcommand)]
    Game(GameCmd),
    /// Run the MCP server for agents on stdin/stdout.
    Mcp,
    /// Recent actions on games, Studio, locks and uploads.
    Journal {
        #[arg(long)]
        game: Option<String>,
        /// How far back: 30m, 12h, 7d…
        #[arg(long, default_value = "1d")]
        since: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Where RoVibe keeps its config, database and logs.
    Paths,
}

#[derive(Subcommand)]
enum EnvCmd {
    /// Create an environment rooted at a folder.
    Add {
        name: String,
        root: PathBuf,
        /// Make it the active environment.
        #[arg(long = "use")]
        make_active: bool,
    },
    List,
    /// Show an environment and its folders (the active one by default).
    Show {
        name: Option<String>,
    },
    /// Make an environment the active one.
    Use {
        name: String,
    },
    /// Change one folder template: game, code, worlds, backups, captures, exports or library.
    /// Relative to the root unless absolute; `{game}` is the game's folder name.
    SetFolder {
        env: String,
        key: String,
        template: String,
    },
}

#[derive(Subcommand)]
enum GameCmd {
    /// Register a game.
    Add(GameAdd),
    /// Register every subfolder of a folder as a game (skips names starting with `_` or `.`).
    Import {
        dir: PathBuf,
        #[arg(long)]
        env: Option<String>,
    },
    List {
        #[arg(long)]
        env: Option<String>,
    },
    Show {
        game: String,
    },
    Edit(GameEditArgs),
    /// Remove a game from the registry (its files are not touched).
    Rm {
        game: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args)]
struct GameAdd {
    name: String,
    #[arg(long)]
    env: Option<String>,
    /// Identifier used by commands and agents (derived from the name by default).
    #[arg(long)]
    slug: Option<String>,
    /// Existing folder to adopt as the game's folder.
    #[arg(long)]
    folder: Option<PathBuf>,
    /// Git / Rojo repository of the game's code.
    #[arg(long)]
    repo: Option<PathBuf>,
    #[arg(long)]
    universe: Option<i64>,
    #[arg(long)]
    place: Option<i64>,
    /// Persistent world file (`world.rbxl`).
    #[arg(long)]
    world: Option<PathBuf>,
    #[arg(long)]
    notes: Option<String>,
}

#[derive(Args)]
struct GameEditArgs {
    game: String,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    repo: Option<PathBuf>,
    #[arg(long)]
    universe: Option<i64>,
    #[arg(long)]
    place: Option<i64>,
    #[arg(long)]
    world: Option<PathBuf>,
    #[arg(long)]
    notes: Option<String>,
    /// Override one of the game's folders: --folder code=/path/to/repo (repeatable).
    #[arg(long = "folder", value_name = "KEY=PATH")]
    folders: Vec<String>,
    /// Clear fields: repo, universe, place, world, notes, or a folder override like folder:code (repeatable).
    #[arg(long, value_name = "FIELD")]
    clear: Vec<String>,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({ "error": format!("{e:#}") }));
            } else {
                eprintln!("rovibe: {e:#}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> anyhow::Result<()> {
    let json = cli.json;
    let Some(cmd) = cli.cmd else {
        return open_window();
    };
    match cmd {
        Cmd::Mcp => rovibe_mcp::serve_stdio(Ctx::open()?),
        Cmd::Paths => {
            let p = Paths::from_env();
            let v = serde_json::json!({
                "config": p.config_file(), "database": p.db_file(), "logs": p.logs_dir(),
            });
            if json {
                print_json(&v)
            } else {
                println!("config    {}", display_path(&p.config_file()));
                println!("database  {}", display_path(&p.db_file()));
                println!("logs      {}", display_path(&p.logs_dir()));
                Ok(())
            }
        }
        Cmd::Env(c) => env_cmd(c, json),
        Cmd::Game(c) => game_cmd(c, json),
        Cmd::Journal { game, since, limit } => {
            let ctx = Ctx::open()?;
            let game_id = match game {
                Some(g) => Some(games::get(&ctx.db, &g)?.id),
                None => None,
            };
            let entries =
                journal::recent(&ctx.db, game_id, now() - parse_duration(&since)?, limit)?;
            if json {
                return print_json(&entries);
            }
            for e in entries.iter().rev() {
                println!(
                    "{}  {:<10} {:<14} {}",
                    fmt_time(e.at),
                    e.actor,
                    e.action,
                    e.detail
                );
            }
            Ok(())
        }
    }
}

/// `rovibe` alone opens the window: `rovibe-app` next to this binary, else on PATH.
fn open_window() -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    let beside = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("rovibe-app")));
    let app = beside
        .filter(|p| p.exists())
        .unwrap_or_else(|| PathBuf::from("rovibe-app"));
    let err = std::process::Command::new(&app).exec();
    bail!(
        "cannot start {}: {err} (is rovibe-app installed?)",
        app.display()
    )
}

fn env_cmd(c: EnvCmd, json: bool) -> anyhow::Result<()> {
    let mut ctx = Ctx::open()?;
    match c {
        EnvCmd::Add {
            name,
            root,
            make_active,
        } => {
            let root = absolute(&root)?;
            if !root.is_dir() {
                std::fs::create_dir_all(&root)
                    .with_context(|| format!("creating {}", root.display()))?;
            }
            ctx.config
                .add_environment(Environment::new(&name, &root.display().to_string()))?;
            if make_active {
                ctx.config.active_environment = Some(name.clone());
            }
            ctx.save_config()?;
            env_show(&ctx, &name, json)
        }
        EnvCmd::List => {
            let active = ctx.config.default_environment().map(|e| e.name.clone());
            if json {
                let v: Vec<_> = ctx
                    .config
                    .environments
                    .iter()
                    .map(|e| serde_json::json!({ "name": e.name, "root": e.root, "active": Some(&e.name) == active.as_ref() }))
                    .collect();
                return print_json(&v);
            }
            if ctx.config.environments.is_empty() {
                println!("No environment yet. Create one: rovibe env add <name> <root-folder>");
            }
            for e in &ctx.config.environments {
                let mark = if Some(&e.name) == active.as_ref() {
                    "*"
                } else {
                    " "
                };
                println!("{mark} {:<16} {}", e.name, display_path(&e.root_path()));
            }
            Ok(())
        }
        EnvCmd::Show { name } => {
            let name = match name {
                Some(n) => n,
                None => ctx
                    .config
                    .default_environment()
                    .context("no active environment")?
                    .name
                    .clone(),
            };
            env_show(&ctx, &name, json)
        }
        EnvCmd::Use { name } => {
            if ctx.config.environment(&name).is_none() {
                bail!("unknown environment « {name} »");
            }
            ctx.config.active_environment = Some(name.clone());
            ctx.save_config()?;
            env_show(&ctx, &name, json)
        }
        EnvCmd::SetFolder { env, key, template } => {
            let e = ctx
                .config
                .environment_mut(&env)
                .with_context(|| format!("unknown environment « {env} »"))?;
            e.folders.set(&key, template)?;
            ctx.save_config()?;
            env_show(&ctx, &env, json)
        }
    }
}

fn env_show(ctx: &Ctx, name: &str, json: bool) -> anyhow::Result<()> {
    let e = ctx
        .config
        .environment(name)
        .with_context(|| format!("unknown environment « {name} »"))?;
    if json {
        return print_json(&serde_json::json!({
            "name": e.name, "root": e.root, "folders": e.folders, "library_kinds": e.library_kinds,
            "active": ctx.config.default_environment().map(|d| d.name == e.name).unwrap_or(false),
        }));
    }
    println!("{}  ({})", e.name, display_path(&e.root_path()));
    for key in FOLDER_KEYS {
        println!("  {:<9} {}", key, e.folders.get(key).unwrap_or(""));
    }
    let kinds: Vec<String> = e
        .library_kinds
        .iter()
        .map(|(k, v)| format!("{k}→{v}"))
        .collect();
    println!("  library kinds: {}", kinds.join(", "));
    Ok(())
}

fn game_cmd(c: GameCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    match c {
        GameCmd::Add(a) => {
            let g = games::add(
                &ctx.db,
                &ctx.config,
                games::NewGame {
                    name: a.name,
                    slug: a.slug,
                    environment: a.env,
                    folder: a.folder,
                    repo_path: a
                        .repo
                        .map(|p| absolute(&p))
                        .transpose()?
                        .map(|p| p.display().to_string()),
                    universe_id: a.universe,
                    place_id: a.place,
                    world_path: a
                        .world
                        .map(|p| absolute(&p))
                        .transpose()?
                        .map(|p| p.display().to_string()),
                    notes: a.notes,
                },
            )?;
            show_game(&ctx, &g, json)
        }
        GameCmd::Import { dir, env } => {
            let mut added = vec![];
            let mut skipped = vec![];
            let mut entries: Vec<_> = std::fs::read_dir(&dir)
                .with_context(|| format!("reading {}", dir.display()))?
                .filter_map(|e| e.ok())
                .filter(|e| e.path().is_dir())
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with('_') || name.starts_with('.') {
                    continue;
                }
                let new = games::NewGame {
                    name: name.clone(),
                    environment: env.clone(),
                    folder: Some(e.path()),
                    ..Default::default()
                };
                match games::add(&ctx.db, &ctx.config, new) {
                    Ok(g) => added.push(g),
                    Err(err) => skipped
                        .push(serde_json::json!({ "folder": name, "reason": err.to_string() })),
                }
            }
            if json {
                return print_json(&serde_json::json!({ "added": added, "skipped": skipped }));
            }
            for g in &added {
                println!("added    {:<24} {}", g.slug, g.name);
            }
            for s in &skipped {
                println!(
                    "skipped  {:<24} {}",
                    s["folder"].as_str().unwrap_or(""),
                    s["reason"].as_str().unwrap_or("")
                );
            }
            Ok(())
        }
        GameCmd::List { env } => {
            let list = games::list(&ctx.db, env.as_deref())?;
            if json {
                return print_json(&list);
            }
            if list.is_empty() {
                println!(
                    "No game yet. Add one: rovibe game add <name>  (or: rovibe game import <folder>)"
                );
            }
            for g in &list {
                println!(
                    "{:<24} {:<28} {:<10} {}",
                    g.slug,
                    g.name,
                    g.environment,
                    g.universe_id
                        .map(|u| format!("universe {u}"))
                        .unwrap_or_default()
                );
            }
            Ok(())
        }
        GameCmd::Show { game } => show_game(&ctx, &games::get(&ctx.db, &game)?, json),
        GameCmd::Edit(a) => {
            let mut e = games::GameEdit {
                name: a.name,
                repo_path: a
                    .repo
                    .map(|p| absolute(&p))
                    .transpose()?
                    .map(|p| Some(p.display().to_string())),
                universe_id: a.universe.map(Some),
                place_id: a.place.map(Some),
                world_path: a
                    .world
                    .map(|p| absolute(&p))
                    .transpose()?
                    .map(|p| Some(p.display().to_string())),
                notes: a.notes.map(Some),
                folder_overrides: vec![],
            };
            for f in a.folders {
                let (k, v) = f.split_once('=').context("--folder expects KEY=PATH")?;
                e.folder_overrides.push((
                    k.to_string(),
                    Some(absolute(&PathBuf::from(v))?.display().to_string()),
                ));
            }
            for c in a.clear {
                match c.as_str() {
                    "repo" => e.repo_path = Some(None),
                    "universe" => e.universe_id = Some(None),
                    "place" => e.place_id = Some(None),
                    "world" => e.world_path = Some(None),
                    "notes" => e.notes = Some(None),
                    other => match other.strip_prefix("folder:") {
                        Some(k) => e.folder_overrides.push((k.to_string(), None)),
                        None => bail!("cannot clear « {other} »"),
                    },
                }
            }
            let g = games::edit(&ctx.db, &a.game, e)?;
            show_game(&ctx, &g, json)
        }
        GameCmd::Rm { game, yes } => {
            if !yes {
                bail!(
                    "this removes « {game} » from the registry (files are kept); add --yes to confirm"
                );
            }
            let g = games::remove(&ctx.db, &game)?;
            if json {
                print_json(&g)
            } else {
                println!("removed {} ({})", g.slug, g.name);
                Ok(())
            }
        }
    }
}

fn show_game(ctx: &Ctx, g: &games::Game, json: bool) -> anyhow::Result<()> {
    let folders = games::folders(&ctx.config, g);
    if json {
        return print_json(&serde_json::json!({ "game": g, "folders": folders }));
    }
    println!("{}  ({})", g.name, g.slug);
    println!("  environment  {}", g.environment);
    let opt = |v: Option<i64>| v.map(|x| x.to_string()).unwrap_or_else(|| "—".into());
    println!("  universe     {}", opt(g.universe_id));
    println!("  place        {}", opt(g.place_id));
    println!("  world        {}", g.world_path.as_deref().unwrap_or("—"));
    for (k, p) in &folders {
        let exists = if p.exists() { "" } else { "  (missing)" };
        println!("  {:<12} {}{exists}", k, display_path(p));
    }
    if let Some(n) = &g.notes {
        println!("  notes        {n}");
    }
    Ok(())
}

fn print_json<T: serde::Serialize>(v: &T) -> anyhow::Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

fn absolute(p: &std::path::Path) -> anyhow::Result<PathBuf> {
    let p = rovibe_core::util::expand_tilde(&p.to_string_lossy());
    Ok(if p.is_absolute() {
        p
    } else {
        std::env::current_dir()?.join(p)
    })
}

/// `30m`, `12h`, `7d`, `90s` → seconds.
fn parse_duration(s: &str) -> anyhow::Result<i64> {
    let s = s.trim();
    let (num, unit) = s.split_at(s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len()));
    let n: i64 = num
        .parse()
        .with_context(|| format!("bad duration « {s} »"))?;
    Ok(n * match unit {
        "" | "s" => 1,
        "m" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => bail!("bad duration unit in « {s} » (use s, m, h or d)"),
    })
}

/// UTC `YYYY-MM-DD HH:MM` without pulling a date library.
fn fmt_time(t: i64) -> String {
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    // Civil-from-days (Howard Hinnant).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_dates() {
        assert_eq!(parse_duration("90").unwrap(), 90);
        assert_eq!(parse_duration("30m").unwrap(), 1800);
        assert_eq!(parse_duration("7d").unwrap(), 604800);
        assert!(parse_duration("3w").is_err());
        assert_eq!(fmt_time(0), "1970-01-01 00:00");
        assert_eq!(fmt_time(1_796_475_600), "2026-12-05 13:00");
    }
}

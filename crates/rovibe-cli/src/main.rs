//! `rovibe`: every RoVibe action from the shell (and for agents and scripts), with `--json` output.
//! Without a subcommand it opens the window (`rovibe-app`). This binary must never link a GUI library.

use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, bail};
use clap::{Args, Parser, Subcommand};
use rovibe_core::config::{Environment, FOLDER_KEYS};
use rovibe_core::util::{display_path, now};
use rovibe_core::{Ctx, Paths, games, journal};

mod agent_cmd;
mod assets_cmd;
mod backup_cmd;
mod blender_cmd;
mod check_cmd;
mod cloud_cmd;
mod daily_timer;
mod discord_actions;
mod discord_cmd;
mod feedback_cmd;
mod gdd_cmd;
mod live_cmd;
mod locks_cmd;
mod map_cmd;
mod memory_cmd;
mod skills_cmd;
mod stats_cmd;
mod team_cmd;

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
    /// Agents: Claude Code sessions working on your games.
    #[command(subcommand)]
    Agent(agent_cmd::AgentCmd),
    /// Optional setup of other tools (Claude Code hooks).
    #[command(subcommand)]
    Setup(agent_cmd::SetupCmd),
    /// Studio and GPU locks shared by agents.
    #[command(subcommand)]
    Lock(locks_cmd::LockCmd),
    /// Open games in Roblox Studio, world backups.
    #[command(subcommand)]
    Studio(locks_cmd::StudioCmd),
    /// The asset library: search, import, previews, Roblox ids, backups.
    #[command(subcommand)]
    Assets(assets_cmd::AssetsCmd),
    /// Game memory: Markdown notes (an Obsidian vault) on systems, modules, decisions and lessons.
    #[command(subcommand)]
    Memory(memory_cmd::MemoryCmd),
    /// The team: employees who last, learn your ways (their playbook) and report to you; coffee breaks.
    #[command(subcommand)]
    Team(team_cmd::TeamCmd),
    /// Check a game's code the way agents must before saying they are done: types (luau-lsp), lint
    /// (selene), format (stylua), build (rojo).
    Check(check_cmd::CheckArgs),
    /// The game map: scripts, remotes, saved data, tags and attributes, and the problems they show;
    /// `rovibe map lint` checks the world file.
    Map(map_cmd::MapArgs),
    /// Look up the Roblox API: a class, a member, an enum.
    Api(map_cmd::ApiArgs),
    /// The library: agent skills as books on shelves, lent to employees, retouched by them.
    #[command(subcommand)]
    Skills(skills_cmd::SkillsCmd),
    /// The Stats module in your games, annotations, API keys.
    #[command(subcommand)]
    Stats(stats_cmd::StatsCmd),
    /// Open Cloud actions with the optional agent-cloud key: Luau tests in the cloud, game events,
    /// icon and thumbnails.
    #[command(subcommand)]
    Cloud(cloud_cmd::CloudCmd),
    /// Real-time stats computed by RoVibe from what the games send: players online, sessions,
    /// new players, bounce, D1/D7/D30, funnels, events, economy.
    #[command(subcommand)]
    Live(live_cmd::LiveCmd),
    /// Players' feedback sent by the games (Feedback module): read, sort, reply, reward.
    #[command(subcommand)]
    Feedback(feedback_cmd::FeedbackCmd),
    /// RoVibe's shared headless Blender: status, start/stop, run Python, render, view a library model.
    #[command(subcommand)]
    Blender(blender_cmd::BlenderCmd),
    /// Back up RoVibe's database, config and game memory (and, optionally, the asset libraries).
    #[command(subcommand)]
    Backup(backup_cmd::BackupCmd),
    /// Optional local push-to-talk (whisper.cpp): check the setup, record, transcribe.
    #[command(subcommand)]
    Voice(VoiceCmd),
    /// The game design interview: questions, answers, the AI's drafts and reviews, and the game design
    /// document it writes into the game's docs folder.
    #[command(subcommand)]
    Gdd(gdd_cmd::GddCmd),
    /// Upload the game's world with its code merged in (or --file) to Roblox as a Saved version, refused
    /// without any script: stored, openable in Studio, never given to players. Publishing to players is only done by you, in the window (Ctrl+Shift+P).
    PublishSaved {
        #[arg(long)]
        game: String,
        /// A .rbxl or .rbxlx file (default: the game's world file).
        #[arg(long)]
        file: Option<PathBuf>,
        /// Send even though the place on Roblox has work the world does not have, erasing it (see
        /// `rovibe cloud check`). Yours only: refused to agents.
        #[arg(long)]
        overwrite_cloud: bool,
        /// Send even though agents are working on the game (the upload takes their unfinished code).
        #[arg(long)]
        while_agents_work: bool,
    },
    /// MCP servers served by `rovibe gateway`.
    #[command(subcommand, name = "mcp-servers")]
    McpServers(assets_cmd::ServersCmd),
    /// Run the MCP server for agents on stdin/stdout.
    Mcp {
        /// The orchestrator's tools instead (start agents, give them tasks): for the Discord bot.
        #[arg(long)]
        orchestrator: bool,
    },
    /// The Discord bot: talk to an orchestrator that runs your agents, from anywhere.
    #[command(subcommand)]
    Discord(discord_cmd::DiscordCmd),
    /// RoVibe's MCP gateway on stdin/stdout (servers registered with `rovibe mcp-servers add`).
    Gateway {
        #[command(subcommand)]
        cmd: Option<GatewayCmd>,
    },
    /// Recent actions on games, Studio, locks and uploads.
    /// Is everything RoVibe relies on installed and answering (Claude Code, code checks, Studio's MCP
    /// server and RoVibe's plugin, Blender, search by meaning, disk space)?
    Health,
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
    /// The Roblox account shown in the window (name and avatar headshot).
    #[command(subcommand)]
    Account(AccountCmd),
}

#[derive(Subcommand)]
enum AccountCmd {
    /// The account: from `[roblox] account`, else the owner of the first API key (cached 12 h).
    Show {
        /// Ask Roblox again instead of using the cache.
        #[arg(long)]
        refresh: bool,
    },
    /// Use this Roblox username or user id (checked on Roblox first).
    Set { account: String },
    /// Forget the setting: the owner of the first API key is shown again.
    Clear,
}

#[derive(Subcommand)]
enum GatewayCmd {
    /// Server processes started by gateways, still running.
    Status,
    /// Stop the GPU-heavy servers of every gateway.
    FreeVram,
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
    /// Put the scripts of the game's code folder into its world file (backed up first), as RoVibe does
    /// when it opens the world in Studio, so a test in the world runs the current code. Close the world
    /// in Studio first: its next save would undo this.
    InjectCode {
        game: String,
    },
    /// Import a place built directly in Studio (.rbxl / .rbxlx) as a new Luau game (--name), or into a
    /// game already registered (--into): its scripts become a Rojo project, the rest stays in the world
    /// file. The original file is never modified.
    ImportPlace {
        file: PathBuf,
        /// Name of the new game.
        #[arg(long, required_unless_present = "into", conflicts_with = "into")]
        name: Option<String>,
        /// A game already registered (added with only its link, for example): its code folder must
        /// have no code yet and it must have no world file.
        #[arg(long, conflicts_with_all = ["env", "slug"])]
        into: Option<String>,
        #[arg(long)]
        env: Option<String>,
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        universe: Option<i64>,
        #[arg(long)]
        place: Option<i64>,
        /// The game's Roblox link or place id (fills --place and --universe).
        #[arg(long, conflicts_with_all = ["universe", "place"])]
        link: Option<String>,
        /// A context document for the game's agents, copied into its docs folder. Repeat for several.
        #[arg(long = "doc", value_name = "FILE")]
        docs: Vec<PathBuf>,
    },
    /// List, add or remove a game's context documents (game design, story, art direction…): files in
    /// its docs folder that its agents get when they start. Removed ones move to `.rovibe-removed/`.
    Docs {
        game: String,
        /// Files or folders to copy into the docs folder.
        #[arg(long, num_args = 1.., value_name = "FILE")]
        add: Vec<PathBuf>,
        /// A document to take away (its name as listed).
        #[arg(long, value_name = "NAME")]
        rm: Vec<String>,
    },
    /// Choose the language of a game's code (luau or roblox-ts): installs the matching skill and
    /// agent notes in its code folder, starts the project of a roblox-ts game that has no code yet, and
    /// switches TypeScript tooling off for Luau games. Existing code is not converted.
    SetLanguage {
        game: String,
        language: String,
    },
    /// Archive a game: hidden from the window's list, its running agents stopped. Its folders, memory,
    /// team and conversations are kept; `unarchive` brings it back as it was.
    Archive {
        game: String,
    },
    /// Bring an archived game back.
    Unarchive {
        game: String,
    },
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
    /// A game already on Roblox: its link (roblox.com/games/… or a Creator Dashboard link) or place id.
    /// Fills --place and --universe.
    #[arg(long, conflicts_with_all = ["universe", "place"])]
    link: Option<String>,
    /// Persistent world file (`world.rbxl`).
    #[arg(long)]
    world: Option<PathBuf>,
    #[arg(long)]
    notes: Option<String>,
    /// Language of its code: roblox-ts (TypeScript) or luau. A game made from nothing (no folder, repo,
    /// world or Roblox id) is in roblox-ts unless you say otherwise.
    #[arg(long, value_parser = games::LANGUAGES)]
    language: Option<String>,
    /// A context document for the game's agents (game design, story, art direction…), copied into
    /// its docs folder. Repeat for several.
    #[arg(long = "doc", value_name = "FILE")]
    docs: Vec<PathBuf>,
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
    /// The game's Roblox link or place id (fills --place and --universe).
    #[arg(long, conflicts_with_all = ["universe", "place"])]
    link: Option<String>,
    #[arg(long)]
    world: Option<PathBuf>,
    #[arg(long)]
    notes: Option<String>,
    /// Its colour on tiles and in the sidebar, like #e66100 (clear it with --clear color: automatic).
    #[arg(long)]
    color: Option<String>,
    /// Override one of the game's folders: --folder code=/path/to/repo (repeatable).
    #[arg(long = "folder", value_name = "KEY=PATH")]
    folders: Vec<String>,
    /// Clear fields: repo, universe, place, world, notes, color, or a folder override like folder:code (repeatable).
    #[arg(long, value_name = "FIELD")]
    clear: Vec<String>,
}

fn main() -> ExitCode {
    // Like other Unix tools, end quietly when the reader of stdout goes away (`rovibe … | head`).
    // SAFETY: called first, before any other thread exists.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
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
        Cmd::Mcp {
            orchestrator: false,
        } => rovibe_mcp::serve_stdio(Ctx::open()?),
        Cmd::Mcp { orchestrator: true } => rovibe_mcp::orchestrator::serve_stdio(Ctx::open()?),
        Cmd::Discord(c) => discord_cmd::discord_cmd(c, json),
        Cmd::Gateway { cmd: None } => rovibe_mcp::gateway::serve(Ctx::open()?),
        Cmd::Gateway { cmd: Some(c) } => {
            let ctx = Ctx::open()?;
            let list = match c {
                GatewayCmd::Status => rovibe_core::servers::live_instances(&ctx.db, now())?,
                GatewayCmd::FreeVram => {
                    let s = rovibe_core::servers::free_vram(&ctx.db, None, now())?;
                    journal::log(
                        &ctx.db,
                        "user",
                        None,
                        "gpu.free_vram",
                        &serde_json::json!({ "stopped": s.iter().map(|i| i.server.clone()).collect::<Vec<_>>() }),
                    )?;
                    s
                }
            };
            if json {
                return print_json(&list);
            }
            if list.is_empty() {
                println!("no server running");
            }
            for i in list {
                println!(
                    "{:<14} pid {:<8} gateway {:<8} {}since {}",
                    i.server,
                    i.pid,
                    i.gateway_pid,
                    i.vram_mb
                        .map(|v| format!("gpu {v} MB  "))
                        .unwrap_or_default(),
                    fmt_time(i.started_at)
                );
            }
            Ok(())
        }
        Cmd::PublishSaved {
            game,
            file,
            overwrite_cloud,
            while_agents_work,
        } => {
            let ctx = Ctx::open()?;
            let g = games::get(&ctx.db, &game)?;
            let actor = assets_cmd::actor();
            let agent = actor.starts_with("agent:");
            anyhow::ensure!(
                !(agent && (overwrite_cloud || while_agents_work)),
                "only the user can overwrite the cloud or publish while others work: tell them (agent_status)"
            );
            let me = agent
                .then(|| std::env::var("ROVIBE_AGENT_ID").ok())
                .flatten()
                .and_then(|s| s.parse::<i64>().ok());
            let busy = rovibe_core::drift::busy(&ctx.db, g.id, me, None)?;
            if !busy.is_empty() && !while_agents_work {
                anyhow::bail!(
                    "{} {} at work on « {} »: an upload sends the whole world and code folder, their unfinished \
                     work included. Wait until they are done{}",
                    busy.join(", "),
                    if busy.len() > 1 { "are" } else { "is" },
                    g.name,
                    if agent {
                        " and tell the user (agent_status)"
                    } else {
                        ", or pass --while-agents-work"
                    }
                );
            }
            let r = rovibe_core::places::publish_saved(
                &ctx.paths,
                &ctx.config,
                &g,
                file.as_deref(),
                rovibe_core::places::UploadOpts { overwrite_cloud },
            );
            match r {
                Ok(u) => {
                    let mut detail = serde_json::to_value(&u)?;
                    if !busy.is_empty() {
                        detail["while_agents_work"] = serde_json::json!(busy);
                    }
                    journal::log(&ctx.db, &actor, Some(g.id), "place.saved", &detail)?;
                    if json {
                        return print_json(&u);
                    }
                    if let Some(code) = &u.code {
                        println!(
                            "{} + code {}{}",
                            u.world.display(),
                            code.display(),
                            if u.reused { " (unchanged, reused)" } else { "" }
                        );
                    }
                    println!(
                        "{} → place {}: saved version {} ({} scripts, {:.1} MB), not published",
                        u.file.display(),
                        u.place_id,
                        u.version.as_deref().unwrap_or("?"),
                        u.scripts,
                        u.size_bytes as f64 / 1048576.0
                    );
                    Ok(())
                }
                Err(e) => {
                    journal::log(
                        &ctx.db,
                        &actor,
                        Some(g.id),
                        "place.saved_failed",
                        &serde_json::json!({ "error": format!("{e:#}") }),
                    )?;
                    Err(e)
                }
            }
        }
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
        Cmd::Agent(c) => agent_cmd::agent_cmd(c, json),
        Cmd::Setup(c) => agent_cmd::setup_cmd(c, json),
        Cmd::Lock(c) => locks_cmd::lock_cmd(c, json),
        Cmd::Studio(c) => locks_cmd::studio_cmd(c, json),
        Cmd::Assets(c) => assets_cmd::assets_cmd(c, json),
        Cmd::Memory(c) => memory_cmd::memory_cmd(c, json),
        Cmd::Team(c) => team_cmd::team_cmd(c, json),
        Cmd::Skills(c) => skills_cmd::skills_cmd(c, json),
        Cmd::Check(c) => check_cmd::check_cmd(c, json),
        Cmd::Map(c) => map_cmd::map_cmd(c, json),
        Cmd::Api(c) => map_cmd::api_cmd(c),
        Cmd::Stats(c) => stats_cmd::stats_cmd(c, json),
        Cmd::Cloud(c) => cloud_cmd::cloud_cmd(c, json),
        Cmd::Live(c) => live_cmd::live_cmd(c, json),
        Cmd::Feedback(c) => feedback_cmd::feedback_cmd(c, json),
        Cmd::Blender(c) => blender_cmd::blender_cmd(c, json),
        Cmd::Backup(c) => backup_cmd::backup_cmd(c, json),
        Cmd::Voice(c) => voice_cmd(c, json),
        Cmd::Gdd(c) => gdd_cmd::gdd_cmd(c, json),
        Cmd::Account(c) => account_cmd(c, json),
        Cmd::McpServers(c) => assets_cmd::servers_cmd(c, json),
        Cmd::Health => {
            let ctx = Ctx::open()?;
            let items = rovibe_core::health::check(&ctx.config, &ctx.paths, Some(&ctx.db));
            if json {
                return print_json(&items);
            }
            let mut group = "";
            for i in &items {
                if i.group != group {
                    group = i.group;
                    println!("\n{group}");
                }
                let mark = match i.level {
                    rovibe_core::health::Level::Ok => "ok  ",
                    rovibe_core::health::Level::Warn => "warn",
                    rovibe_core::health::Level::Bad => "BAD ",
                    rovibe_core::health::Level::Off => "off ",
                };
                let fix = i
                    .fix
                    .as_ref()
                    .map(|(_, a)| format!("  → rovibe {}", a.join(" ")))
                    .unwrap_or_default();
                println!("  {mark} {}: {}{fix}", i.name, i.detail);
            }
            Ok(())
        }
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
            let (place, universe) = match &a.link {
                Some(l) => {
                    let (p, u) = rovibe_core::places::resolve_link(l)?;
                    (Some(p), Some(u))
                }
                None => (a.place, a.universe),
            };
            let from_nothing = a.folder.is_none()
                && a.repo.is_none()
                && a.world.is_none()
                && place.is_none()
                && universe.is_none();
            let language = a.language.or_else(|| {
                from_nothing.then(|| rovibe_core::langsetup::DEFAULT_LANGUAGE.to_string())
            });
            let mut g = games::add(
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
                    universe_id: universe,
                    place_id: place,
                    world_path: a
                        .world
                        .map(|p| absolute(&p))
                        .transpose()?
                        .map(|p| p.display().to_string()),
                    notes: a.notes,
                },
            )?;
            if let Some(l) = &language {
                g = rovibe_core::langsetup::choose(&ctx.db, &ctx.config, &g, l)?.0;
            }
            if !a.docs.is_empty() {
                let docs: Vec<PathBuf> = a
                    .docs
                    .iter()
                    .map(|p| absolute(p))
                    .collect::<Result<_, _>>()?;
                rovibe_core::docs::add(Some(&ctx.db), &ctx.config, &g, &docs)?;
            }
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
                    "{:<24} {:<28} {:<10} {}{}",
                    g.slug,
                    g.name,
                    g.environment,
                    g.universe_id
                        .map(|u| format!("universe {u}"))
                        .unwrap_or_default(),
                    if g.is_archived() { "  (archived)" } else { "" }
                );
            }
            Ok(())
        }
        GameCmd::Show { game } => show_game(&ctx, &games::get(&ctx.db, &game)?, json),
        GameCmd::Edit(a) => {
            let (place, universe) = match &a.link {
                Some(l) => {
                    let (p, u) = rovibe_core::places::resolve_link(l)?;
                    (Some(p), Some(u))
                }
                None => (a.place, a.universe),
            };
            let mut e = games::GameEdit {
                name: a.name,
                repo_path: a
                    .repo
                    .map(|p| absolute(&p))
                    .transpose()?
                    .map(|p| Some(p.display().to_string())),
                universe_id: universe.map(Some),
                place_id: place.map(Some),
                world_path: a
                    .world
                    .map(|p| absolute(&p))
                    .transpose()?
                    .map(|p| Some(p.display().to_string())),
                notes: a.notes.map(Some),
                folder_overrides: vec![],
                color: a.color.map(Some),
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
                    "color" => e.color = Some(None),
                    other => match other.strip_prefix("folder:") {
                        Some(k) => e.folder_overrides.push((k.to_string(), None)),
                        None => bail!("cannot clear « {other} »"),
                    },
                }
            }
            let g = games::edit(&ctx.db, &a.game, e)?;
            show_game(&ctx, &g, json)
        }
        GameCmd::InjectCode { game } => {
            let g = games::get(&ctx.db, &game)?;
            let r = rovibe_core::place_build::inject_code(&ctx.db, &ctx.config, &g)?;
            if let Some(i) = &r {
                journal::log(
                    &ctx.db,
                    &assets_cmd::actor(),
                    Some(g.id),
                    "world.code_injected",
                    &serde_json::to_value(i)?,
                )?;
            }
            if json {
                return print_json(&serde_json::json!({ "injected": r }));
            }
            match r {
                Some(i) => println!(
                    "{}: {} of {} scripts updated from the code folder{}",
                    i.world.display(),
                    i.scripts_changed,
                    i.scripts,
                    i.backup
                        .map(|b| format!(" (backup {})", b.display()))
                        .unwrap_or_default()
                ),
                None => println!(
                    "nothing to do: the world already has the code's scripts (or the game has no Rojo project)"
                ),
            }
            Ok(())
        }
        GameCmd::ImportPlace {
            file,
            name,
            into,
            env,
            slug,
            universe,
            place,
            link,
            docs,
        } => {
            let (place, universe) = match &link {
                Some(l) => {
                    let (p, u) = rovibe_core::places::resolve_link(l)?;
                    (Some(p), Some(u))
                }
                None => (place, universe),
            };
            let file = absolute(&file)?;
            anyhow::ensure!(file.is_file(), "no file at {}", file.display());
            // A new game is removed again if the import fails; an existing one is left as it was.
            let (g, created) = match &into {
                Some(key) => {
                    let mut g = games::get(&ctx.db, key)?;
                    if place.is_some() || universe.is_some() {
                        g = games::edit(
                            &ctx.db,
                            &g.slug,
                            games::GameEdit {
                                universe_id: universe.map(Some),
                                place_id: place.map(Some),
                                ..Default::default()
                            },
                        )?;
                    }
                    (g, false)
                }
                None => (
                    games::add(
                        &ctx.db,
                        &ctx.config,
                        games::NewGame {
                            name: name.unwrap_or_default(),
                            slug,
                            environment: env,
                            universe_id: universe,
                            place_id: place,
                            ..Default::default()
                        },
                    )?,
                    true,
                ),
            };
            let folders = games::folders(&ctx.config, &g);
            let code = folders
                .get("code")
                .cloned()
                .context("the environment has no code folder")?;
            let world = games::world_file(&ctx.config, &g).context("no worlds folder")?;
            let backups = folders
                .get("backups")
                .cloned()
                .unwrap_or_else(|| world.with_file_name("backups"));
            let report = match rovibe_core::place_import::import_place(
                &file, &code, &world, &backups, &g.slug,
            ) {
                Ok(r) => r,
                Err(e) => {
                    if created {
                        games::remove(&ctx.db, &g.slug)?;
                    }
                    return Err(e);
                }
            };
            let g = games::set_language(&ctx.db, &g.slug, "luau")?;
            rovibe_core::langsetup::apply(&ctx.config, &code, "luau")?;
            journal::log(
                &ctx.db,
                "user",
                Some(g.id),
                "game.import_place",
                &serde_json::json!({ "source": file, "scripts": report.scripts_extracted,
                                     "left_in_world": report.left_in_world.len() }),
            )?;
            if !docs.is_empty() {
                let docs: Vec<PathBuf> =
                    docs.iter().map(|p| absolute(p)).collect::<Result<_, _>>()?;
                rovibe_core::docs::add(Some(&ctx.db), &ctx.config, &g, &docs)?;
            }
            // The analytics module (plan §7.1); never fails the import either.
            let instrumented = if ctx.config.stats.instrument_on_import {
                Some(
                    rovibe_core::instrument::install(&ctx.db, &ctx.config, &g)
                        .map_err(|e| format!("{e:#}")),
                )
            } else {
                None
            };
            // Map the extracted modules into the game memory; never fails the import.
            let memory = if ctx.config.memory.scan_on_import {
                Some(
                    rovibe_core::memscan::scan(&ctx.db, &ctx.config, &g.slug)
                        .map_err(|e| format!("{e:#}")),
                )
            } else {
                None
            };
            if json {
                let instrumented = instrumented.map(|m| match m {
                    Ok(r) => serde_json::json!(r),
                    Err(e) => serde_json::json!({ "error": e }),
                });
                let memory = memory.map(|m| match m {
                    Ok(r) => serde_json::json!(r),
                    Err(e) => serde_json::json!({ "error": e }),
                });
                return print_json(
                    &serde_json::json!({ "game": g, "report": report, "memory": memory,
                                                    "stats_module": instrumented }),
                );
            }
            println!("imported « {} » as {} (Luau, Rojo)", g.name, g.slug);
            println!(
                "  {} scripts → {}",
                report.scripts_extracted,
                display_path(&code.join("src"))
            );
            println!("  world      → {}", display_path(&report.world));
            println!(
                "  original   → {} (read-only)",
                display_path(&report.original_copy)
            );
            if !report.left_in_world.is_empty() {
                println!(
                    "  {} scripts stay inside the world (see {})",
                    report.left_in_world.len(),
                    display_path(&code.join("IMPORT.md"))
                );
            }
            match &memory {
                Some(Ok(r)) => println!(
                    "  memory     → {} module notes, {} links (rovibe memory show {}/Modules)",
                    r.modules, r.links, g.slug
                ),
                Some(Err(e)) => println!("  memory     → module map not written: {e}"),
                None => {}
            }
            match &instrumented {
                Some(Ok(r)) => {
                    println!("  stats      → {} ({})", r.module, display_path(&r.folder))
                }
                Some(Err(e)) => println!("  stats      → module not added: {e}"),
                None => {}
            }
            println!(
                "next: start an agent in {} to restructure the copy in Luau (plan §6.5, step 3)",
                display_path(&code)
            );
            Ok(())
        }
        GameCmd::Docs { game, add, rm } => {
            let g = games::get(&ctx.db, &game)?;
            if !add.is_empty() {
                let add: Vec<PathBuf> =
                    add.iter().map(|p| absolute(p)).collect::<Result<_, _>>()?;
                rovibe_core::docs::add(Some(&ctx.db), &ctx.config, &g, &add)?;
            }
            for name in &rm {
                rovibe_core::docs::remove(Some(&ctx.db), &ctx.config, &g, name)?;
            }
            let dir = rovibe_core::docs::dir(&ctx.config, &g)?;
            let list = rovibe_core::docs::list_in(&dir)?;
            if json {
                return print_json(&serde_json::json!({ "folder": dir, "docs": list }));
            }
            if list.is_empty() {
                println!(
                    "No context documents for « {} » yet. Add some: rovibe game docs {} --add design.md",
                    g.name, g.slug
                );
                return Ok(());
            }
            println!("{}", display_path(&dir));
            for d in &list {
                println!(
                    "  {:<40} {:>8}{}",
                    d.name,
                    rovibe_core::docs::human_size(d.bytes),
                    if d.readable {
                        ""
                    } else {
                        "  (convert to PDF or Markdown for agents)"
                    }
                );
            }
            Ok(())
        }
        GameCmd::SetLanguage { game, language } => {
            let g = games::get(&ctx.db, &game)?;
            let (g, changed) = rovibe_core::langsetup::choose(&ctx.db, &ctx.config, &g, &language)?;
            if json {
                return print_json(&serde_json::json!({ "game": g, "changed": changed }));
            }
            println!("{} is now a {language} game", g.slug);
            for f in changed {
                println!("  updated {}", display_path(&f));
            }
            Ok(())
        }
        GameCmd::Archive { game } => {
            let g = games::get(&ctx.db, &game)?;
            let mut stopped = vec![];
            for a in rovibe_core::agents::list(&ctx.db, true, Some(g.id))? {
                if a.is_active() {
                    rovibe_core::agents::stop(&ctx.db, &a)?;
                    stopped.push(a.name);
                }
            }
            let g = games::set_archived(&ctx.db, &g.slug, true)?;
            if json {
                return print_json(&serde_json::json!({ "game": g, "stopped": stopped }));
            }
            println!("archived {} ({})", g.slug, g.name);
            if !stopped.is_empty() {
                println!("stopped: {}", stopped.join(", "));
            }
            Ok(())
        }
        GameCmd::Unarchive { game } => {
            let g = games::set_archived(&ctx.db, &game, false)?;
            if json {
                return print_json(&g);
            }
            println!("{} ({}) is back", g.slug, g.name);
            Ok(())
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
    let docs = rovibe_core::docs::list(&ctx.config, g).unwrap_or_default();
    if json {
        return print_json(&serde_json::json!({ "game": g, "folders": folders, "docs": docs }));
    }
    println!("{}  ({})", g.name, g.slug);
    println!("  environment  {}", g.environment);
    let opt = |v: Option<i64>| v.map(|x| x.to_string()).unwrap_or_else(|| "—".into());
    println!("  universe     {}", opt(g.universe_id));
    println!("  place        {}", opt(g.place_id));
    println!("  world        {}", g.world_path.as_deref().unwrap_or("—"));
    println!("  language     {}", g.language.as_deref().unwrap_or("—"));
    println!(
        "  color        {}{}",
        g.color(),
        if g.color.is_none() {
            " (automatic)"
        } else {
            ""
        }
    );
    for (k, p) in &folders {
        let exists = if p.exists() { "" } else { "  (missing)" };
        println!("  {:<12} {}{exists}", k, display_path(p));
    }
    if let Some(n) = &g.notes {
        println!("  notes        {n}");
    }
    if !docs.is_empty() {
        let names: Vec<&str> = docs.iter().map(|d| d.name.as_str()).collect();
        println!("  documents    {}", names.join(", "));
    }
    Ok(())
}

pub(crate) fn print_json<T: serde::Serialize>(v: &T) -> anyhow::Result<()> {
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

/// UTC `YYYY-MM-DD HH:MM`.
pub(crate) fn fmt_time(t: i64) -> String {
    let (y, m, d, h, mi, _) = rovibe_core::util::civil(t);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}")
}

#[derive(Subcommand)]
enum VoiceCmd {
    /// What push-to-talk needs and what is missing.
    Check,
    /// Record the microphone for a few seconds into a WAV file (to test the recorder).
    Record {
        #[arg(long, default_value_t = 5)]
        seconds: u64,
        out: PathBuf,
    },
    /// Transcribe a WAV file (16 kHz mono) with whisper.cpp.
    Transcribe { file: PathBuf },
    /// What reading employees' replies aloud uses and lacks.
    SpeechCheck,
    /// Install the voice that reads replies aloud: Piper (about 200 MB) and its voice (about 60 MB).
    SpeechSetup {
        /// A Piper voice name, like fr_FR-tom-medium (default: [speech] voice, else the window's language).
        #[arg(long)]
        voice: Option<String>,
    },
    /// Read a text aloud (Markdown is read without its marks), to try the voice.
    Say {
        /// The text; with none, it is read from stdin.
        text: Vec<String>,
    },
}

fn account_cmd(c: AccountCmd, json: bool) -> anyhow::Result<()> {
    use rovibe_core::account;
    let mut ctx = Ctx::open()?;
    let a = match c {
        AccountCmd::Show { refresh } => account::current(&ctx.paths, &ctx.config, refresh)?,
        AccountCmd::Set { account: v } => account::set(&ctx.paths, &mut ctx.config, &v)?,
        AccountCmd::Clear => account::set(&ctx.paths, &mut ctx.config, "")?,
    };
    if json {
        return print_json(&a);
    }
    match a {
        Some(a) => {
            println!("{} (@{}) id {}", a.display_name, a.name, a.id);
            println!("source   {}", a.source);
            println!("profile  {}", a.profile_url());
            match &a.headshot {
                Some(p) => println!("headshot {}", p.display()),
                None => println!("headshot not rendered by Roblox yet"),
            }
        }
        None => println!(
            "no Roblox account: `rovibe account set <username>`, or add an API key (rovibe stats key set …)"
        ),
    }
    Ok(())
}

fn voice_cmd(c: VoiceCmd, json: bool) -> anyhow::Result<()> {
    use rovibe_core::{speech, voice};
    let ctx = Ctx::open()?;
    let v = &ctx.config.voice;
    let lang = rovibe_core::i18n::normalize(&ctx.config.ui.language).unwrap_or("en");
    match c {
        VoiceCmd::Check => {
            let r = voice::check(v);
            if json {
                return print_json(&r);
            }
            let show = |o: &Option<String>| o.clone().unwrap_or_else(|| "missing".into());
            println!("push-to-talk {}", if r.enabled { "on" } else { "off" });
            println!("key          {}", r.key);
            println!("recorder     {}", show(&r.recorder));
            if r.engine == "voxtral" {
                use rovibe_core::voxtral;
                println!("engine       Voxtral (llama.cpp server)");
                println!("server       {}", show(&r.whisper));
                println!("model        {}", show(&r.model));
                println!(
                    "mmproj       {}",
                    show(&voxtral::mmproj(&v.voxtral).map(|p| p.display().to_string()))
                );
                println!(
                    "listening    {} ({})",
                    v.voxtral.url.trim(),
                    match voxtral::health(&v.voxtral) {
                        voxtral::Health::Ready => "ready",
                        voxtral::Health::Waiting => "loading or busy",
                        voxtral::Health::Nobody => "nothing yet: RoVibe starts it when you dictate",
                    }
                );
            } else {
                if voice::uses_voxtral(v) {
                    println!("engine       {}", r.engine);
                }
                println!("whisper.cpp  {}", show(&r.whisper));
                println!("model        {}", show(&r.model));
            }
            println!("language     {}", r.language);
            for m in &r.missing {
                println!("- {m}");
            }
            Ok(())
        }
        VoiceCmd::SpeechCheck => {
            let r = speech::check(&ctx.config.speech, &ctx.paths, lang);
            if json {
                return print_json(&r);
            }
            let show = |o: &Option<String>| o.clone().unwrap_or_else(|| "missing".into());
            println!("engine      {}", r.engine);
            println!(
                "speaks with {}",
                r.speaks_with.as_deref().unwrap_or("nothing")
            );
            println!("piper       {}", show(&r.piper));
            println!("voice       {} ({})", r.voice, show(&r.voice_file));
            println!("player      {}", show(&r.player));
            println!("espeak-ng   {}", show(&r.espeak));
            for m in &r.missing {
                println!("- {m}");
            }
            Ok(())
        }
        VoiceCmd::SpeechSetup { voice } => {
            let r = speech::setup(
                &ctx.config.speech,
                &ctx.paths,
                lang,
                voice.as_deref(),
                |m| {
                    if !json {
                        println!("{m}");
                    }
                },
            )?;
            if json {
                return print_json(&r);
            }
            println!("piper {}", r.piper);
            println!("voice {} ({})", r.voice, r.voice_file);
            if voice.is_some_and(|v| v != ctx.config.speech.voice) {
                println!("to use it: [speech] voice = \"{}\" in config.toml", r.voice);
            }
            Ok(())
        }
        VoiceCmd::Say { text } => {
            let text = if text.is_empty() {
                std::io::read_to_string(std::io::stdin())?
            } else {
                text.join(" ")
            };
            speech::speak(&ctx.config.speech, &ctx.paths, lang, &text)?
                .wait(std::time::Duration::from_secs(600))
        }
        VoiceCmd::Record { seconds, out } => {
            let out = absolute(&out)?;
            let child = voice::start(v, &out)?;
            if !json {
                println!("recording {seconds} s…");
            }
            std::thread::sleep(std::time::Duration::from_secs(seconds.clamp(1, 60)));
            voice::stop(child);
            let bytes = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
            if json {
                return print_json(&serde_json::json!({ "file": out, "bytes": bytes }));
            }
            println!("{} ({bytes} bytes)", display_path(&out));
            Ok(())
        }
        VoiceCmd::Transcribe { file } => {
            // A Voxtral server an earlier command started and nobody used since stops now.
            rovibe_core::voxtral::stop_idle(&v.voxtral, false);
            let text = voice::transcribe(v, &absolute(&file)?)?;
            if json {
                return print_json(&serde_json::json!({ "text": text }));
            }
            println!("{text}");
            Ok(())
        }
    }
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

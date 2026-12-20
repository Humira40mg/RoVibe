//! `rovibe check …`: the checks an agent's work must pass (checks.rs), from the command line. Agents of
//! any CLI can run it; Claude Code agents also get it through hooks (`rovibe check hook`).

use std::io::Read;
use std::path::PathBuf;

use anyhow::Context;
use clap::{Args, Subcommand};
use rovibe_core::util::now;
use rovibe_core::{Ctx, checks, games};
use serde_json::json;

use crate::print_json;

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct CheckArgs {
    #[command(subcommand)]
    cmd: Option<CheckSub>,
    /// A file or folder of a Rojo project (default: the current folder, or the game's code folder).
    target: Option<PathBuf>,
    /// Check this game's code folder.
    #[arg(long)]
    game: Option<String>,
    /// Which checks: types, lint, format, build (default: all four).
    #[arg(long, value_delimiter = ',')]
    only: Vec<String>,
    /// At most this many problems listed.
    #[arg(long, default_value_t = 40)]
    max: usize,
}

#[derive(Subcommand)]
pub enum CheckSub {
    /// Get a project ready: Roblox API types for luau-lsp, a selene.toml when there is none, and the
    /// list of tools found or missing.
    Setup {
        target: Option<PathBuf>,
        #[arg(long)]
        game: Option<String>,
    },
    /// Claude Code hook of RoVibe's agents (reads the hook's JSON on stdin).
    #[command(hide = true)]
    Hook {
        #[arg(long)]
        agent: i64,
    },
}

/// The project folder a command is about.
fn project(ctx: &Ctx, target: Option<PathBuf>, game: Option<String>) -> anyhow::Result<PathBuf> {
    let start = match (target, game) {
        (Some(t), _) => rovibe_core::util::expand_tilde(&t.to_string_lossy()),
        (None, Some(g)) => {
            let g = games::get(&ctx.db, &g)?;
            games::folders(&ctx.config, &g)
                .get("code")
                .cloned()
                .context("this game has no code folder")?
        }
        (None, None) => std::env::current_dir()?,
    };
    let start = std::fs::canonicalize(&start).unwrap_or(start);
    checks::project_root(&start, None).with_context(|| {
        format!(
            "no Rojo project (default.project.json) at or above {}",
            start.display()
        )
    })
}

pub fn check_cmd(a: CheckArgs, json: bool) -> anyhow::Result<()> {
    match a.cmd {
        Some(CheckSub::Hook { agent }) => {
            // Runs inside an agent's turn: never fail it.
            if let Err(e) = hook(agent) {
                eprintln!("rovibe check hook: {e:#}");
            }
            Ok(())
        }
        Some(CheckSub::Setup { target, game }) => {
            let ctx = Ctx::open()?;
            // Tools and API types need no project: outside one (and without --game or a target), only the
            // project part is skipped.
            let asked = target.is_some() || game.is_some();
            let root = match project(&ctx, target, game) {
                Ok(r) => Some(r),
                Err(e) if asked => return Err(e),
                Err(_) => None,
            };
            let tools = checks::tools(&ctx.config, &ctx.paths);
            let written = match &root {
                Some(r) => checks::setup_project(r)?,
                None => vec![],
            };
            let defs = checks::ensure_defs(&tools, true);
            let found = [
                ("luau-lsp", &tools.luau_lsp),
                ("selene", &tools.selene),
                ("stylua", &tools.stylua),
                ("rojo", &tools.rojo),
                ("luauperf", &tools.luauperf),
                ("lune", &tools.lune),
                ("blink", &tools.blink),
            ];
            if json {
                return print_json(&json!({
                    "project": root,
                    "written": written,
                    "roblox_types": defs.as_ref().map_err(|e| format!("{e:#}")),
                    "tools": found.iter().map(|(n, p)| (n.to_string(), json!(p))).collect::<serde_json::Map<_, _>>(),
                }));
            }
            match &root {
                Some(r) => println!("project {}", r.display()),
                None => println!(
                    "not in a Rojo project: tools and Roblox API types only (--game <game> also sets up its code folder)"
                ),
            }
            for f in &written {
                println!("wrote {}", f.display());
            }
            match &defs {
                Ok(f) => println!("Roblox API types: {}", f.display()),
                Err(e) => println!("Roblox API types: {e:#}"),
            }
            for (n, p) in found {
                match p {
                    Some(p) => println!("{n}: {}", p.display()),
                    None => println!("{n}: missing — {}", checks::install_hint(n)),
                }
            }
            Ok(())
        }
        None => {
            let ctx = Ctx::open()?;
            let target = a.target.clone();
            let root = project(&ctx, a.target, a.game)?;
            let which = if a.only.is_empty() {
                checks::CODE_CHECKS.iter().map(|s| s.to_string()).collect()
            } else {
                checks::parse_list(&a.only)?
            };
            let files = target
                .map(|t| rovibe_core::util::expand_tilde(&t.to_string_lossy()))
                .filter(|t| t.is_file())
                .map(|t| vec![std::fs::canonicalize(&t).unwrap_or(t)]);
            let tools = checks::tools(&ctx.config, &ctx.paths);
            let r = checks::run(&tools, &ctx.paths, &root, &which, files.as_deref());
            if json {
                print_json(&r)?;
            } else {
                println!("{}", r.text(a.max));
            }
            if !r.ok() {
                std::process::exit(1);
            }
            Ok(())
        }
    }
}

fn hook(agent: i64) -> anyhow::Result<()> {
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input)?;
    let v: serde_json::Value = serde_json::from_str(&input).context("hook input is not JSON")?;
    let ctx = Ctx::open()?;
    if let Some(out) = checks::on_hook(&ctx.db, &ctx.config, &ctx.paths, agent, &v, now())? {
        println!("{out}");
    }
    Ok(())
}

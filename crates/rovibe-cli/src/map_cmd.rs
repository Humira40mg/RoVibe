//! `rovibe map …` (the game map: scripts, remotes, saved data, tags, problems), `rovibe map lint` (the world
//! file's checks) and `rovibe api` (the Roblox API).

use std::path::PathBuf;

use anyhow::Context;
use clap::{Args, Subcommand};
use rovibe_core::{Ctx, gamemap, games, placelint, robloxapi};

use crate::print_json;

#[derive(Args)]
#[command(args_conflicts_with_subcommands = true)]
pub struct MapArgs {
    #[command(subcommand)]
    cmd: Option<MapSub>,
    /// The game (default: the one whose code folder you are in).
    #[arg(long)]
    game: Option<String>,
    /// One section: scripts, remotes, data, tags, attributes, problems. Default: the summary.
    #[arg(long)]
    section: Option<String>,
    /// Only entries whose name contains this.
    #[arg(long)]
    filter: Option<String>,
}

#[derive(Subcommand)]
pub enum MapSub {
    /// Check the game's world file (or a .rbxl / .rbxlx given here) without Studio.
    Lint {
        file: Option<PathBuf>,
        #[arg(long)]
        game: Option<String>,
    },
}

pub const SECTIONS: [&str; 6] = [
    "scripts",
    "remotes",
    "data",
    "tags",
    "attributes",
    "problems",
];

/// The game named, or the one whose code folder holds the current folder.
fn game_of(ctx: &Ctx, game: Option<String>) -> anyhow::Result<games::Game> {
    if let Some(g) = game {
        return games::get(&ctx.db, &g);
    }
    let here = std::env::current_dir()?;
    let here = std::fs::canonicalize(&here).unwrap_or(here);
    for g in games::list(&ctx.db, None)? {
        if let Some(code) = games::folders(&ctx.config, &g).get("code") {
            let code = std::fs::canonicalize(code).unwrap_or(code.clone());
            if here.starts_with(&code) {
                return Ok(g);
            }
        }
    }
    anyhow::bail!("say which game with --game (or run this inside a game's code folder)")
}

pub fn map_cmd(a: MapArgs, json: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    match a.cmd {
        Some(MapSub::Lint { file, game }) => {
            let file = match file {
                Some(f) => f,
                None => {
                    let g = game_of(&ctx, game)?;
                    games::world_file(&ctx.config, &g).context("this game has no world file")?
                }
            };
            let r = placelint::lint(&file)?;
            if json {
                return print_json(&r);
            }
            print!("{}", r.text());
            Ok(())
        }
        None => {
            if let Some(s) = &a.section {
                anyhow::ensure!(
                    SECTIONS.contains(&s.as_str()),
                    "unknown section « {s} »: {}",
                    SECTIONS.join(", ")
                );
            }
            let g = game_of(&ctx, a.game)?;
            let m = gamemap::get(&ctx.config, &ctx.paths, &g)?;
            if json {
                return print_json(&m);
            }
            if a.section.is_none() && a.filter.is_none() {
                print!("{}", m.summary(usize::MAX));
            } else {
                print!("{}", m.text(a.section.as_deref(), a.filter.as_deref()));
            }
            Ok(())
        }
    }
}

#[derive(Args)]
pub struct ApiArgs {
    /// A class (Humanoid), a member (Humanoid.MoveTo), an enum (Enum.Material) or a member name alone.
    query: String,
    /// Download the API again now.
    #[arg(long)]
    refresh: bool,
}

pub fn api_cmd(a: ApiArgs) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    if a.refresh {
        let _ = std::fs::remove_file(robloxapi::dump_file(&ctx.paths));
    }
    let api = robloxapi::load(&robloxapi::ensure(&ctx.paths)?)?;
    println!("{}", robloxapi::lookup(&api, &a.query));
    Ok(())
}

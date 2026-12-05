//! `rovibe memory …`: the game memory vault (plan §6.6).

use std::io::Read;

use clap::Subcommand;
use rovibe_core::memory::{self, Query, WriteNote};
use rovibe_core::util::display_path;
use rovibe_core::{Ctx, games, journal, memscan};
use serde_json::json;

use crate::print_json;

#[derive(Subcommand)]
pub enum MemoryCmd {
    /// Search notes (title, tags, text). Without words: the latest notes.
    Search {
        words: Vec<String>,
        #[arg(long)]
        game: Option<String>,
        /// system, module, asset-set, decision, lesson, update, index, note.
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        env: Option<String>,
    },
    /// One note with its links and backlinks.
    Show {
        note: String,
        #[arg(long)]
        env: Option<String>,
    },
    /// Notes around one: what it links to and what links to it.
    Related {
        note: String,
        /// Links away (1 to 3).
        #[arg(long, default_value_t = 2)]
        depth: u32,
        #[arg(long)]
        env: Option<String>,
    },
    /// Create or update a note. The text comes from --body, or stdin.
    Write {
        /// Title, or folder/Title.
        note: String,
        #[arg(long)]
        game: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        body: Option<String>,
        /// Add the text at the end instead of replacing it.
        #[arg(long)]
        append: bool,
        /// Comma-separated.
        #[arg(long, value_delimiter = ',')]
        tags: Option<Vec<String>>,
        #[arg(long, value_delimiter = ',')]
        files: Option<Vec<String>>,
        /// Asset ids, comma-separated.
        #[arg(long, value_delimiter = ',')]
        assets: Option<Vec<i64>>,
        #[arg(long)]
        env: Option<String>,
    },
    /// Move a note to the vault's .rovibe-history folder.
    Rm {
        note: String,
        #[arg(long)]
        yes: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// Write one note per script module of a game (or of every game), with its require/import links.
    Scan {
        #[arg(long, required_unless_present = "all")]
        game: Option<String>,
        #[arg(long)]
        all: bool,
    },
    /// Re-read the vault (only changed files, or everything with --rebuild).
    Sync {
        #[arg(long)]
        rebuild: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// What an agent of the game is told when it starts.
    Briefing {
        #[arg(long)]
        game: String,
    },
    /// Where the vault is, and its Obsidian link.
    Path {
        #[arg(long)]
        env: Option<String>,
    },
}

fn env_for<'a>(
    ctx: &'a Ctx,
    env: Option<&str>,
    game: Option<&str>,
) -> anyhow::Result<&'a rovibe_core::config::Environment> {
    let from_game = match (env, game) {
        (None, Some(g)) => Some(games::get(&ctx.db, g)?.environment),
        _ => None,
    };
    memory::environment(&ctx.config, env.or(from_game.as_deref()))
}

fn author() -> String {
    std::env::var("ROVIBE_AGENT_LABEL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "user".into())
}

pub fn memory_cmd(c: MemoryCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    match c {
        MemoryCmd::Search {
            words,
            game,
            kind,
            limit,
            env,
        } => {
            let e = env_for(&ctx, env.as_deref(), game.as_deref())?;
            let game = match game {
                Some(g) => Some(games::get(&ctx.db, &g)?.slug),
                None => None,
            };
            let hits = memory::search(
                &ctx.db,
                e,
                &Query {
                    text: words.join(" "),
                    game,
                    kind,
                    limit,
                },
            )?;
            if json {
                return print_json(&hits);
            }
            if hits.is_empty() {
                println!("no note");
            }
            for h in hits {
                println!(
                    "{:<40} {:<10} {}",
                    h.note.path,
                    h.note.kind.as_deref().unwrap_or("-"),
                    h.snippet.chars().take(90).collect::<String>()
                );
            }
            Ok(())
        }
        MemoryCmd::Show { note, env } => {
            let e = env_for(&ctx, env.as_deref(), None)?;
            let n = memory::read(&ctx.db, &ctx.config, e, &note)?;
            if json {
                return print_json(&n);
            }
            println!("{}  ({})", n.path, display_path(&n.file));
            let meta: Vec<String> = [
                n.game.clone().map(|g| format!("game {g}")),
                n.kind.clone(),
                (!n.tags.is_empty()).then(|| format!("#{}", n.tags.join(" #"))),
                n.updated.clone().map(|u| format!("updated {u}")),
                n.by.clone().map(|b| format!("by {b}")),
            ]
            .into_iter()
            .flatten()
            .collect();
            println!("{}\n", meta.join(" · "));
            println!("{}", n.body.trim_end());
            if !n.links.is_empty() || !n.unresolved.is_empty() {
                let mut l: Vec<String> = n.links.iter().map(|x| x.path.clone()).collect();
                l.extend(n.unresolved.iter().map(|u| format!("{u} (no note yet)")));
                println!("\nlinks:     {}", l.join(", "));
            }
            if !n.backlinks.is_empty() {
                println!(
                    "backlinks: {}",
                    n.backlinks
                        .iter()
                        .map(|x| x.path.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            if !n.assets.is_empty() {
                println!(
                    "assets:    {}",
                    n.assets
                        .iter()
                        .map(|a| format!("#{} {} ({})", a.id, a.name, a.kind))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            Ok(())
        }
        MemoryCmd::Related { note, depth, env } => {
            let e = env_for(&ctx, env.as_deref(), None)?;
            let g = memory::related(&ctx.db, e, &note, depth, 200)?;
            if json {
                return print_json(&g);
            }
            for n in &g.nodes {
                println!("{}{}", "  ".repeat(n.distance as usize), n.note.path);
            }
            println!("{} notes, {} links", g.nodes.len(), g.edges.len());
            Ok(())
        }
        MemoryCmd::Write {
            note,
            game,
            kind,
            body,
            append,
            tags,
            files,
            assets,
            env,
        } => {
            let e = env_for(&ctx, env.as_deref(), game.as_deref())?.clone();
            let body = match body {
                Some(b) => b,
                None => {
                    let mut s = String::new();
                    std::io::stdin().read_to_string(&mut s)?;
                    s
                }
            };
            let game = match game {
                Some(g) => Some(games::get(&ctx.db, &g)?.slug),
                None => None,
            };
            let w = memory::write(
                &ctx.db,
                &ctx.config,
                &e,
                &WriteNote {
                    note,
                    game,
                    kind,
                    body,
                    append,
                    tags,
                    files,
                    assets,
                    author: author(),
                },
            )?;
            journal::log(
                &ctx.db,
                &author(),
                None,
                "memory.write",
                &json!({ "note": w.path, "created": w.created }),
            )?;
            if json {
                return print_json(&w);
            }
            println!(
                "{} {}",
                if w.created { "created" } else { "updated" },
                display_path(&w.file)
            );
            Ok(())
        }
        MemoryCmd::Rm { note, yes, env } => {
            anyhow::ensure!(
                yes,
                "removing a note needs --yes (it moves to .rovibe-history in the vault)"
            );
            let e = env_for(&ctx, env.as_deref(), None)?;
            let kept = memory::remove(&ctx.db, e, &note)?;
            journal::log(
                &ctx.db,
                "user",
                None,
                "memory.remove",
                &json!({ "note": note, "kept": kept }),
            )?;
            if json {
                return print_json(&json!({ "kept": kept }));
            }
            println!("moved to {}", display_path(&kept));
            Ok(())
        }
        MemoryCmd::Scan { game, all } => {
            let slugs: Vec<String> = if all {
                games::list(&ctx.db, None)?
                    .into_iter()
                    .map(|g| g.slug)
                    .collect()
            } else {
                vec![games::get(&ctx.db, game.as_deref().unwrap_or_default())?.slug]
            };
            let mut reports = vec![];
            for s in slugs {
                match memscan::scan(&ctx.db, &ctx.config, &s) {
                    Ok(r) => reports.push(json!(r)),
                    Err(e) if all => {
                        reports.push(json!({ "game": s, "skipped": format!("{e:#}") }))
                    }
                    Err(e) => return Err(e),
                }
            }
            if json {
                return print_json(&reports);
            }
            for r in reports {
                match r.get("skipped") {
                    Some(why) => println!(
                        "{:<20} skipped: {}",
                        r["game"].as_str().unwrap_or(""),
                        why.as_str().unwrap_or("")
                    ),
                    None => println!(
                        "{:<20} {} modules ({}), {} links, {} notes written, {} removed, {} marked missing",
                        r["game"].as_str().unwrap_or(""),
                        r["modules"],
                        r["language"].as_str().unwrap_or(""),
                        r["links"],
                        r["written"],
                        r["removed"],
                        r["missing"]
                    ),
                }
            }
            Ok(())
        }
        MemoryCmd::Sync { rebuild, env } => {
            let e = env_for(&ctx, env.as_deref(), None)?;
            if rebuild {
                ctx.db
                    .execute("DELETE FROM memory_note WHERE environment = ?1", [&e.name])?;
            }
            let r = memory::sync(&ctx.db, e)?;
            if json {
                return print_json(&r);
            }
            if rebuild {
                println!("{} notes indexed", r.added);
            } else {
                println!(
                    "{} added, {} updated, {} removed",
                    r.added, r.updated, r.removed
                );
            }
            Ok(())
        }
        MemoryCmd::Briefing { game } => {
            let b = memory::briefing(
                &ctx.db,
                &ctx.config,
                &game,
                ctx.config.memory.briefing_chars,
            )?;
            if json {
                return print_json(&json!({ "briefing": b }));
            }
            println!(
                "{}",
                b.unwrap_or_else(|| "(nothing in memory for this game yet)".into())
            );
            Ok(())
        }
        MemoryCmd::Path { env } => {
            let e = env_for(&ctx, env.as_deref(), None)?;
            let v = memory::vault(e);
            if json {
                return print_json(&json!({ "vault": v, "obsidian": memory::obsidian_uri(e, "") }));
            }
            println!("{}", display_path(&v));
            println!("Open it in Obsidian as a vault (Open folder as vault).");
            Ok(())
        }
    }
}

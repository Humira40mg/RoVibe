//! `rovibe memory …`: the game memory vault (plan §6.6).

use std::io::Read;

use clap::Subcommand;
use rovibe_core::memory::{self, Query, WriteNote};
use rovibe_core::util::display_path;
use rovibe_core::{Ctx, games, journal, memscan, noteicons};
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
        /// Also notes a newer one replaced.
        #[arg(long)]
        include_outdated: bool,
        /// Only this employee's own notes (their folder in _equipe).
        #[arg(long)]
        employee: Option<String>,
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
        /// A note this one replaces (a fact that changed): it is kept, marked outdated, and no longer
        /// comes up in searches.
        #[arg(long)]
        replaces: Option<String>,
        #[arg(long)]
        env: Option<String>,
    },
    /// Search by meaning: whether it works, and how many notes and passages have their vector.
    Semantic {
        /// Download the model into Ollama (several minutes the first time).
        #[arg(long)]
        setup: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// Compute the missing vectors of search by meaning (runs by itself after agent turns).
    Embed {
        /// Print nothing (background runs).
        #[arg(long)]
        quiet: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// Pick the emoji of the notes on the Memory page's map (a small model does; it runs by itself when
    /// the page is open), or choose one yourself with --note and --emoji.
    Icons {
        /// Only this game's notes.
        #[arg(long)]
        game: Option<String>,
        /// Notes handled in this run, at most.
        #[arg(long, default_value_t = 300)]
        limit: usize,
        /// The note to give --emoji to (without --emoji: back to its kind's emoji).
        #[arg(long)]
        note: Option<String>,
        #[arg(long, requires = "note")]
        emoji: Option<String>,
        #[arg(long)]
        env: Option<String>,
    },
    /// Search past agent sessions, word for word (the archives of the team and of other agents).
    Recall {
        words: Vec<String>,
        /// Only this employee's sessions (`_commun`: agents without one).
        #[arg(long)]
        employee: Option<String>,
        #[arg(long)]
        game: Option<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
        #[arg(long)]
        env: Option<String>,
    },
    /// The latest changes of the vault (git), or those of one file or folder.
    Log {
        /// A file or folder of the vault, e.g. `_equipe/lea` or `boat-race/Shop.md`.
        path: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long)]
        env: Option<String>,
    },
    /// Undo one change of the vault (its id from `memory log`); later changes stay.
    Undo {
        change: String,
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
            include_outdated,
            employee,
            env,
        } => {
            let e = env_for(&ctx, env.as_deref(), game.as_deref())?;
            let game = match game {
                Some(g) => Some(games::get(&ctx.db, &g)?.slug),
                None => None,
            };
            let hits = rovibe_core::semantic::search(
                &ctx.db,
                &ctx.config,
                e,
                &Query {
                    text: words.join(" "),
                    game,
                    kind,
                    limit,
                    include_outdated,
                    employee,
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
            replaces,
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
                    replaces,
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
        MemoryCmd::Recall {
            words,
            employee,
            game,
            limit,
            env,
        } => {
            let e = env_for(&ctx, env.as_deref(), game.as_deref())?;
            let game = match game {
                Some(g) => Some(games::get(&ctx.db, &g)?.slug),
                None => None,
            };
            let hits = rovibe_core::semantic::recall_archives(
                &ctx.db,
                &ctx.config,
                e,
                &words.join(" "),
                employee.as_deref(),
                game.as_deref(),
                limit,
            )?;
            if json {
                return print_json(&hits);
            }
            if hits.is_empty() {
                println!("nothing found");
            }
            for h in hits {
                println!(
                    "{}  [{}{}]\n  {}",
                    h.path,
                    h.employee.unwrap_or_default(),
                    h.game.map(|g| format!(", {g}")).unwrap_or_default(),
                    h.snippet
                );
            }
            Ok(())
        }
        MemoryCmd::Semantic { setup, env } => {
            let e = env_for(&ctx, env.as_deref(), None)?;
            let m = &ctx.config.memory;
            if setup {
                let st = rovibe_core::semantic::status(&ctx.db, &ctx.config, e)?;
                if !st.reachable {
                    anyhow::bail!(
                        "no embedding server at {}: install Ollama (https://ollama.com/download), start it, then run this again",
                        st.server
                    );
                }
                if st.installed != Some(true) {
                    eprintln!("downloading {} into Ollama…", m.embed_model);
                    rovibe_core::semantic::pull(m)?;
                }
                let r = rovibe_core::semantic::run(&ctx.db, &ctx.config, e)?;
                if !json {
                    println!(
                        "search by meaning ready: {} notes and {} passages embedded{}",
                        r.notes,
                        r.passages,
                        if r.pending > 0 {
                            format!(", {} more later", r.pending)
                        } else {
                            String::new()
                        }
                    );
                    return Ok(());
                }
            }
            let st = rovibe_core::semantic::status(&ctx.db, &ctx.config, e)?;
            if json {
                return print_json(&st);
            }
            println!(
                "search by meaning: {}
server: {} ({}){}
model: {} ({} numbers){}
vectors: {} notes, {} passages, {} waiting",
                if st.enabled {
                    "on"
                } else {
                    "off ([memory] semantic)"
                },
                st.server,
                st.api,
                if st.reachable {
                    ", answers"
                } else {
                    ", does not answer"
                },
                st.model,
                st.dims,
                match st.installed {
                    Some(false) => ", not installed: rovibe memory semantic --setup",
                    _ => "",
                },
                st.notes,
                st.passages,
                st.pending
            );
            if let Some(err) = st.error {
                println!("({err})");
            }
            Ok(())
        }
        MemoryCmd::Embed { quiet, env } => {
            let e = env_for(&ctx, env.as_deref(), None)?;
            match rovibe_core::semantic::run(&ctx.db, &ctx.config, e) {
                Ok(r) => {
                    if json {
                        return print_json(&r);
                    }
                    if !quiet {
                        println!(
                            "{} notes and {} passages embedded, {} removed, {} waiting",
                            r.notes, r.passages, r.removed, r.pending
                        );
                    }
                    Ok(())
                }
                Err(_) if quiet => Ok(()),
                Err(err) => Err(err),
            }
        }
        MemoryCmd::Icons {
            game,
            limit,
            note,
            emoji,
            env,
        } => {
            let e = env_for(&ctx, env.as_deref(), game.as_deref())?;
            if let Some(note) = note {
                let n = memory::read(&ctx.db, &ctx.config, e, &note)?;
                noteicons::choose(e, &n.path, emoji.as_deref())?;
                let shown = noteicons::shown(&noteicons::load(e), &n.path, n.kind.as_deref());
                if json {
                    return print_json(&json!({ "note": n.path, "emoji": shown }));
                }
                println!("{shown}  {}", n.path);
                return Ok(());
            }
            let game = match game {
                Some(g) => Some(games::get(&ctx.db, &g)?.slug),
                None => None,
            };
            let r = noteicons::run(&ctx.db, &ctx.config, &ctx.paths, e, game.as_deref(), limit)?;
            if json {
                return print_json(&r);
            }
            println!("{} emojis picked, {} notes waiting", r.picked, r.waiting);
            Ok(())
        }
        MemoryCmd::Log { path, limit, env } => {
            let e = env_for(&ctx, env.as_deref(), None)?;
            let l = rovibe_core::vaultgit::log(&memory::vault(e), path.as_deref(), limit)?;
            if json {
                return print_json(&l);
            }
            if l.is_empty() {
                println!("no history yet ([memory] git, and git installed)");
            }
            for c in l {
                let (y, mo, d, h, mi, _) = rovibe_core::util::civil(c.at);
                println!(
                    "{}  {y:04}-{mo:02}-{d:02} {h:02}:{mi:02}  {}",
                    c.id, c.message
                );
            }
            Ok(())
        }
        MemoryCmd::Undo { change, env } => {
            let e = env_for(&ctx, env.as_deref(), None)?;
            let id = rovibe_core::vaultgit::undo(&memory::vault(e), &change)?;
            memory::sync(&ctx.db, e)?;
            journal::log(
                &ctx.db,
                &author(),
                None,
                "memory.undo",
                &json!({ "change": change, "commit": id }),
            )?;
            if json {
                return print_json(&json!({ "undone": change, "commit": id }));
            }
            println!("undone ({id})");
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

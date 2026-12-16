//! `rovibe assets …` (plan §6.3) and `rovibe mcp-servers …` (plan §3.5).

use std::io::Read;
use std::path::PathBuf;

use anyhow::{Context, bail};
use clap::{Args, Subcommand};
use rovibe_core::assets::{self, AssetEdit, Guard, Imported, NewAsset, Query};
use rovibe_core::util::{display_path, now};
use rovibe_core::{Ctx, Paths, backup, journal, mcp_setup, procs, servers};
use serde_json::json;

use crate::{absolute, print_json};

#[derive(Subcommand)]
pub enum AssetsCmd {
    /// Search the library: words of the name, description, keywords, style, mood and generation prompt,
    /// and meaning (when search by meaning is on: `rovibe memory semantic`).
    Search {
        /// Words to look for; empty lists the most recent assets.
        query: Vec<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        style: Option<String>,
        /// Minimum duration in seconds.
        #[arg(long)]
        min_s: Option<f64>,
        /// Maximum duration in seconds.
        #[arg(long)]
        max_s: Option<f64>,
        #[arg(long)]
        game: Option<String>,
        #[arg(long)]
        env: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Also rejected assets.
        #[arg(long)]
        rejected: bool,
        /// Only assets to read again (guessed descriptions, verdict `review`).
        #[arg(long)]
        to_review: bool,
        /// Words only, not meaning.
        #[arg(long)]
        words: bool,
    },
    /// Full record of an asset.
    Get { id: i64 },
    /// Add files or folders. A file is copied into the library; a folder is indexed where it is (use
    /// --copy to copy it), and its `asset_ids*.json` files are read.
    Import {
        paths: Vec<PathBuf>,
        #[command(flatten)]
        meta: Meta,
        /// Copy folders into the library instead of indexing them in place.
        #[arg(long, conflicts_with = "in_place")]
        copy: bool,
        /// Index files where they are instead of copying them.
        #[arg(long)]
        in_place: bool,
    },
    /// Add one file with its description (what agents use after making an asset by hand).
    Register {
        file: PathBuf,
        #[command(flatten)]
        meta: Meta,
    },
    /// Add one generated file with how it was made.
    RegisterGeneration {
        file: PathBuf,
        #[command(flatten)]
        meta: Meta,
        /// Tool that generated it, e.g. `sfx-gen__generate_sfx`.
        #[arg(long)]
        tool: String,
        #[arg(long)]
        prompt: Option<String>,
        #[arg(long)]
        seed: Option<String>,
        /// Why it was generated instead of reusing an existing asset.
        #[arg(long)]
        justification: Option<String>,
    },
    /// PreToolUse hook for direct generation tools: reads the hook's JSON on stdin and refuses the call
    /// when similar assets exist (see `rovibe assets hook-config`).
    Guard,
    /// Print the Claude Code settings that install `rovibe assets guard` as a PreToolUse hook.
    HookConfig,
    /// Let one generation through although similar assets exist (valid 10 minutes, one call).
    Override {
        #[arg(long)]
        justification: String,
        /// Tool name (or its end, e.g. `generate_3d`); any tool when omitted.
        #[arg(long)]
        tool: Option<String>,
        #[arg(long)]
        query: Option<String>,
    },
    /// Link an asset to a game (or unlink it).
    Link {
        id: i64,
        game: String,
        #[arg(long)]
        unlink: bool,
    },
    /// Record the Roblox asset id of an uploaded asset.
    MarkUploaded {
        id: i64,
        roblox_asset_id: i64,
        #[arg(long)]
        game: Option<String>,
        #[arg(long)]
        universe: Option<i64>,
        /// unknown, granted, pending or not_needed
        #[arg(long, default_value = "unknown")]
        permission: String,
    },
    /// Change an asset's fields; an empty value clears a field.
    Edit {
        id: i64,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        name: Option<String>,
        #[arg(long)]
        description: Option<String>,
        #[arg(long)]
        keywords: Option<String>,
        #[arg(long)]
        style: Option<String>,
        #[arg(long)]
        license: Option<String>,
        /// Feeling of a sound or music (`épique, tendu`).
        #[arg(long)]
        mood: Option<String>,
        /// kept, review or rejected (never offered again); empty clears it.
        #[arg(long)]
        verdict: Option<String>,
        /// The asset this one is a new version of; 0 clears it.
        #[arg(long)]
        variant_of: Option<i64>,
        /// Who wrote the new description: agent, user (default) or auto.
        #[arg(long)]
        by: Option<String>,
        /// Mark a guessed description as read again and right.
        #[arg(long)]
        confirm: bool,
    },
    /// An agent takes an asset from the library instead of making one: counted, linked to the game.
    Use {
        id: i64,
        #[arg(long)]
        game: Option<String>,
    },
    /// The styles in use, most used first.
    Styles {
        #[arg(long)]
        game: Option<String>,
    },
    /// Search the games' folders for asset files the library does not have yet, and index them where
    /// they are (nothing is copied, moved or deleted).
    Scan {
        /// Only these games (every game by default).
        #[arg(long)]
        game: Vec<String>,
        /// Only count what would be added.
        #[arg(long)]
        dry_run: bool,
    },
    /// Write descriptions for the assets nobody described yet, with a small Claude model looking at
    /// their previews (`[assets] describe_model`). They are marked as guessed until read again.
    Describe {
        /// Show what would be described, and the instructions, without calling the model.
        #[arg(long)]
        dry_run: bool,
    },
    /// What runs in the background after agents' sessions: scan, descriptions, vectors for search by meaning.
    Inventory {
        #[arg(long)]
        game: Vec<String>,
        #[arg(long)]
        quiet: bool,
    },
    /// PostToolUse hook of agents' sessions: adds the files an MCP tool just made to the library and
    /// asks the agent to describe them.
    Capture {
        #[arg(long)]
        agent: Option<i64>,
    },
    /// Generation tools seen making assets (the guard watches them, voices excepted).
    Tools,
    /// Reuse against generation over the last days.
    Stats {
        #[arg(long, default_value_t = 30)]
        days: i64,
    },
    /// Forget an asset. Its library copy is deleted only with --delete-file; files indexed in place
    /// are never deleted.
    Rm {
        id: i64,
        #[arg(long)]
        delete_file: bool,
    },
    /// Make missing previews (or all with --all). 3D previews need Blender and take seconds each.
    Previews {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        id: Option<i64>,
        #[arg(long)]
        kind: Option<String>,
        /// Render 3D models with Blender.
        #[arg(long = "3d")]
        three_d: bool,
    },
    /// Save the database and every environment's library to a .tar.zst.
    Backup { file: PathBuf },
    /// Restore a backup: replaces the database (the old one is kept) and writes library files back.
    /// Close the window first.
    Restore {
        file: PathBuf,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Args, Default)]
pub struct Meta {
    #[arg(long)]
    kind: Option<String>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long)]
    description: Option<String>,
    #[arg(long)]
    keywords: Option<String>,
    #[arg(long)]
    style: Option<String>,
    #[arg(long)]
    license: Option<String>,
    /// Game to link the asset to.
    #[arg(long)]
    game: Option<String>,
    #[arg(long)]
    env: Option<String>,
    /// Render 3D previews with Blender now.
    #[arg(long = "previews-3d")]
    previews_3d: bool,
}

impl Meta {
    fn new_asset(&self) -> NewAsset {
        NewAsset {
            kind: self.kind.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            keywords: self.keywords.clone(),
            style: self.style.clone(),
            license: self.license.clone(),
            game: self.game.clone(),
            environment: self.env.clone(),
            previews_3d: self.previews_3d,
            ..Default::default()
        }
    }
}

pub(crate) fn actor() -> String {
    std::env::var("ROVIBE_AGENT_LABEL")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.starts_with("agent:") {
                s
            } else {
                format!("agent:{s}")
            }
        })
        .unwrap_or_else(|| {
            if procs::run_by_agent() {
                "agent".into()
            } else {
                "user".into()
            }
        })
}

fn opt_clear(v: Option<String>) -> Option<Option<String>> {
    v.map(|s| if s.trim().is_empty() { None } else { Some(s) })
}

fn print_asset(a: &assets::Asset) {
    println!("#{}  {}  [{}]", a.id, a.name, a.kind);
    println!(
        "  file      {}{}",
        a.file_path,
        if a.stored { "" } else { "  (indexed in place)" }
    );
    for (k, v) in [
        ("description", &a.description),
        ("written by", &a.described_by),
        ("keywords", &a.keywords),
        ("style", &a.style),
        ("mood", &a.mood),
        ("verdict", &a.verdict),
        ("license", &a.license),
        ("tool", &a.origin_tool),
        ("prompt", &a.origin_prompt),
        ("seed", &a.origin_seed),
    ] {
        if let Some(v) = v {
            println!("  {k:<10}{v}");
        }
    }
    if let Some(d) = a.duration_ms {
        println!("  duration  {:.2} s", d as f64 / 1000.0);
    }
    if let (Some(w), Some(h)) = (a.width, a.height) {
        println!("  size      {w}×{h}");
    }
    if let Some(p) = a.polycount {
        println!("  polygons  {p}");
    }
    for p in &a.preview_paths {
        println!("  preview   {p}");
    }
    if let Some(v) = a.variant_of {
        println!("  version of #{v}");
    }
    if a.uses > 0 {
        println!("  reused    {} times", a.uses);
    }
    if !a.games.is_empty() {
        println!("  games     {}", a.games.join(", "));
    }
    for u in &a.uploads {
        println!(
            "  roblox    rbxassetid://{}  ({}{})",
            u.roblox_asset_id,
            u.permission,
            u.game
                .as_deref()
                .map(|g| format!(", {g}"))
                .unwrap_or_default()
        );
    }
}

fn imported_line(i: &Imported) -> String {
    let (tag, a) = match i {
        Imported::Added { asset } => ("added", asset),
        Imported::Duplicate { asset } => ("already in the library as", asset),
    };
    format!("{tag} #{} [{}] {} → {}", a.id, a.kind, a.name, a.file_path)
}

pub fn assets_cmd(c: AssetsCmd, json: bool) -> anyhow::Result<()> {
    if let AssetsCmd::Restore { file, yes } = c {
        if !yes {
            bail!("restoring replaces the database: close the window, then run again with --yes");
        }
        let paths = Paths::from_env();
        paths.ensure()?;
        let cfg = rovibe_core::Config::load_or_default(&paths.config_file())?;
        let r = backup::restore(&paths.db_file(), &cfg, &absolute(&file)?, now())?;
        if json {
            return print_json(&r);
        }
        println!("database restored: {}", r.database);
        if let Some(p) = r.previous_database {
            println!("previous database kept as {p}");
        }
        for (e, p) in r.libraries {
            println!("library of « {e} » restored into {p}");
        }
        for e in r.skipped {
            println!("skipped « {e} »: no environment of that name in the config");
        }
        return Ok(());
    }
    let ctx = Ctx::open()?;
    let (db, cfg) = (&ctx.db, &ctx.config);
    match c {
        AssetsCmd::Restore { .. } => unreachable!(),
        AssetsCmd::Search {
            query,
            kind,
            style,
            min_s,
            max_s,
            game,
            env,
            limit,
            rejected,
            to_review,
            words,
        } => {
            let text = query.join(" ");
            let ranked = !assets::query_terms(&text).is_empty();
            let q = Query {
                text,
                kind,
                style,
                min_ms: min_s.map(|s| (s * 1000.0) as i64),
                max_ms: max_s.map(|s| (s * 1000.0) as i64),
                game,
                environment: env,
                limit,
                include_rejected: rejected,
                to_review,
            };
            let hits = if words {
                assets::search(db, &q)?
            } else {
                assets::search_smart(db, cfg, &q)?
            };
            if json {
                return print_json(&hits);
            }
            if hits.is_empty() {
                println!("nothing found");
            }
            for h in hits {
                let a = &h.asset;
                let dur = a
                    .duration_ms
                    .map(|d| format!(" {:.1}s", d as f64 / 1000.0))
                    .unwrap_or_default();
                let cov = match (ranked, h.similarity) {
                    (_, Some(s)) if h.coverage < 1e-9 => format!("~{:>2.0}%", s * 100.0),
                    (true, _) => format!("{:>3.0}%", h.coverage * 100.0),
                    _ => String::new(),
                };
                println!(
                    "#{:<5} {:<9} {:<36}{dur:>7}  {cov:>4}  {}",
                    a.id,
                    a.kind,
                    a.name.chars().take(36).collect::<String>(),
                    a.file_path
                );
            }
            Ok(())
        }
        AssetsCmd::Get { id } => {
            let a = assets::get(db, id)?;
            let notes = rovibe_core::memory::notes_using_asset(db, id).unwrap_or_default();
            if json {
                let mut v = serde_json::to_value(&a)?;
                v["memory_notes"] = serde_json::to_value(&notes)?;
                return print_json(&v);
            }
            print_asset(&a);
            if !notes.is_empty() {
                println!(
                    "memory notes: {}",
                    notes
                        .iter()
                        .map(|n| n.path.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            Ok(())
        }
        AssetsCmd::Import {
            paths,
            meta,
            copy,
            in_place,
        } => {
            if paths.is_empty() {
                bail!("give at least one file or folder");
            }
            let mut out = vec![];
            for p in paths {
                let p = absolute(&p)?;
                let mut new = meta.new_asset();
                if p.is_dir() {
                    new.in_place = !copy;
                    let quiet = json || !procs::stdin_is_tty();
                    let rep = assets::import_folder(db, cfg, &p, &new, now(), |i, n, f| {
                        if !quiet && n > 0 {
                            eprint!(
                                "\r{i}/{n} {:<60}",
                                f.file_name()
                                    .map(|n| n.to_string_lossy())
                                    .unwrap_or_default()
                            );
                        }
                    })?;
                    if !quiet {
                        eprintln!();
                    }
                    if !json {
                        println!(
                            "{}: {} added, {} already known, {} failed, {} Roblox ids recorded",
                            rep.folder,
                            rep.added.len(),
                            rep.duplicates,
                            rep.failed.len(),
                            rep.uploads_recorded
                        );
                        for (f, e) in &rep.failed {
                            println!("  failed  {f}: {e}");
                        }
                        for k in &rep.unmatched_ids {
                            println!("  id not matched to a file  {k}");
                        }
                    }
                    out.push(json!({"folder": rep}));
                } else {
                    new.in_place = in_place;
                    let tx = db.unchecked_transaction()?;
                    let i = assets::import(&tx, cfg, &p, &new, now())?;
                    if let Imported::Added { asset } = &i {
                        journal::log(
                            &tx,
                            &actor(),
                            None,
                            "assets.add",
                            &json!({"id": asset.id, "file": asset.file_path}),
                        )?;
                    }
                    tx.commit()?;
                    if !json {
                        println!("{}", imported_line(&i));
                    }
                    out.push(json!({"file": i}));
                }
            }
            if json {
                return print_json(&out);
            }
            Ok(())
        }
        AssetsCmd::Register { file, meta } => register(&ctx, &file, meta.new_asset(), json),
        AssetsCmd::RegisterGeneration {
            file,
            meta,
            tool,
            prompt,
            seed,
            justification,
        } => {
            let mut new = meta.new_asset();
            new.origin_tool = Some(tool.clone());
            new.origin_prompt = prompt;
            new.origin_seed = seed;
            new.recipe = Some(json!({"tool": tool, "justification": justification}));
            register(&ctx, &file, new, json)
        }
        AssetsCmd::Guard => {
            let mut input = String::new();
            std::io::stdin().read_to_string(&mut input)?;
            let v: serde_json::Value =
                serde_json::from_str(&input).context("hook input is not JSON")?;
            let tool = v.get("tool_name").and_then(|t| t.as_str()).unwrap_or("");
            let args = v.get("tool_input").cloned().unwrap_or(json!({}));
            match assets::guard(db, cfg, tool, &args, now())? {
                Guard::Allow { .. } => Ok(()), // no output: the normal permission flow continues
                Guard::Deny { reason, candidates } => {
                    journal::log(
                        db,
                        &actor(),
                        None,
                        "assets.generation_refused",
                        &json!({"tool": tool, "candidates": candidates.iter().map(|h| h.asset.id).collect::<Vec<_>>()}),
                    )?;
                    print_json(&json!({
                        "hookSpecificOutput": {
                            "hookEventName": "PreToolUse",
                            "permissionDecision": "deny",
                            "permissionDecisionReason": reason,
                        }
                    }))
                }
            }
        }
        AssetsCmd::HookConfig => print_json(&hook_config(cfg)),
        AssetsCmd::Override {
            justification,
            tool,
            query,
        } => {
            let label = actor();
            let t = assets::create_override(
                db,
                cfg,
                tool.as_deref(),
                query.as_deref(),
                &justification,
                label.strip_prefix("agent:"),
                now(),
            )?;
            journal::log(db, &label, None, "assets.override", &json!(t))?;
            if json {
                return print_json(&t);
            }
            println!(
                "ticket #{}: the next {} call within {} minutes goes through",
                t.id,
                t.tool.as_deref().unwrap_or("generation"),
                cfg.assets.override_min
            );
            Ok(())
        }
        AssetsCmd::Link { id, game, unlink } => {
            if unlink {
                assets::unlink_game(db, id, &game)?;
            } else {
                assets::link_game(db, id, &game)?;
            }
            let a = assets::get(db, id)?;
            if json {
                return print_json(&a);
            }
            println!(
                "#{} games: {}",
                a.id,
                if a.games.is_empty() {
                    "-".into()
                } else {
                    a.games.join(", ")
                }
            );
            Ok(())
        }
        AssetsCmd::MarkUploaded {
            id,
            roblox_asset_id,
            game,
            universe,
            permission,
        } => {
            assets::mark_uploaded(
                db,
                id,
                game.as_deref(),
                universe,
                roblox_asset_id,
                &permission,
                Some(now()),
            )?;
            journal::log(
                db,
                &actor(),
                None,
                "assets.uploaded",
                &json!({"id": id, "roblox_asset_id": roblox_asset_id, "game": game}),
            )?;
            let a = assets::get(db, id)?;
            if json {
                return print_json(&a);
            }
            print_asset(&a);
            Ok(())
        }
        AssetsCmd::Edit {
            id,
            kind,
            name,
            description,
            keywords,
            style,
            license,
            mood,
            verdict,
            variant_of,
            by,
            confirm,
        } => {
            let a = assets::edit(
                db,
                id,
                &AssetEdit {
                    kind,
                    name,
                    description: opt_clear(description),
                    keywords: opt_clear(keywords),
                    style: opt_clear(style),
                    license: opt_clear(license),
                    mood: opt_clear(mood),
                    verdict: opt_clear(verdict),
                    variant_of: variant_of.map(|v| (v != 0).then_some(v)),
                    described_by: by.or(confirm.then(|| "user".to_string())),
                },
                now(),
            )?;
            if json {
                return print_json(&a);
            }
            print_asset(&a);
            Ok(())
        }
        AssetsCmd::Use { id, game } => {
            let game = game.or_else(|| std::env::var("ROVIBE_GAME").ok().filter(|g| !g.is_empty()));
            let a = assets::use_asset(db, id, game.as_deref(), &actor(), now())?;
            if json {
                return print_json(&a);
            }
            print_asset(&a);
            Ok(())
        }
        AssetsCmd::Styles { game } => {
            let s = assets::styles(db, game.as_deref())?;
            if json {
                return print_json(
                    &s.iter()
                        .map(|(n, c)| json!({"style": n, "assets": c}))
                        .collect::<Vec<_>>(),
                );
            }
            if s.is_empty() {
                println!("no style written yet");
            }
            for (n, c) in s {
                println!("{c:>5}  {n}");
            }
            Ok(())
        }
        AssetsCmd::Scan { game, dry_run } => {
            let r = assets::scan(db, cfg, &game, dry_run, now())?;
            if json {
                return print_json(&r);
            }
            println!(
                "{} games searched, {} asset files, {} {}, {} already known under another path, {} failed, {} Roblox ids recorded",
                r.games.len(),
                r.files,
                r.added.len(),
                if dry_run { "would be added" } else { "added" },
                r.known,
                r.failed.len(),
                r.uploads_recorded
            );
            for (f, e) in &r.failed {
                println!("  failed  {f}: {e}");
            }
            Ok(())
        }
        AssetsCmd::Describe { dry_run } => {
            if dry_run {
                let todo = rovibe_core::inventory::due(db, now() + 3600, 48)?;
                let styles = assets::styles(db, None)?;
                let prompt =
                    rovibe_core::inventory::prompt(cfg, &todo[..todo.len().min(8)], &styles);
                if json {
                    return print_json(
                        &json!({"due": todo.iter().map(|a| a.id).collect::<Vec<_>>(), "prompt": prompt}),
                    );
                }
                println!("{} assets to describe", todo.len());
                println!("{prompt}");
                return Ok(());
            }
            let _lock = rovibe_core::inventory::lock(&ctx.paths)?;
            let r = rovibe_core::inventory::describe_due(db, cfg, &ctx.paths)?;
            if json {
                return print_json(&r);
            }
            println!(
                "{} described, {} still waiting",
                r.described.len(),
                r.pending
            );
            for e in &r.failed {
                println!("  failed: {e}");
            }
            Ok(())
        }
        AssetsCmd::Inventory { game, quiet } => {
            let Ok(_lock) = rovibe_core::inventory::lock(&ctx.paths) else {
                if !quiet {
                    println!("an inventory is already running");
                }
                return Ok(());
            };
            let mut out = json!({});
            if cfg.assets.scan {
                out["scan"] = json!(assets::scan(db, cfg, &game, false, now())?);
            }
            if cfg.assets.auto_describe {
                out["describe"] = json!(rovibe_core::inventory::describe_due(db, cfg, &ctx.paths)?);
            }
            if cfg.memory.semantic {
                match rovibe_core::semantic::embed_assets(
                    db,
                    cfg,
                    std::time::Duration::from_secs(300),
                ) {
                    Ok((done, left)) => out["vectors"] = json!({"done": done, "pending": left}),
                    Err(e) => out["vectors"] = json!({"error": format!("{e:#}")}),
                }
            }
            if !quiet {
                print_json(&out)?;
            }
            Ok(())
        }
        AssetsCmd::Capture { agent } => {
            let mut input = String::new();
            std::io::stdin().read_to_string(&mut input)?;
            let v: serde_json::Value =
                serde_json::from_str(&input).context("hook input is not JSON")?;
            let a = agent.and_then(|id| rovibe_core::agents::get(db, id).ok());
            let who = a.as_ref().map(|a| a.label()).unwrap_or_else(actor);
            let game = a.as_ref().and_then(|a| a.game.clone());
            let c = assets::capture(db, cfg, &v, game.as_deref(), &who, now())?;
            if let Some(msg) = assets::captured_message(&c) {
                print_json(&json!({ "hookSpecificOutput": {
                    "hookEventName": "PostToolUse",
                    "additionalContext": msg,
                } }))?;
            }
            Ok(())
        }
        AssetsCmd::Tools => {
            let t = assets::learned_tools(db)?;
            if json {
                return print_json(
                    &t.iter()
                        .map(|(n, k, m)| json!({"tool": n, "kind": k, "made": m}))
                        .collect::<Vec<_>>(),
                );
            }
            if t.is_empty() {
                println!("no generation tool seen yet");
            }
            for (n, k, m) in t {
                println!(
                    "{m:>5}  {k:<9} {n}{}",
                    if k == "voice" { "  (not guarded)" } else { "" }
                );
            }
            Ok(())
        }
        AssetsCmd::Stats { days } => {
            let (reused, made) = assets::reuse_counts(db, now() - days * 86400)?;
            if json {
                return print_json(&json!({"days": days, "reused": reused, "new": made}));
            }
            println!("last {days} days: {reused} taken from the library, {made} new");
            Ok(())
        }
        AssetsCmd::Rm { id, delete_file } => {
            let a = assets::remove(db, cfg, id, delete_file)?;
            journal::log(
                db,
                &actor(),
                None,
                "assets.rm",
                &json!({"id": id, "file": a.file_path, "deleted_file": delete_file && a.stored}),
            )?;
            if json {
                return print_json(&a);
            }
            println!("forgot #{} {}", a.id, a.name);
            Ok(())
        }
        AssetsCmd::Previews {
            all,
            id,
            kind,
            three_d,
        } => {
            let ids: Vec<i64> = match id {
                Some(id) => vec![id],
                None if all => {
                    let mut st = db.prepare(
                        "SELECT id FROM asset WHERE ?1 IS NULL OR kind = ?1 ORDER BY id",
                    )?;
                    st.query_map([kind.as_deref()], |r| r.get(0))?
                        .collect::<Result<_, _>>()?
                }
                None => assets::without_preview(db, kind.as_deref())?,
            };
            let mut made = 0;
            let mut failed = vec![];
            for (i, id) in ids.iter().enumerate() {
                if !json {
                    eprint!("\r{}/{}", i + 1, ids.len());
                }
                match assets::refresh_previews(db, cfg, *id, three_d) {
                    Ok(a) if !a.preview_paths.is_empty() => made += 1,
                    Ok(_) => failed.push(*id),
                    Err(e) => {
                        failed.push(*id);
                        if !json {
                            eprintln!("\n#{id}: {e:#}");
                        }
                    }
                }
            }
            if json {
                return print_json(&json!({"made": made, "without_preview": failed}));
            }
            eprintln!();
            println!(
                "{made} previews made, {} assets still without preview",
                failed.len()
            );
            Ok(())
        }
        AssetsCmd::Backup { file } => {
            let file = absolute(&file)?;
            let r = backup::backup(db, cfg, &file, now())?;
            journal::log(
                db,
                "user",
                None,
                "assets.backup",
                &json!({"archive": r.archive, "bytes": r.bytes}),
            )?;
            if json {
                return print_json(&r);
            }
            println!(
                "{} ({:.1} MB): database and {} libraries, {} assets",
                r.archive,
                r.bytes as f64 / 1e6,
                r.libraries.len(),
                r.assets
            );
            if r.in_place_not_included > 0 {
                println!(
                    "{} assets are indexed in place in game folders: their files are not in the archive",
                    r.in_place_not_included
                );
            }
            Ok(())
        }
    }
}

fn register(ctx: &Ctx, file: &std::path::Path, new: NewAsset, json: bool) -> anyhow::Result<()> {
    let tx = ctx.db.unchecked_transaction()?;
    let i = assets::import(&tx, &ctx.config, &absolute(file)?, &new, now())?;
    if let Imported::Added { asset } = &i {
        journal::log(
            &tx,
            &actor(),
            None,
            "assets.add",
            &json!({"id": asset.id, "file": asset.file_path, "tool": asset.origin_tool}),
        )?;
    }
    tx.commit()?;
    if json {
        return print_json(&i);
    }
    println!("{}", imported_line(&i));
    Ok(())
}

/// Claude Code settings for the guard hook (matcher on the watched tool names).
pub fn hook_config(cfg: &rovibe_core::Config) -> serde_json::Value {
    let rovibe = std::env::current_exe().unwrap_or_else(|_| "rovibe".into());
    json!({ "hooks": { "PreToolUse": [rovibe_core::agents::guard_hook(cfg, &rovibe)] } })
}

// ------------------------------------------------------------------ MCP servers of the gateway

#[derive(Subcommand)]
pub enum ServersCmd {
    /// Servers registered in RoVibe's gateway.
    List,
    /// Register a folder holding a `manifest.json` (same format as mcpctl).
    Add {
        folder: PathBuf,
        /// dispo (started on demand), auto (tools listed upfront) or direct (not served by the gateway).
        #[arg(long, default_value = "dispo")]
        mode: String,
        #[arg(long)]
        name: Option<String>,
        /// Generator tools (barrier + auto-registration), comma-separated.
        #[arg(long, value_delimiter = ',')]
        generators: Vec<String>,
        /// Asset kind the generators produce.
        #[arg(long)]
        kind: Option<String>,
        /// Without a manifest.json, write the one `detect` proposes.
        #[arg(long)]
        detect: bool,
        /// Start the server once (initialize + tools/list, 30 s) and register it only if that works.
        #[arg(long)]
        test: bool,
    },
    /// Show the manifest a folder has, or the one RoVibe would write for it (nothing is written).
    Detect { folder: PathBuf },
    /// Start a server once (initialize + tools/list, 30 s), show its tools, stop it. A registered name or a folder.
    Test { server: String },
    /// Unregister a server (its files are not touched).
    Remove { name: String },
}

pub fn servers_cmd(c: ServersCmd, json: bool) -> anyhow::Result<()> {
    let mut ctx = Ctx::open()?;
    match c {
        ServersCmd::List => {
            let all = servers::all(&ctx.config);
            if json {
                let v: Vec<_> = all
                    .iter()
                    .map(|r| match r {
                        Ok(s) => json!(s),
                        Err((f, e)) => json!({"folder": f, "error": e}),
                    })
                    .collect();
                return print_json(&v);
            }
            if all.is_empty() {
                println!("no server registered (rovibe mcp-servers add <folder>)");
            }
            for r in all {
                match r {
                    Ok(s) => println!(
                        "{:<14} {:<7} {}{}{}  {}",
                        s.name,
                        s.mode,
                        if s.gpu { "gpu " } else { "" },
                        if s.generators.is_empty() {
                            String::new()
                        } else {
                            format!("generators: {} ", s.generators.join(","))
                        },
                        s.kind.as_deref().unwrap_or(""),
                        display_path(&s.folder)
                    ),
                    Err((f, e)) => println!("{f}: {e}"),
                }
            }
            Ok(())
        }
        ServersCmd::Add {
            folder,
            mode,
            name,
            generators,
            kind,
            detect,
            test,
        } => {
            let folder = absolute(&folder)?;
            let found = mcp_setup::detect(&folder)?;
            if found.kind != "manifest" && !detect {
                bail!(
                    "{} has no manifest.json. `rovibe mcp-servers detect {}` shows the one RoVibe proposes; \
                     add --detect to write it",
                    display_path(&folder),
                    display_path(&folder)
                );
            }
            if found.manifest.command.is_empty() {
                bail!("no known MCP project here: write a manifest.json (see docs/GATEWAY.md)");
            }
            let probe = if test {
                Some(
                    mcp_setup::probe(&folder, &found.manifest, mcp_setup::PROBE_TIMEOUT)
                        .map_err(|e| anyhow::anyhow!("test failed: {e}"))?,
                )
            } else {
                None
            };
            if found.kind != "manifest" {
                mcp_setup::write_manifest(&folder, &found.manifest)?;
            }
            let s = servers::add(&mut ctx.config, &folder, &mode, name.as_deref())?;
            if let Some(e) = ctx.config.mcp_servers.last_mut() {
                e.generators = generators;
                e.kind = kind;
            }
            ctx.config.validate()?;
            ctx.save_config()?;
            if let Some(p) = &probe {
                mcp_setup::write_cache(&ctx.paths, &s.name, &p.tools, p.instructions.as_deref());
            }
            if json {
                let mut v = json!(s);
                v["manifest_written"] = json!(found.kind != "manifest");
                v["test"] = json!(probe);
                return print_json(&v);
            }
            if found.kind != "manifest" {
                println!("wrote {}", display_path(&folder.join("manifest.json")));
            }
            if let Some(p) = &probe {
                println!(
                    "test passed: {} tools ({})",
                    p.tools.len(),
                    p.tool_names().join(", ")
                );
            }
            println!("registered « {} » ({})", s.name, display_path(&s.folder));
            Ok(())
        }
        ServersCmd::Detect { folder } => {
            let d = mcp_setup::detect(&absolute(&folder)?)?;
            if json {
                return print_json(&d);
            }
            println!("{} ({})", d.kind, d.notes.join("; "));
            println!("{}", serde_json::to_string_pretty(&d.manifest)?);
            Ok(())
        }
        ServersCmd::Test { server } => {
            let registered = servers::all(&ctx.config)
                .into_iter()
                .flatten()
                .find(|s| s.name == server);
            let (name, folder, manifest) = match registered {
                Some(s) => (Some(s.name), s.folder, s.manifest),
                None => {
                    let folder = absolute(&PathBuf::from(&server))?;
                    if !folder.is_dir() {
                        bail!("« {server} » is neither a registered server nor a folder");
                    }
                    let d = mcp_setup::detect(&folder)?;
                    (None, folder, d.manifest)
                }
            };
            match mcp_setup::probe(&folder, &manifest, mcp_setup::PROBE_TIMEOUT) {
                Ok(p) => {
                    if let Some(n) = &name {
                        mcp_setup::write_cache(&ctx.paths, n, &p.tools, p.instructions.as_deref());
                    }
                    if json {
                        return print_json(&p);
                    }
                    println!(
                        "{} answered in {} ms, {} tools:",
                        p.server,
                        p.elapsed_ms,
                        p.tools.len()
                    );
                    for t in &p.tools {
                        let d = t["description"].as_str().unwrap_or("");
                        println!(
                            "  {:<24} {}",
                            t["name"].as_str().unwrap_or("?"),
                            d.lines().next().unwrap_or("")
                        );
                    }
                    Ok(())
                }
                Err(e) => {
                    if json {
                        print_json(&e)?;
                    }
                    bail!("test failed: {e}")
                }
            }
        }
        ServersCmd::Remove { name } => {
            let e = servers::remove(&mut ctx.config, &name)?;
            ctx.save_config()?;
            if json {
                return print_json(&e);
            }
            println!("unregistered {} (files untouched)", e.folder);
            Ok(())
        }
    }
}

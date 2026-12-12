//! `rovibe gdd …`: the game design interview (gdd.rs) from the command line. The window is the usual
//! way (game menu › Game design document…); this is for scripts, agents and tests.

use clap::Subcommand;
use rovibe_core::{Ctx, games, gdd};
use serde_json::json;

use crate::print_json;

#[derive(Subcommand)]
pub enum GddCmd {
    /// The interview's sections and questions.
    Questions,
    /// How far a game's interview is: answered and confirmed, missing, where the document is.
    Status { game: String },
    /// Show a game's answers (Markdown, as the AI reads them).
    Show { game: String },
    /// Set the answer to a question (counts as confirmed).
    Answer {
        game: String,
        /// Question id (see `rovibe gdd questions`).
        id: String,
        text: String,
    },
    /// Let the AI draft the unanswered questions of a section (saved, waiting for your confirmation).
    Draft { game: String, section: String },
    /// Let the AI review a section, or `all` (vague, incoherent, risky answers, follow-up questions).
    Review { game: String, section: String },
    /// Write the game design document into the game's docs folder (every answer must be confirmed).
    Write { game: String },
}

pub fn gdd_cmd(c: GddCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    let lang = gdd::lang(&ctx.config);
    match c {
        GddCmd::Questions => {
            if json {
                return print_json(&gdd::sections());
            }
            for s in gdd::sections() {
                println!("{} [{}]", s.title(lang), s.id);
                for q in &s.questions {
                    println!("  {:<22} {}", q.id, q.text(lang));
                }
            }
            Ok(())
        }
        GddCmd::Status { game } => {
            let g = games::get(&ctx.db, &game)?;
            let iv = gdd::load(&ctx.config, &g)?;
            let (done, total) = iv.progress();
            let missing = iv.missing();
            if json {
                return print_json(&json!({
                    "game": g.slug,
                    "done": done,
                    "total": total,
                    "missing": missing.iter().map(|m| &m.1).collect::<Vec<_>>(),
                    "followups": iv.followups,
                    "document": iv.output,
                    "written_at": iv.written_at,
                    "file": gdd::file(&ctx.config, &g)?,
                }));
            }
            println!("{}: {done}/{total} answers confirmed", g.name);
            for s in gdd::sections() {
                let (d, t) = iv.progress_of(s);
                println!("  {:<34} {d}/{t}", s.title(lang));
            }
            match &iv.output {
                Some(o) => println!("document  docs/{o}"),
                None => println!("document  not written yet"),
            }
            Ok(())
        }
        GddCmd::Show { game } => {
            let g = games::get(&ctx.db, &game)?;
            let iv = gdd::load(&ctx.config, &g)?;
            print!("{}", gdd::context(&iv, &g.name, lang));
            Ok(())
        }
        GddCmd::Answer { game, id, text } => {
            let g = games::get(&ctx.db, &game)?;
            let mut iv = gdd::load(&ctx.config, &g)?;
            if gdd::question(&id).is_none() && !iv.followups.iter().any(|f| f.id == id) {
                anyhow::bail!("no question « {id} » (see `rovibe gdd questions`)");
            }
            iv.set_user(&id, &text);
            iv.clear_comments(&id);
            gdd::save(&ctx.config, &g, &iv)?;
            let (done, total) = iv.progress();
            if json {
                return print_json(&json!({ "id": id, "done": done, "total": total }));
            }
            println!("{id} saved ({done}/{total})");
            Ok(())
        }
        GddCmd::Draft { game, section } => {
            let g = games::get(&ctx.db, &game)?;
            let mut iv = gdd::load(&ctx.config, &g)?;
            if gdd::section(&section).is_none() {
                anyhow::bail!("no section « {section} »");
            }
            let d = gdd::draft(&ctx.config, &ctx.paths, &iv, &g.name, &section)?;
            for (id, text) in &d {
                iv.set_ai(id, text, false);
            }
            gdd::save(&ctx.config, &g, &iv)?;
            if json {
                return print_json(&d);
            }
            for (id, text) in &d {
                println!("[{id}] {text}\n");
            }
            println!("{} draft(s) saved, waiting for your confirmation", d.len());
            Ok(())
        }
        GddCmd::Review { game, section } => {
            let g = games::get(&ctx.db, &game)?;
            let mut iv = gdd::load(&ctx.config, &g)?;
            if section != "all" && gdd::section(&section).is_none() {
                anyhow::bail!("no section « {section} » (or `all`)");
            }
            let r = gdd::review(&ctx.config, &ctx.paths, &iv, &g.name, &section)?;
            let added = iv.apply_review(&section, r);
            gdd::save(&ctx.config, &g, &iv)?;
            let rev = &iv.reviews[&section];
            if json {
                return print_json(&json!({ "review": rev, "followups_added": added }));
            }
            println!("{}\n", rev.summary);
            for i in &rev.items {
                println!(
                    "- [{}] {}: {}",
                    i.level,
                    i.question.as_deref().unwrap_or("-"),
                    i.comment
                );
                if let Some(s) = &i.suggestion {
                    println!("  → {s}");
                }
            }
            for id in &added {
                if let Some(f) = iv.followups.iter().find(|f| f.id == *id) {
                    println!("+ new question [{id}] {}", f.text);
                }
            }
            Ok(())
        }
        GddCmd::Write { game } => {
            let g = games::get(&ctx.db, &game)?;
            let w = gdd::write(&ctx.config, &ctx.paths, &g, &|d, n| {
                if !json {
                    eprintln!("{d}/{n} parts written");
                }
            })?;
            if json {
                return print_json(&w);
            }
            println!(
                "{} ({} KB)",
                rovibe_core::util::display_path(&w.path),
                w.bytes / 1024
            );
            Ok(())
        }
    }
}

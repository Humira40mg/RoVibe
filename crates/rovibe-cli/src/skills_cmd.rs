//! `rovibe skills …`: the library of agent skills (library.rs): shelves, lending, retouches, attic.

use clap::Subcommand;
use rovibe_core::library::{self, Book, Places, Shelf};
use rovibe_core::util::display_path;
use rovibe_core::{Ctx, games, memory, team};
use serde_json::json;

use crate::print_json;

fn rovibe_exe() -> std::path::PathBuf {
    std::env::current_exe().unwrap_or_else(|_| std::path::PathBuf::from("rovibe"))
}

#[derive(Subcommand)]
pub enum SkillsCmd {
    /// Every book, shelf by shelf (RoVibe, added, auto, yours, proposed, attic).
    List {
        /// Only this shelf: rovibe, added, auto, personal, proposed, attic.
        #[arg(long)]
        shelf: Option<String>,
    },
    /// One book: what it is for, its files, who borrows it, the checks.
    Show {
        book: String,
        #[arg(long)]
        env: Option<String>,
    },
    /// Lend a book to an employee, or take it back (--back). Every book is lent unless taken back.
    Lend {
        book: String,
        /// The employee.
        #[arg(long)]
        to: String,
        #[arg(long)]
        back: bool,
        #[arg(long)]
        env: Option<String>,
    },
    /// Take a book off the shelves (lent to nobody), or put it back with --back.
    Off {
        book: String,
        #[arg(long)]
        back: bool,
    },
    /// Put a book away in the attic (added books and yours; RoVibe's stay: use `off`).
    Attic { book: String },
    /// Bring a book back from the attic.
    Restore { book: String },
    /// Delete a book from the attic for good.
    Delete { book: String },
    /// Add the skills of a GitHub repository or a folder.
    Add {
        /// https://github.com/… or a folder.
        source: String,
        /// Only these skills (comma-separated names).
        #[arg(long, value_delimiter = ',')]
        only: Vec<String>,
    },
    /// File a book written by an employee (a folder with SKILL.md) for the user to read.
    Propose {
        folder: std::path::PathBuf,
        /// Who wrote it.
        #[arg(long)]
        by: Option<String>,
    },
    /// Give a book to an employee to retouch: a mission on a copy, which you then accept or refuse.
    Retouch {
        book: String,
        /// What to change.
        ask: String,
        #[arg(long)]
        employee: String,
        /// The game the session runs in (default: the employee's first game, else the first one).
        #[arg(long)]
        game: Option<String>,
        #[arg(long)]
        env: Option<String>,
    },
    /// Ask an employee to write a new book (it waits for your yes on the proposals shelf).
    Write {
        /// The book's name (letters, digits, dashes).
        name: String,
        /// What it is for.
        need: String,
        #[arg(long)]
        employee: String,
        #[arg(long)]
        game: Option<String>,
        #[arg(long)]
        env: Option<String>,
    },
    /// Retouches waiting for you, or one with its changes.
    Retouches { id: Option<String> },
    /// Accept a retouch (its id) or a proposal (its name).
    Accept { id: String },
    /// Refuse a retouch (its id) or a proposal (its name).
    Refuse { id: String },
    /// Take RoVibe's new edition of a book you retouched.
    NewEdition { book: String },
    /// The changes made to a book.
    History { book: String },
    /// Undo one change of the history (its id).
    Undo { id: String },
}

fn shelf_label(s: Shelf) -> &'static str {
    match s {
        Shelf::Rovibe => "RoVibe's books",
        Shelf::Added => "Added",
        Shelf::Auto => "Automatic (per game)",
        Shelf::Personal => "Your books (~/.claude/skills)",
        Shelf::Proposed => "Waiting for you",
        Shelf::Attic => "Attic",
    }
}

fn flags(b: &Book) -> String {
    let mut f = vec![];
    if b.retired {
        f.push("off the shelves".to_string());
    }
    if b.retouched {
        f.push("retouched".into());
    }
    if b.new_edition {
        f.push("new RoVibe edition".into());
    }
    if b.scripts {
        f.push("scripts".into());
    }
    if !b.games.is_empty() {
        f.push(b.games.join(", "));
    }
    if let Some(by) = &b.by {
        f.push(format!("by {by}"));
    }
    if f.is_empty() {
        String::new()
    } else {
        format!(" [{}]", f.join(" · "))
    }
}

/// The game a library session runs in: the one given, else the first registered.
fn session_game(ctx: &Ctx, game: Option<String>) -> anyhow::Result<games::Game> {
    match game {
        Some(g) => games::get(&ctx.db, &g),
        None => games::list(&ctx.db, None)?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("register a game first: the session runs in one")),
    }
}

pub fn skills_cmd(cmd: SkillsCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    let places = Places::new(&ctx.paths);
    library::ensure(&places)?;
    let games = library::game_folders(&ctx.db, &ctx.config);
    match cmd {
        SkillsCmd::List { shelf } => {
            let books: Vec<Book> = library::list(&places, &games)
                .into_iter()
                .filter(|b| shelf.as_deref().is_none_or(|s| b.shelf.as_str() == s))
                .collect();
            if json {
                return print_json(&books);
            }
            let mut last = None;
            for b in &books {
                if last != Some(b.shelf) {
                    println!("\n{}", shelf_label(b.shelf));
                    last = Some(b.shelf);
                }
                let d: String = b.description.chars().take(90).collect();
                println!("  {:<28} {d}{}", b.name, flags(b));
            }
            for n in library::duplicates(&books) {
                println!("\n! two books named « {n} »: agents read only one of them");
            }
            println!("\nlibrary: {}", display_path(&places.library));
            Ok(())
        }
        SkillsCmd::Show { book, env } => {
            let b = library::get(&places, &games, &book)?;
            let team = memory::environment(&ctx.config, env.as_deref())
                .ok()
                .map(|e| team::list(e, false).unwrap_or_default())
                .unwrap_or_default();
            let lent: Vec<(String, bool)> = team
                .iter()
                .map(|e| {
                    (
                        e.profile.name.clone(),
                        library::is_lent(&b, &e.profile.books_off),
                    )
                })
                .collect();
            let checks = (b.shelf != Shelf::Auto).then(|| library::check(&b.dir, &b.name));
            if json {
                return print_json(&json!({ "book": b, "lent": lent, "checks": checks }));
            }
            println!("{} — {}{}", b.name, shelf_label(b.shelf), flags(&b));
            println!("{}", b.description);
            if let Some(s) = &b.source {
                println!("origin: {s}");
            }
            if let Some(l) = &b.license {
                println!("licence: {l}");
            }
            if b.shelf != Shelf::Auto {
                println!("folder: {}", display_path(&b.dir));
            }
            println!(
                "read {} time(s){}",
                b.reads,
                b.last_reader
                    .as_ref()
                    .map(|r| format!(", last by {r}"))
                    .unwrap_or_default()
            );
            for f in &b.files {
                println!("  {:<40} {:>7} B  {}", f.path, f.bytes, f.kind);
            }
            if b.lendable() {
                for (n, on) in &lent {
                    println!("  {} {n}", if *on { "lent to" } else { "taken back from" });
                }
            }
            for c in checks.unwrap_or_default() {
                println!("  [{}] {}", if c.ok { "ok" } else { "!!" }, c.detail);
            }
            Ok(())
        }
        SkillsCmd::Lend {
            book,
            to,
            back,
            env,
        } => {
            let b = library::get(&places, &games, &book)?;
            anyhow::ensure!(
                b.lendable(),
                "« {book} » is not lent per employee ({})",
                shelf_label(b.shelf)
            );
            let e = memory::environment(&ctx.config, env.as_deref())?;
            let emp = team::lend(e, &to, &book, !back, ctx.config.memory.git)?;
            if json {
                return print_json(&emp);
            }
            println!(
                "{book} {} {}",
                if back { "taken back from" } else { "lent to" },
                emp.profile.name
            );
            Ok(())
        }
        SkillsCmd::Off { book, back } => {
            library::set_retired(&places, &games, &book, !back)?;
            println!(
                "{book} {}",
                if back {
                    "is back on the shelves"
                } else {
                    "is off the shelves: lent to nobody"
                }
            );
            Ok(())
        }
        SkillsCmd::Attic { book } => {
            let to = library::to_attic(&places, &book)?;
            println!("{book} put away: {}", display_path(&to));
            Ok(())
        }
        SkillsCmd::Restore { book } => {
            let to = library::restore(&places, &book)?;
            println!("{book} is back: {}", display_path(&to));
            Ok(())
        }
        SkillsCmd::Delete { book } => {
            library::delete(&places, &book)?;
            println!("{book} deleted");
            Ok(())
        }
        SkillsCmd::Add { source, only } => {
            let added = library::add(&places, &source, &only)?;
            if json {
                return print_json(&added);
            }
            println!("added: {}", added.join(", "));
            println!("lent to every employee; read them with `rovibe skills show <name>`");
            Ok(())
        }
        SkillsCmd::Propose { folder, by } => {
            let n = library::propose(&places, &folder, by.as_deref())?;
            println!("{n} is waiting for the user's yes (`rovibe skills accept {n}`)");
            Ok(())
        }
        SkillsCmd::Retouch {
            book,
            ask,
            employee,
            game,
            env,
        } => {
            let e = memory::environment(&ctx.config, env.as_deref())?;
            let emp = team::current(e, &employee)?;
            let g = session_game(&ctx, game.or_else(|| emp.profile.games.first().cloned()))?;
            let (r, a) = library::launch_retouch(
                &ctx.db,
                &ctx.config,
                &ctx.paths,
                &g,
                &employee,
                &book,
                &ask,
                &rovibe_exe(),
            )?;
            if json {
                return print_json(&json!({ "retouch": r, "agent": a }));
            }
            println!(
                "{} retouches {book} (agent #{} « {} », copy: {})",
                emp.profile.name,
                a.id,
                a.name,
                display_path(&r.draft)
            );
            println!("when it is done: rovibe skills retouches {}", r.id);
            Ok(())
        }
        SkillsCmd::Write {
            name,
            need,
            employee,
            game,
            env,
        } => {
            let e = memory::environment(&ctx.config, env.as_deref())?;
            let emp = team::current(e, &employee)?;
            let g = session_game(&ctx, game.or_else(|| emp.profile.games.first().cloned()))?;
            let (d, a) = library::launch_writing(
                &ctx.db,
                &ctx.config,
                &ctx.paths,
                &g,
                &employee,
                &name,
                &need,
                &rovibe_exe(),
            )?;
            if json {
                return print_json(&json!({ "folder": d, "agent": a }));
            }
            println!(
                "{} writes {name} (agent #{} « {} »), in {}",
                emp.profile.name,
                a.id,
                a.name,
                display_path(&d)
            );
            Ok(())
        }
        SkillsCmd::Retouches { id } => match id {
            None => {
                let list = library::retouches(&places);
                if json {
                    return print_json(&list);
                }
                if list.is_empty() {
                    println!("no retouch waiting");
                }
                for r in list {
                    println!(
                        "{}  {} by {}: {}",
                        r.id,
                        r.book,
                        r.employee,
                        r.ask.lines().next().unwrap_or_default()
                    );
                }
                Ok(())
            }
            Some(id) => {
                let r = library::retouch(&places, &id)?;
                let diff = library::retouch_diff(&places, &r)?;
                let checks = library::check(&r.draft, &r.book);
                if json {
                    return print_json(&json!({ "retouch": r, "diff": diff, "checks": checks }));
                }
                println!("{} by {}: {}\n", r.book, r.employee, r.ask);
                if diff.is_empty() {
                    println!("(nothing changed yet)");
                }
                for l in diff {
                    println!(
                        "{}{}",
                        if l.kind == '@' {
                            "@@ ".to_string()
                        } else {
                            l.kind.to_string()
                        },
                        l.text
                    );
                }
                println!();
                for c in checks {
                    println!("[{}] {}", if c.ok { "ok" } else { "!!" }, c.detail);
                }
                println!("\nrovibe skills accept {id}   ·   rovibe skills refuse {id}");
                Ok(())
            }
        },
        SkillsCmd::Accept { id } => {
            if library::retouch(&places, &id).is_ok() {
                library::accept_retouch(&places, &id)?;
                println!("retouch accepted: the next sessions read the new version");
            } else {
                library::accept_proposal(&places, &id)?;
                println!("{id} is on the shelves, lent to every employee");
            }
            Ok(())
        }
        SkillsCmd::Refuse { id } => {
            if library::retouch(&places, &id).is_ok() {
                library::reject_retouch(&places, &id)?;
                println!("retouch refused: the book stays as it was");
            } else {
                library::reject_proposal(&places, &id)?;
                println!("proposal {id} refused");
            }
            Ok(())
        }
        SkillsCmd::NewEdition { book } => {
            library::take_new_edition(&places, &book)?;
            println!("{book}: RoVibe's edition is back (your version stays in the history)");
            Ok(())
        }
        SkillsCmd::History { book } => {
            let h = library::history(&places, &book, 30)?;
            if json {
                return print_json(&h);
            }
            for c in h {
                println!(
                    "{}  {}  {}",
                    c.id,
                    rovibe_core::util::stamp(c.at),
                    c.message
                );
            }
            Ok(())
        }
        SkillsCmd::Undo { id } => {
            let out = library::undo(&places, &id)?;
            println!("{out}");
            Ok(())
        }
    }
}

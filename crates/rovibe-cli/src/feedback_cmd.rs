//! `rovibe feedback …`: what players told the games (Feedback module, feedback.rs): read, sort, reply.

use clap::Subcommand;
use rovibe_core::feedback::{self, Filter, Triage};
use rovibe_core::{Ctx, games};
use serde_json::json;

use crate::assets_cmd::actor;
use crate::print_json;

#[derive(Subcommand)]
pub enum FeedbackCmd {
    /// Players' feedback, newest first.
    List {
        /// One game (default: every game).
        #[arg(long)]
        game: Option<String>,
        /// new, read, replied, ignored, open (new or read), drafts, untriaged or all.
        #[arg(long, default_value = "open")]
        status: String,
        /// bug, suggestion, praise or other.
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, default_value_t = 50)]
        limit: usize,
        /// Agents' summaries in place of what the players wrote (when there is one).
        #[arg(long)]
        summaries: bool,
    },
    /// One feedback, whole.
    Show { id: i64 },
    /// Sort a feedback: a neutral summary, a topic, a priority, what to do. Marks it read.
    Triage {
        id: i64,
        #[arg(long)]
        summary: Option<String>,
        #[arg(long)]
        category: Option<String>,
        /// 1 (urgent) .. 3 (low).
        #[arg(long)]
        priority: Option<i64>,
        #[arg(long)]
        note: Option<String>,
        /// read or ignored.
        #[arg(long)]
        status: Option<String>,
    },
    /// Reply to the player, with an optional reward the game declared (Feedback.setRewards). The
    /// player's server hands it over when they play. Run by an agent with
    /// `stats.feedback_agent_replies = "draft"`, the reply waits for your yes in the window.
    Reply {
        id: i64,
        text: String,
        /// A reward name from `rovibe feedback rewards`.
        #[arg(long)]
        reward: Option<String>,
        /// How much of it (default 1; at most the game's max).
        #[arg(long)]
        amount: Option<f64>,
    },
    /// Send the reply an agent drafted (or drop it with --discard).
    SendDraft {
        id: i64,
        #[arg(long)]
        discard: bool,
    },
    /// Mark a feedback new, read or ignored.
    Mark { id: i64, status: String },
    /// The rewards a game says a reply may give.
    Rewards {
        #[arg(long)]
        game: String,
    },
    /// How many wait, per game.
    Count {
        #[arg(long)]
        game: Option<String>,
    },
}

fn line(f: &feedback::Feedback, summaries: bool) -> String {
    let words = match (&f.summary, summaries) {
        (Some(s), true) => format!("[summary] {s}"),
        _ => f.text.replace('\n', " "),
    };
    let mut extra = vec![];
    if let Some(p) = f.priority {
        extra.push(format!("P{p}"));
    }
    if let Some(c) = &f.category {
        extra.push(c.clone());
    }
    if f.draft.is_some() && f.status != "replied" {
        extra.push("draft waiting".into());
    }
    if let Some(r) = &f.reward {
        extra.push(format!("gave {} {}", r.amount, r.name));
    }
    if f.status == "replied" {
        extra.push(if f.delivered_at.is_some() {
            "delivered".into()
        } else {
            "not delivered yet".into()
        });
    }
    format!(
        "#{} {} {} {} {}{}: {}",
        f.id,
        crate::fmt_time(f.t as i64),
        f.game,
        f.kind,
        f.status,
        if extra.is_empty() {
            String::new()
        } else {
            format!(" ({})", extra.join(", "))
        },
        words
    )
}

pub fn feedback_cmd(c: FeedbackCmd, json: bool) -> anyhow::Result<()> {
    let ctx = Ctx::open()?;
    match c {
        FeedbackCmd::List {
            game,
            status,
            kind,
            limit,
            summaries,
        } => {
            let game_id = game
                .map(|g| games::get(&ctx.db, &g).map(|g| g.id))
                .transpose()?;
            let list = feedback::list(
                &ctx.db,
                &Filter {
                    game_id,
                    status: Some(status),
                    kind,
                    limit,
                },
            )?;
            if json {
                print_json(&list)?;
            } else if list.is_empty() {
                println!("no feedback");
            } else {
                for f in &list {
                    println!("{}", line(f, summaries));
                }
            }
        }
        FeedbackCmd::Show { id } => {
            let f = feedback::get(&ctx.db, id)?;
            if json {
                print_json(&f)?;
            } else {
                println!("{}", line(&f, false));
                println!(
                    "player: {} ({})",
                    f.name.as_deref().unwrap_or("?"),
                    f.user_id
                );
                for (k, v) in [
                    ("summary", &f.summary),
                    ("note", &f.note),
                    ("reply", &f.reply),
                ] {
                    if let Some(v) = v {
                        println!("{k}: {v}");
                    }
                }
                if let Some(d) = &f.draft {
                    println!(
                        "draft{}: {}{}",
                        d.by.as_deref()
                            .map(|b| format!(" by {b}"))
                            .unwrap_or_default(),
                        d.text,
                        d.reward
                            .as_ref()
                            .map(|r| format!(" (+{} {})", r.amount, r.name))
                            .unwrap_or_default()
                    );
                }
            }
        }
        FeedbackCmd::Triage {
            id,
            summary,
            category,
            priority,
            note,
            status,
        } => {
            let f = feedback::triage(
                &ctx.db,
                id,
                &Triage {
                    summary,
                    category,
                    priority,
                    note,
                    status,
                },
                &actor(),
            )?;
            if json {
                print_json(&f)?;
            } else {
                println!("{}", line(&f, true));
            }
        }
        FeedbackCmd::Reply {
            id,
            text,
            reward,
            amount,
        } => {
            let a = feedback::answer(
                &ctx,
                id,
                &text,
                reward.as_deref().map(|r| (r, amount)),
                &actor(),
            )?;
            if json {
                print_json(&a)?;
            } else if a.sent {
                println!("sent: the player gets it on their next visit");
            } else {
                println!("kept as a draft: the developer sends it from the Feedback view");
            }
        }
        FeedbackCmd::SendDraft { id, discard } => {
            let f = feedback::get(&ctx.db, id)?;
            let Some(d) = f.draft else {
                anyhow::bail!("feedback #{id} has no draft");
            };
            if discard {
                feedback::discard_draft(&ctx.db, id)?;
                if json {
                    print_json(&json!({"discarded": true}))?;
                } else {
                    println!("draft dropped");
                }
            } else {
                anyhow::ensure!(
                    !rovibe_core::procs::run_by_agent(),
                    "an agent's draft is sent by the developer"
                );
                let reward = d.reward.as_ref().map(|r| (r.name.as_str(), Some(r.amount)));
                let a = feedback::answer(&ctx, id, &d.text, reward, "user")?;
                if json {
                    print_json(&a)?;
                } else {
                    println!("sent: the player gets it on their next visit");
                }
            }
        }
        FeedbackCmd::Mark { id, status } => {
            feedback::mark(&ctx.db, id, &status, &actor())?;
            if json {
                print_json(&json!({"id": id, "status": status}))?;
            }
        }
        FeedbackCmd::Rewards { game } => {
            let g = games::get(&ctx.db, &game)?;
            let list = feedback::rewards(&ctx.db, g.id)?;
            if json {
                print_json(&list)?;
            } else if list.is_empty() {
                println!(
                    "« {} » declares no rewards (its code calls Feedback.setRewards to say what replies may give)",
                    g.name
                );
            } else {
                for r in list {
                    println!(
                        "{}{}{}",
                        r.name,
                        r.max.map(|m| format!(" (at most {m})")).unwrap_or_default(),
                        r.description.map(|d| format!(": {d}")).unwrap_or_default()
                    );
                }
            }
        }
        FeedbackCmd::Count { game } => {
            let game_id = game
                .map(|g| games::get(&ctx.db, &g).map(|g| g.id))
                .transpose()?;
            let c = feedback::counts(&ctx.db, game_id)?;
            if json {
                print_json(&c)?;
            } else {
                println!(
                    "{} new, {} to answer, {} drafts waiting, {} in all",
                    c.new, c.open, c.drafts, c.total
                );
            }
        }
    }
    Ok(())
}

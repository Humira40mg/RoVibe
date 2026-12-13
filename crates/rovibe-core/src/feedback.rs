//! Players' feedback (the Feedback module, next to Live in each game): bug reports, suggestions,
//! praise. The game sends them with its live stats (`fb` events); RoVibe keeps them here, the developer
//! or an agent sorts them (a neutral summary, a topic, a priority) and replies, with an optional reward
//! from the list the game declares (`fr` events). A reply goes to the data store entry `fb-<userId>`,
//! where the player's server finds it, hands it to the game and says so (`fd` events).

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::games::Game;

pub const KINDS: [&str; 4] = ["bug", "suggestion", "praise", "other"];
pub const STATUSES: [&str; 4] = ["new", "read", "replied", "ignored"];
/// Longest reply sent to a player.
pub const MAX_REPLY: usize = 500;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Feedback {
    pub id: i64,
    pub game: String,
    pub game_id: i64,
    /// The id the game gave it.
    pub fid: String,
    pub user_id: i64,
    pub name: Option<String>,
    pub kind: String,
    pub text: String,
    pub t: f64,
    pub status: String,
    pub summary: Option<String>,
    pub category: Option<String>,
    pub priority: Option<i64>,
    pub note: Option<String>,
    pub triaged_by: Option<String>,
    pub draft: Option<Draft>,
    /// The last reply sent (a feedback may be answered again).
    pub reply_id: Option<String>,
    pub reply: Option<String>,
    pub reward: Option<Reward>,
    pub replied_at: Option<i64>,
    pub replied_by: Option<String>,
    pub delivered_at: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Reward {
    pub name: String,
    pub amount: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Draft {
    pub text: String,
    pub reward: Option<Reward>,
    pub by: Option<String>,
}

/// One reward the game can give with a reply (`Feedback.setRewards`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RewardKind {
    pub name: String,
    /// The most one reply may give.
    #[serde(default)]
    pub max: Option<f64>,
    #[serde(default)]
    pub description: Option<String>,
}

// -------------------------------------------------------------------------------------------------
// From the game

fn text(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// Stores one feedback event of a batch (live::ingest): `fb` (a player's feedback: id, kind, text,
/// name), `fr` (the rewards: a JSON list), `fd` (a reply handed to the player: its id). False when the
/// event is not one (missing fields).
pub fn ingest(
    conn: &Connection,
    game_id: i64,
    server: &str,
    kind: &str,
    t: f64,
    user: i64,
    e: &Value,
) -> anyhow::Result<bool> {
    match kind {
        "fb" => {
            let (Some(fid), Some(body)) = (text(&e[3]), text(&e[5])) else {
                return Ok(false);
            };
            let k = text(&e[4]).unwrap_or_default().to_lowercase();
            let k = if KINDS.contains(&k.as_str()) {
                k
            } else {
                "other".into()
            };
            let body: String = body.trim().chars().take(2000).collect();
            if fid.is_empty() || body.is_empty() {
                return Ok(false);
            }
            conn.execute(
                "INSERT OR IGNORE INTO feedback (game_id, fid, user_id, name, kind, text, t, server)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![game_id, fid, user, text(&e[6]), k, body, t, server],
            )?;
        }
        "fr" => {
            let list: Vec<RewardKind> = match &e[3] {
                Value::String(s) => serde_json::from_str(s).unwrap_or_default(),
                v => serde_json::from_value(v.clone()).unwrap_or_default(),
            };
            let list: Vec<RewardKind> = list
                .into_iter()
                .filter(|r| !r.name.trim().is_empty())
                .collect();
            conn.execute(
                "INSERT INTO feedback_rewards (game_id, catalog, t) VALUES (?1, ?2, ?3)
                 ON CONFLICT (game_id) DO UPDATE SET
                   catalog = CASE WHEN excluded.t >= t THEN excluded.catalog ELSE catalog END,
                   t = MAX(t, excluded.t)",
                params![game_id, serde_json::to_string(&list)?, t],
            )?;
        }
        "fd" => {
            let Some(reply) = text(&e[3]) else {
                return Ok(false);
            };
            conn.execute(
                "UPDATE feedback SET delivered_at = ?1
                 WHERE game_id = ?2 AND user_id = ?3 AND reply_id = ?4 AND delivered_at IS NULL",
                params![t, game_id, user, reply],
            )?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// The rewards the game declared last (empty when it declares none).
pub fn rewards(conn: &Connection, game_id: i64) -> anyhow::Result<Vec<RewardKind>> {
    let s: Option<String> = conn
        .query_row(
            "SELECT catalog FROM feedback_rewards WHERE game_id = ?1",
            [game_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(s.and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default())
}

// -------------------------------------------------------------------------------------------------
// Reading

const COLUMNS: &str = "f.id, g.slug, f.game_id, f.fid, f.user_id, f.name, f.kind, f.text, f.t, f.status, \
     f.summary, f.category, f.priority, f.note, f.triaged_by, f.draft, f.draft_reward_name, \
     f.draft_reward_amount, f.drafted_by, f.reply, f.reward_name, f.reward_amount, f.replied_at, \
     f.replied_by, f.delivered_at, f.reply_id";

fn row(r: &rusqlite::Row) -> rusqlite::Result<Feedback> {
    let reward = |name: Option<String>, amount: Option<f64>| {
        name.map(|name| Reward {
            name,
            amount: amount.unwrap_or(1.0),
        })
    };
    let draft: Option<String> = r.get(15)?;
    Ok(Feedback {
        id: r.get(0)?,
        game: r.get(1)?,
        game_id: r.get(2)?,
        fid: r.get(3)?,
        user_id: r.get(4)?,
        name: r.get(5)?,
        kind: r.get(6)?,
        text: r.get(7)?,
        t: r.get(8)?,
        status: r.get(9)?,
        summary: r.get(10)?,
        category: r.get(11)?,
        priority: r.get(12)?,
        note: r.get(13)?,
        triaged_by: r.get(14)?,
        draft: match draft {
            Some(text) => Some(Draft {
                text,
                reward: reward(r.get(16)?, r.get(17)?),
                by: r.get(18)?,
            }),
            None => None,
        },
        reply: r.get(19)?,
        reward: reward(r.get(20)?, r.get(21)?),
        replied_at: r.get(22)?,
        replied_by: r.get(23)?,
        delivered_at: r.get(24)?,
        reply_id: r.get(25)?,
    })
}

/// Which feedback to list.
#[derive(Debug, Clone, Default)]
pub struct Filter {
    pub game_id: Option<i64>,
    /// `new`, `read`, `replied`, `ignored`, `open` (new or read), `drafts` (an agent's reply waits),
    /// `untriaged` (no summary yet); `None`: all.
    pub status: Option<String>,
    pub kind: Option<String>,
    /// Newest first, at most this many (0: 200).
    pub limit: usize,
}

pub fn list(conn: &Connection, f: &Filter) -> anyhow::Result<Vec<Feedback>> {
    let mut sql =
        format!("SELECT {COLUMNS} FROM feedback f JOIN game g ON g.id = f.game_id WHERE 1");
    let mut args: Vec<rusqlite::types::Value> = vec![];
    if let Some(g) = f.game_id {
        args.push(g.into());
        sql.push_str(&format!(" AND f.game_id = ?{}", args.len()));
    }
    match f.status.as_deref() {
        None | Some("all") | Some("") => {}
        Some("open") => sql.push_str(" AND f.status IN ('new', 'read')"),
        Some("drafts") => sql.push_str(" AND f.draft IS NOT NULL AND f.status != 'replied'"),
        Some("untriaged") => sql.push_str(" AND f.summary IS NULL AND f.status != 'ignored'"),
        Some(s) if STATUSES.contains(&s) => {
            args.push(s.to_string().into());
            sql.push_str(&format!(" AND f.status = ?{}", args.len()));
        }
        Some(s) => anyhow::bail!(
            "unknown status « {s} »: new, read, replied, ignored, open, drafts, untriaged or all"
        ),
    }
    if let Some(k) = &f.kind {
        if !KINDS.contains(&k.as_str()) {
            anyhow::bail!("unknown kind « {k} »: bug, suggestion, praise or other");
        }
        args.push(k.clone().into());
        sql.push_str(&format!(" AND f.kind = ?{}", args.len()));
    }
    let limit = if f.limit == 0 { 200 } else { f.limit };
    sql.push_str(&format!(" ORDER BY f.t DESC, f.id DESC LIMIT {limit}"));
    let mut st = conn.prepare(&sql)?;
    let out = st
        .query_map(rusqlite::params_from_iter(args), row)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(out)
}

pub fn get(conn: &Connection, id: i64) -> anyhow::Result<Feedback> {
    conn.query_row(
        &format!(
            "SELECT {COLUMNS} FROM feedback f JOIN game g ON g.id = f.game_id WHERE f.id = ?1"
        ),
        [id],
        row,
    )
    .optional()?
    .ok_or_else(|| anyhow::anyhow!("no feedback #{id}"))
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Counts {
    pub new: i64,
    pub open: i64,
    pub drafts: i64,
    pub total: i64,
}

/// How many feedbacks wait (all games when `game_id` is `None`).
pub fn counts(conn: &Connection, game_id: Option<i64>) -> anyhow::Result<Counts> {
    Ok(conn.query_row(
        "SELECT COALESCE(SUM(status = 'new'), 0), COALESCE(SUM(status IN ('new', 'read')), 0),
                COALESCE(SUM(draft IS NOT NULL AND status != 'replied'), 0), COUNT(*)
         FROM feedback WHERE ?1 IS NULL OR game_id = ?1",
        [game_id],
        |r| {
            Ok(Counts {
                new: r.get(0)?,
                open: r.get(1)?,
                drafts: r.get(2)?,
                total: r.get(3)?,
            })
        },
    )?)
}

// -------------------------------------------------------------------------------------------------
// Sorting and replying

pub fn mark(conn: &Connection, id: i64, status: &str, by: &str) -> anyhow::Result<()> {
    if !["new", "read", "ignored"].contains(&status) {
        anyhow::bail!("a feedback can be marked new, read or ignored (replying marks it replied)");
    }
    let f = get(conn, id)?;
    conn.execute(
        "UPDATE feedback SET status = ?1 WHERE id = ?2",
        params![status, id],
    )?;
    crate::journal::log(
        conn,
        by,
        Some(f.game_id),
        "feedback.marked",
        &json!({"feedback": id, "status": status}),
    )?;
    Ok(())
}

/// An agent's (or the developer's) reading of a feedback.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Triage {
    /// A short neutral summary, read in place of the player's words.
    pub summary: Option<String>,
    pub category: Option<String>,
    /// 1 (urgent) .. 3 (low).
    pub priority: Option<i64>,
    /// What to do about it.
    pub note: Option<String>,
    /// Also mark it: `read` or `ignored` (spam, insults, nothing to act on).
    pub status: Option<String>,
}

pub fn triage(conn: &Connection, id: i64, t: &Triage, by: &str) -> anyhow::Result<Feedback> {
    let f = get(conn, id)?;
    if let Some(p) = t.priority {
        if !(1..=3).contains(&p) {
            anyhow::bail!("priority is 1 (urgent), 2 or 3 (low)");
        }
    }
    let status = match t.status.as_deref() {
        None if f.status == "new" => "read",
        None => &f.status,
        Some(s @ ("read" | "ignored" | "new")) => s,
        Some(s) => anyhow::bail!("status « {s} »: read, ignored or new"),
    };
    let clean = |s: &Option<String>| {
        s.as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    conn.execute(
        "UPDATE feedback SET summary = COALESCE(?1, summary), category = COALESCE(?2, category),
           priority = COALESCE(?3, priority), note = COALESCE(?4, note), status = ?5, triaged_by = ?6
         WHERE id = ?7",
        params![
            clean(&t.summary),
            clean(&t.category),
            t.priority,
            clean(&t.note),
            status,
            by,
            id
        ],
    )?;
    crate::journal::log(
        conn,
        by,
        Some(f.game_id),
        "feedback.triaged",
        &json!({"feedback": id, "category": t.category, "priority": t.priority, "status": status}),
    )?;
    get(conn, id)
}

/// Checks a reply and its reward against the game's rewards; the reward amount defaults to 1.
pub fn check_reply(
    conn: &Connection,
    f: &Feedback,
    text: &str,
    reward: Option<(&str, Option<f64>)>,
) -> anyhow::Result<(String, Option<Reward>)> {
    let text = text.trim();
    if text.is_empty() {
        anyhow::bail!("the reply is empty");
    }
    if text.chars().count() > MAX_REPLY {
        anyhow::bail!("the reply is longer than {MAX_REPLY} characters");
    }
    let reward = match reward {
        None => None,
        Some((name, amount)) => {
            let list = rewards(conn, f.game_id)?;
            if list.is_empty() {
                anyhow::bail!(
                    "« {} » declares no rewards: its code calls Feedback.setRewards({{…}}) to say what a reply may give",
                    f.game
                );
            }
            let Some(kind) = list
                .iter()
                .find(|r| r.name.eq_ignore_ascii_case(name.trim()))
            else {
                let names: Vec<&str> = list.iter().map(|r| r.name.as_str()).collect();
                anyhow::bail!("no reward « {name} »: {}", names.join(", "));
            };
            let amount = amount.unwrap_or(1.0);
            if !(amount > 0.0 && amount.is_finite()) {
                anyhow::bail!("a reward amount is more than 0");
            }
            if let Some(max) = kind.max.filter(|m| amount > *m) {
                anyhow::bail!("at most {max} {} a reply", kind.name);
            }
            Some(Reward {
                name: kind.name.clone(),
                amount,
            })
        }
    };
    Ok((text.to_string(), reward))
}

/// Keeps an agent's reply for the developer to send (`stats.feedback_agent_replies = "draft"`).
pub fn save_draft(
    conn: &Connection,
    id: i64,
    text: &str,
    reward: Option<(&str, Option<f64>)>,
    by: &str,
) -> anyhow::Result<Feedback> {
    let f = get(conn, id)?;
    let (text, reward) = check_reply(conn, &f, text, reward)?;
    conn.execute(
        "UPDATE feedback SET draft = ?1, draft_reward_name = ?2, draft_reward_amount = ?3, drafted_by = ?4,
           status = CASE status WHEN 'new' THEN 'read' ELSE status END
         WHERE id = ?5",
        params![
            text,
            reward.as_ref().map(|r| r.name.clone()),
            reward.as_ref().map(|r| r.amount),
            by,
            id
        ],
    )?;
    crate::journal::log(
        conn,
        by,
        Some(f.game_id),
        "feedback.drafted",
        &json!({"feedback": id, "reward": reward}),
    )?;
    get(conn, id)
}

pub fn discard_draft(conn: &Connection, id: i64) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE feedback SET draft = NULL, draft_reward_name = NULL, draft_reward_amount = NULL,
           drafted_by = NULL WHERE id = ?1",
        [id],
    )?;
    Ok(())
}

/// What goes to the player's entry: `{id, text, kind, feedback, reward?}`.
pub fn reply_value(f: &Feedback, reply_id: &str, text: &str, reward: Option<&Reward>) -> Value {
    let mut v = json!({"id": reply_id, "text": text, "kind": f.kind, "feedback": f.fid});
    if let Some(r) = reward {
        v["reward"] = json!({"name": r.name, "amount": r.amount});
    }
    v
}

/// Sends a reply (and its reward) to the player: written to the data store entry the player's server
/// reads, then recorded here. A feedback may be answered again (a new reply).
pub fn reply(
    conn: &Connection,
    client: &crate::live::Client,
    game: &Game,
    id: i64,
    text: &str,
    reward: Option<(&str, Option<f64>)>,
    by: &str,
) -> anyhow::Result<Feedback> {
    let f = get(conn, id)?;
    if f.game_id != game.id {
        anyhow::bail!("feedback #{id} is not « {} »'s", game.slug);
    }
    let universe = game.universe_id.ok_or_else(|| {
        anyhow::anyhow!(
            "« {} » has no universe id (rovibe game edit {} --link …)",
            game.name,
            game.slug
        )
    })?;
    let (text, reward) = check_reply(conn, &f, text, reward)?;
    // Unique per reply (a feedback may be answered twice within a second).
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let reply_id = format!("{}-{:x}", f.fid, nanos);
    client
        .push_reply(
            universe,
            f.user_id,
            &reply_value(&f, &reply_id, &text, reward.as_ref()),
        )
        .map_err(|e| anyhow::anyhow!(crate::live::explain_reply(&e)))?;
    record_reply(conn, &f, &reply_id, &text, reward.as_ref(), by)?;
    get(conn, id)
}

/// Records a reply that was sent.
pub fn record_reply(
    conn: &Connection,
    f: &Feedback,
    reply_id: &str,
    text: &str,
    reward: Option<&Reward>,
    by: &str,
) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE feedback SET status = 'replied', reply_id = ?1, reply = ?2, reward_name = ?3,
           reward_amount = ?4, replied_at = ?5, replied_by = ?6, delivered_at = NULL, draft = NULL,
           draft_reward_name = NULL, draft_reward_amount = NULL, drafted_by = NULL
         WHERE id = ?7",
        params![
            reply_id,
            text,
            reward.map(|r| r.name.clone()),
            reward.map(|r| r.amount),
            crate::util::now(),
            by,
            f.id
        ],
    )?;
    crate::journal::log(
        conn,
        by,
        Some(f.game_id),
        "feedback.replied",
        &json!({"feedback": f.id, "user": f.user_id, "reward": reward}),
    )?;
    Ok(())
}

/// What became of a reply: sent to the player, or kept as a draft for the developer.
#[derive(Debug, Clone, Serialize)]
pub struct Answered {
    pub sent: bool,
    pub feedback: Feedback,
}

/// A reply from `by`: an agent's (`agent…`) is only a draft when `stats.feedback_agent_replies` is
/// `draft`; the developer's (and the rest) are sent.
pub fn answer(
    ctx: &crate::Ctx,
    id: i64,
    text: &str,
    reward: Option<(&str, Option<f64>)>,
    by: &str,
) -> anyhow::Result<Answered> {
    if by.starts_with("agent") && ctx.config.stats.feedback_agent_replies == "draft" {
        return Ok(Answered {
            sent: false,
            feedback: save_draft(&ctx.db, id, text, reward, by)?,
        });
    }
    let f = get(&ctx.db, id)?;
    let game = crate::games::get(&ctx.db, &f.game)?;
    let Some((key, _)) = crate::live::key(&ctx.paths)? else {
        anyhow::bail!(
            "no key for live stats: replies go through it (rovibe stats key set live), with \
             universe-datastores Create entry and Update entry added"
        );
    };
    let client = crate::live::Client::new(&key);
    Ok(Answered {
        sent: true,
        feedback: reply(&ctx.db, &client, &game, id, text, reward, by)?,
    })
}

/// The window's "Ask an agent to handle the feedback" task; `language` is the window's (a name:
/// « French »).
pub fn agent_task(language: &str, drafts: bool) -> String {
    let send = if drafts {
        "Your replies are kept as drafts for the developer to approve (feedback_reply does that for you)."
    } else {
        "Your replies go to the players at once: write each one as the game's team would."
    };
    format!(
        "Handle the players' feedback of this game, so the developer does not have to read it.\n\n\
         1. feedback_list (status « untriaged », then « open ») to see what is waiting, and the rewards the game can give.\n\
         2. For each one, feedback_triage: a short neutral summary in {language} (what the player reports or wants, \
         without insults or harsh words), a category, a priority (1 urgent bug or a frequent request, 3 low), \
         a note on what to do. Spam, insults and nonsense: status « ignored », no reply.\n\
         3. Reply where it helps (feedback_reply): thank them, say what will happen (a bug confirmed and \
         looked at, a suggestion noted), never promise a date. Reply in the player's language. Short, friendly, \
         one or two sentences. {send}\n\
         4. Rewards: only for a real bug report with details, or a suggestion the game will use; never for \
         praise alone or for asking. Keep amounts small and well under the maximum.\n\
         5. Then give the developer a short summary in {language}: the bugs to fix first, the most requested \
         ideas, the general mood, and what you replied and gave. Write the bugs and ideas that matter in \
         the game's memory (memory_write) so other agents find them."
    )
}

/// The window's "Ask an agent to add a feedback form" task.
pub fn form_task(language: &str) -> String {
    format!(
        "Add a way for players to send feedback in this game, through RoVibe's Feedback module (next to Live in \
         the RoVibe folder of the server code; read the rovibe-stats skill, section Feedback). Answer the developer \
         in {language}.\n\
         1. A small button that opens a form (kind: bug, suggestion, other; a text box; Send), in the game's style \
         and translated like the rest of the game's UI. Only players who played a few minutes see it.\n\
         2. A RemoteEvent to the server, which calls Feedback.submit(player, kind, text) and tells the player \
         whether it was sent (or why not: too soon, too many).\n\
         3. Feedback.setRewards with what a reply may give, using the game's own currencies or items, with small \
         maximums; ask the developer if you are unsure which.\n\
         4. Feedback.onReply: show the reply to the player (a notification or a small panel) and give the reward \
         through the game's own saving code, exactly once; return false while it cannot be shown or given.\n\
         5. Test it in Studio (the module prints feedback there), then tell the developer it is ready to publish."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Connection, i64) {
        let conn = crate::db::open_in_memory().unwrap();
        conn.execute(
            "INSERT INTO game (slug, name, environment, folder_name, created_at, updated_at)
             VALUES ('boats', 'Boats', 'main', 'Boats', 0, 0)",
            [],
        )
        .unwrap();
        let id = conn.last_insert_rowid();
        (conn, id)
    }

    #[test]
    fn stores_sorts_and_replies() {
        let (conn, g) = setup();
        let fb = json!(["fb", 100.0, 7, "abc", "BUG", " the boat sinks ", "Pat"]);
        assert!(ingest(&conn, g, "srv", "fb", 100.0, 7, &fb).unwrap());
        // Sent twice (queue and record): stored once.
        ingest(&conn, g, "srv", "fb", 100.0, 7, &fb).unwrap();
        let odd = json!(["fb", 101.0, 8, "def", "rant", "hello", null]);
        ingest(&conn, g, "srv", "fb", 101.0, 8, &odd).unwrap();
        let all = list(&conn, &Filter::default()).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].kind, "other"); // unknown kinds are "other"; newest first
        assert_eq!(all[1].text, "the boat sinks");
        assert_eq!(all[1].kind, "bug");
        assert_eq!(counts(&conn, Some(g)).unwrap().new, 2);

        let id = all[1].id;
        let f = triage(
            &conn,
            id,
            &Triage {
                summary: Some("Boat sinks on spawn".into()),
                priority: Some(1),
                ..Default::default()
            },
            "agent",
        )
        .unwrap();
        assert_eq!(f.status, "read");
        assert_eq!(f.priority, Some(1));
        assert_eq!(
            list(
                &conn,
                &Filter {
                    status: Some("untriaged".into()),
                    ..Default::default()
                }
            )
            .unwrap()
            .len(),
            1
        );

        // Rewards: none declared, then a catalog (the newest wins).
        assert!(check_reply(&conn, &f, "Thanks!", Some(("Coins", Some(5.0)))).is_err());
        let fr = |t: f64, c: &str| json!(["fr", t, 0, c]);
        ingest(
            &conn,
            g,
            "s",
            "fr",
            50.0,
            0,
            &fr(50.0, r#"[{"name":"Gems","max":1}]"#),
        )
        .unwrap();
        ingest(
            &conn,
            g,
            "s",
            "fr",
            60.0,
            0,
            &fr(60.0, r#"[{"name":"Coins","max":100}]"#),
        )
        .unwrap();
        ingest(
            &conn,
            g,
            "s",
            "fr",
            55.0,
            0,
            &fr(55.0, r#"[{"name":"Old"}]"#),
        )
        .unwrap();
        assert_eq!(rewards(&conn, g).unwrap()[0].name, "Coins");
        assert!(check_reply(&conn, &f, "Thanks!", Some(("coins", Some(500.0)))).is_err());
        assert!(check_reply(&conn, &f, "  ", None).is_err());
        let (text, reward) =
            check_reply(&conn, &f, " Thanks! ", Some(("coins", Some(50.0)))).unwrap();
        assert_eq!(text, "Thanks!");
        assert_eq!(reward.as_ref().unwrap().name, "Coins");

        // A draft, then the reply sent: the draft goes.
        let d = save_draft(
            &conn,
            id,
            "Thanks, we fix it",
            Some(("Coins", Some(20.0))),
            "agent",
        )
        .unwrap();
        assert_eq!(
            d.draft.as_ref().unwrap().reward.as_ref().unwrap().amount,
            20.0
        );
        assert_eq!(counts(&conn, Some(g)).unwrap().drafts, 1);
        let v = reply_value(&d, "abc-1", &text, reward.as_ref());
        assert_eq!(v["reward"]["amount"], 50.0);
        assert_eq!(v["feedback"], "abc");
        record_reply(&conn, &d, "abc-1", &text, reward.as_ref(), "me").unwrap();
        let f = get(&conn, id).unwrap();
        assert_eq!(f.status, "replied");
        assert!(f.draft.is_none());
        assert!(f.delivered_at.is_none());

        // The game says it handed it over.
        ingest(
            &conn,
            g,
            "s",
            "fd",
            200.0,
            7,
            &json!(["fd", 200.0, 7, "abc-1"]),
        )
        .unwrap();
        assert_eq!(get(&conn, id).unwrap().delivered_at, Some(200.0));

        mark(&conn, all[0].id, "ignored", "me").unwrap();
        assert!(mark(&conn, all[0].id, "replied", "me").is_err());
        assert_eq!(counts(&conn, Some(g)).unwrap().open, 0);
    }
}

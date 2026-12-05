//! Journal of every action that touches games, Studio, locks and uploads.

use rusqlite::{Connection, params};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: i64,
    pub at: i64,
    pub actor: String,
    pub game_id: Option<i64>,
    pub action: String,
    pub detail: serde_json::Value,
}

/// `actor` is `user`, `system` or `agent:<id>`.
pub fn log(
    conn: &Connection,
    actor: &str,
    game_id: Option<i64>,
    action: &str,
    detail: &serde_json::Value,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO journal (at, actor, game_id, action, detail) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            crate::util::now(),
            actor,
            game_id,
            action,
            detail.to_string()
        ],
    )?;
    Ok(())
}

pub fn recent(
    conn: &Connection,
    game_id: Option<i64>,
    since: i64,
    limit: usize,
) -> anyhow::Result<Vec<Entry>> {
    let mut st = conn.prepare(
        "SELECT id, at, actor, game_id, action, detail FROM journal
         WHERE at >= ?1 AND (?2 IS NULL OR game_id = ?2) ORDER BY id DESC LIMIT ?3",
    )?;
    let rows = st.query_map(params![since, game_id, limit as i64], |r| {
        let detail: Option<String> = r.get(5)?;
        Ok(Entry {
            id: r.get(0)?,
            at: r.get(1)?,
            actor: r.get(2)?,
            game_id: r.get(3)?,
            action: r.get(4)?,
            detail: detail
                .and_then(|d| serde_json::from_str(&d).ok())
                .unwrap_or(serde_json::Value::Null),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

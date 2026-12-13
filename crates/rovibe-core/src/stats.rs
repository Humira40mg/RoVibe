//! Shared pieces of the stats: Roblox Open Cloud answers and errors (used by live stats, places,
//! account and cloud calls), UTC days, and annotations (publishes, updates, campaigns) drawn on the
//! live charts.
//!
//! RoVibe no longer reads Roblox's own analytics: the Creator Hub shows them, and the Stats page shows
//! the live numbers RoVibe computes from what the games record (live.rs, live_chart.rs).

use std::time::Duration;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::Config;
use crate::games::Game;

// -------------------------------------------------------------------------------------------------
// Days

/// Days since 1970-01-01 of a civil date (proleptic Gregorian).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// `YYYY-MM-DD` (UTC) of a unix time.
pub fn day_of(t: i64) -> String {
    let (y, m, d, _, _, _) = crate::util::civil(t);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Unix time of a day's midnight UTC.
pub fn parse_day(s: &str) -> anyhow::Result<i64> {
    let p: Vec<&str> = s.trim().split('-').collect();
    anyhow::ensure!(p.len() == 3, "« {s} » is not a YYYY-MM-DD date");
    let (y, m, d): (i64, i64, i64) = (p[0].parse()?, p[1].parse()?, p[2].parse()?);
    anyhow::ensure!(
        (1..=12).contains(&m) && (1..=31).contains(&d),
        "« {s} » is not a date"
    );
    Ok(days_from_civil(y, m, d) * 86400)
}

pub fn add_days(day: &str, n: i64) -> anyhow::Result<String> {
    Ok(day_of(parse_day(day)? + n * 86400))
}

// -------------------------------------------------------------------------------------------------
// Open Cloud client

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub code: Option<i64>,
    pub message: String,
    /// Seconds Roblox asks to wait before retrying (`retry-after`, else `x-ratelimit-reset`).
    pub retry_after: Option<f64>,
}

impl ApiError {
    /// Worth sending again after a wait: a rate limit, or Roblox busy.
    pub fn retryable(&self) -> bool {
        matches!(self.status, 429 | 500 | 502 | 503)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            401 | 403 => write!(
                f,
                "Roblox refused the key (HTTP {}){}: check its permissions for this experience on \
                 create.roblox.com › Open Cloud › API keys",
                self.status,
                if self.message.is_empty() {
                    String::new()
                } else {
                    format!(": {}", self.message)
                }
            ),
            429 => write!(
                f,
                "Roblox rate limit (HTTP 429), still refused after waiting a minute{}",
                if self.message.is_empty() {
                    String::new()
                } else {
                    format!(": {}", self.message)
                }
            ),
            _ => match self.code {
                Some(c) => write!(f, "HTTP {} (code {c}): {}", self.status, self.message),
                None => write!(f, "HTTP {}: {}", self.status, self.message),
            },
        }
    }
}

impl std::error::Error for ApiError {}

/// Status and JSON body of an Open Cloud answer, or the error Roblox gave.
pub(crate) fn answer(
    r: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<(u16, Value), ApiError> {
    let mut r = r.map_err(|e| ApiError {
        status: 0,
        code: None,
        message: format!("cannot reach Roblox: {e}"),
        retry_after: None,
    })?;
    let status = r.status().as_u16();
    let header = |name: &str| {
        r.headers()
            .get(name)
            .and_then(|h| h.to_str().ok())
            .map(str::to_string)
    };
    // `x-ratelimit-reset` may hold one value per window ("3, 47"): wait for the longest.
    let retry_after = header("retry-after")
        .and_then(|h| h.trim().parse::<f64>().ok())
        .or_else(|| {
            header("x-ratelimit-reset").and_then(|h| {
                h.split(',')
                    .filter_map(|x| x.trim().parse::<f64>().ok())
                    .reduce(f64::max)
            })
        })
        .filter(|s| s.is_finite() && *s >= 0.0);
    let text = r.body_mut().read_to_string().unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status >= 400 {
        // `{error: {code, message}}`, `{errors: [{code, message}]}` (403 "Scope not authorized.") or flat.
        let e = if v["error"].is_object() {
            &v["error"]
        } else if v["errors"][0].is_object() {
            &v["errors"][0]
        } else {
            &v
        };
        return Err(ApiError {
            status,
            code: e["code"].as_i64(),
            message: e["message"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| text.chars().take(200).collect()),
            retry_after,
        });
    }
    Ok((status, v))
}

/// Times a refused request is sent again: waits of 2, 4, 8, 16 and 32 s (or what Roblox asks), so a
/// per-minute limit has passed by the last one.
const RETRIES: u32 = 5;

/// [`answer`] for a request `call` sends, sent again while Roblox rate-limits it (429) or is busy
/// (500, 502, 503), waiting what Roblox asks (at most a minute) or an exponential backoff.
pub(crate) fn send(
    mut call: impl FnMut() -> Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<(u16, Value), ApiError> {
    // `ROVIBE_BACKOFF_MS`: the first wait (tests).
    let mut wait = std::env::var("ROVIBE_BACKOFF_MS")
        .ok()
        .and_then(|v| v.parse::<f64>().ok())
        .map(|ms| ms / 1000.0)
        .unwrap_or(2.0);
    let mut attempt = 0;
    loop {
        match answer(call()) {
            Err(e) if e.retryable() && attempt < RETRIES => {
                attempt += 1;
                let s = e.retry_after.unwrap_or(wait).clamp(0.0, 60.0);
                std::thread::sleep(Duration::from_secs_f64(s));
                wait = (wait * 2.0).min(60.0);
            }
            r => return r,
        }
    }
}

pub struct Client {
    base: String,
    key: String,
    agent: ureq::Agent,
}

/// `https://apis.roblox.com`, or `ROVIBE_ROBLOX_API` (tests).
pub fn api_base() -> String {
    std::env::var("ROVIBE_ROBLOX_API")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "https://apis.roblox.com".into())
        .trim_end_matches('/')
        .to_string()
}

impl Client {
    pub fn new(key: &str) -> Client {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Client {
            base: api_base(),
            key: key.to_string(),
            agent,
        }
    }

    /// What Roblox says about this key (`POST /api-keys/v1/introspect`): name, owner, scopes, enabled, expired.
    pub fn introspect(&self) -> Result<Value, ApiError> {
        let url = format!("{}/api-keys/v1/introspect", self.base);
        let (_, v) = answer(
            self.agent
                .post(&url)
                .header("Content-Type", "application/json")
                .send_json(json!({ "apiKey": self.key })),
        )?;
        Ok(v)
    }
}

// -------------------------------------------------------------------------------------------------
// Annotations

pub const ANNOTATION_KINDS: [&str; 5] = ["publish", "ad_campaign", "thumbnail", "update", "other"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Annotation {
    /// None for annotations read from the game memory.
    pub id: Option<i64>,
    pub day: String,
    pub kind: String,
    pub text: String,
    pub note: Option<String>,
    pub author: Option<String>,
}

pub fn annotate(
    conn: &Connection,
    game_id: i64,
    day: &str,
    kind: &str,
    text: &str,
    note: Option<&str>,
    author: &str,
) -> anyhow::Result<i64> {
    parse_day(day)?;
    anyhow::ensure!(
        ANNOTATION_KINDS.contains(&kind),
        "kind « {kind} » is not one of {}",
        ANNOTATION_KINDS.join(", ")
    );
    conn.execute(
        "INSERT INTO annotation (game_id, day, kind, text, note, author, created_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![game_id, day, kind, text, note, author, crate::util::now()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn remove_annotation(conn: &Connection, id: i64) -> anyhow::Result<bool> {
    Ok(conn.execute("DELETE FROM annotation WHERE id = ?1", [id])? > 0)
}

/// Annotations of a game since `from`: the ones added by hand or by agents, and the game's memory
/// notes of kind `update` (dated by their `updated` field).
pub fn annotations(
    conn: &Connection,
    cfg: &Config,
    game: &Game,
    from: &str,
) -> anyhow::Result<Vec<Annotation>> {
    let mut out = vec![];
    let mut st = conn.prepare(
        "SELECT id, day, kind, coalesce(text, ''), note, author FROM annotation \
         WHERE game_id = ?1 AND day >= ?2 ORDER BY day, id",
    )?;
    for r in st.query_map(params![game.id, from], |r| {
        Ok(Annotation {
            id: Some(r.get(0)?),
            day: r.get(1)?,
            kind: r.get(2)?,
            text: r.get(3)?,
            note: r.get(4)?,
            author: r.get(5)?,
        })
    })? {
        out.push(r?);
    }
    if let Some(env) = cfg.environment(&game.environment) {
        let _ = crate::memory::sync(conn, env);
        let mut st = conn.prepare(
            "SELECT path, title, updated, author FROM memory_note WHERE environment = ?1 AND game = ?2 \
             AND kind = 'update' AND updated >= ?3",
        )?;
        for r in st.query_map(params![env.name, game.slug, from], |r| {
            Ok(Annotation {
                id: None,
                day: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                kind: "update".into(),
                text: r.get(1)?,
                note: Some(r.get(0)?),
                author: r.get(3)?,
            })
        })? {
            let a = r?;
            if !out.iter().any(|b| b.note == a.note) {
                out.push(a);
            }
        }
    }
    out.sort_by(|a, b| a.day.cmp(&b.day));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_is_retried() {
        let e = |status, code: Option<i64>, message: &str| ApiError {
            status,
            code,
            message: message.into(),
            retry_after: None,
        };
        let limit = e(429, Some(0), "");
        assert!(limit.retryable());
        assert!(limit.to_string().contains("rate limit"), "{limit}");
        assert!(e(503, Some(2002), "").retryable());
        assert!(!e(400, Some(2001), "").retryable() && !e(403, None, "").retryable());
    }

    #[test]
    fn days() {
        assert_eq!(day_of(0), "1970-01-01");
        assert_eq!(parse_day("2026-12-05").unwrap(), 1_796_428_800);
        assert_eq!(day_of(parse_day("2024-02-29").unwrap()), "2024-02-29");
        assert_eq!(add_days("2026-03-01", -1).unwrap(), "2026-02-28");
        assert!(parse_day("05/12/2026").is_err());
    }
}

//! Live stats: each game's own numbers, computed by RoVibe from what the game records.
//!
//! The `Live` module of the Stats template (templates/stats/…/Live.luau) buffers, on every server,
//! session starts and ends, the number of players, and the `Stats` calls (events, funnels, economy,
//! progression). Every minute it appends its batches to the data store `RoVibeLive`, one entry per UTC
//! hour and shard (`h-2026120814-s3-p0`, one JSON batch per line): that record is always kept, so RoVibe
//! can stay closed all day and read the whole day when it opens. While RoVibe is open (it writes the
//! time of each read into the sorted map `RoVibeLive`, key `consumer`), servers also send each batch at
//! once to the MemoryStore queue `RoVibeLive`, so the numbers are seconds old.
//!
//! RoVibe has no public address, so the game cannot push to it: it reads, through Open Cloud. Batches
//! carry (server, sequence), so one read twice (queue and record, or a record hour read again) is
//! stored once. Finished hours are deleted from the data store once read.

use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::stats::{ApiError, api_base, send};

/// Queue, sorted map and data store name, as in the Live module.
pub const NAME: &str = "RoVibeLive";
/// How long the `consumer` mark lasts: the game stops sending after this long without RoVibe.
pub const CONSUMER_TTL_S: i64 = 14 * 24 * 3600;
/// A server whose last batch is older than this is gone (it sends every 10 s, or 60 s when empty).
/// Only meaningful while RoVibe is open: a closed day's record has no live servers by then.
pub const SERVER_FRESH_S: f64 = 75.0;
/// A player who joins a server of the game at most this long after leaving another one is still in
/// the same session: a teleport (lobby → match, match → lobby) or a quick rejoin. Their stays on each
/// server are one session, so a lobby left after 20 s for a match is not a bounce.
pub const CONTINUE_S: f64 = 60.0;
/// The same for a player the Live module saw arrive by teleport (Live 3 and later): a slow teleport
/// (long loading, a full server retried) still continues the session.
pub const CONTINUE_TELEPORT_S: f64 = 300.0;
/// Sessions further than this from the numbers' time span are not read to join stays into sessions.
const STITCH_MARGIN_S: f64 = 86400.0;
/// Most items one queue read may take: Roblox refuses a `count` above 100.
pub const READ_MAX: u32 = 100;
/// Scopes the `live` key (or the analytics key) needs.
pub const SCOPES: &str = "memory-store.queue:dequeue, memory-store.queue:discard, memory-store.sorted-map:write, \
     universe-datastores.objects:list, universe-datastores.objects:read, universe-datastores.objects:delete";

// -------------------------------------------------------------------------------------------------
// Open Cloud

/// The key for live stats: the `live` key, else the analytics key (with the live permissions added).
pub fn key(paths: &crate::Paths) -> anyhow::Result<Option<(String, &'static str)>> {
    if let Some((k, _)) = crate::secrets::get(paths, "live")? {
        return Ok(Some((k, "live")));
    }
    Ok(crate::secrets::get(paths, "analytics")?.map(|(k, _)| (k, "analytics")))
}

pub struct Client {
    base: String,
    key: String,
    agent: ureq::Agent,
}

/// One read of the queue: its id (for `discard`) and the batches it held.
pub struct Read {
    pub read_id: Option<String>,
    pub items: Vec<Value>,
}

/// A queue item or data store value is the JSON text the game encoded; take it either way.
fn decode(v: &Value) -> Value {
    match v {
        Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
        other => other.clone(),
    }
}

impl Client {
    pub fn new(key: &str) -> Client {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Client {
            base: api_base(),
            key: key.to_string(),
            agent,
        }
    }

    fn url(&self, universe: i64, rest: &str) -> String {
        format!(
            "{}/cloud/v2/universes/{universe}/{}",
            self.base,
            rest.trim_start_matches('/')
        )
    }

    /// Tells the game's servers that RoVibe is reading (they send to the queue while this is fresh).
    pub fn mark_consumer(&self, universe: i64, now: i64) -> Result<(), ApiError> {
        let url = self.url(
            universe,
            &format!("memory-store/sorted-maps/{NAME}/items/consumer?allowMissing=true"),
        );
        send(|| {
            self.agent
                .patch(&url)
                .header("x-api-key", &self.key)
                .header("Content-Type", "application/json")
                .send_json(json!({ "value": now, "ttl": format!("{CONSUMER_TTL_S}s") }))
        })?;
        Ok(())
    }

    /// Up to `count` items (1 to [`READ_MAX`]) from the front of the queue, hidden from other reads
    /// for a minute.
    pub fn read_queue(&self, universe: i64, count: u32) -> Result<Read, ApiError> {
        let count = count.clamp(1, READ_MAX);
        let url = self.url(
            universe,
            &format!(
                "memory-store/queues/{NAME}/items:read?count={count}&allOrNothing=false&invisibilityWindow=60s"
            ),
        );
        match send(|| self.agent.get(&url).header("x-api-key", &self.key).call()) {
            Ok((_, v)) => Ok(parse_read(&v)),
            // An empty queue (or one no server has written to yet) answers 404 "Queue items not found".
            Err(e) if e.status == 404 => Ok(Read {
                read_id: None,
                items: vec![],
            }),
            Err(e) => Err(e),
        }
    }

    /// Removes the items of a read for good.
    pub fn discard(&self, universe: i64, read_id: &str) -> Result<(), ApiError> {
        let url = self.url(
            universe,
            &format!("memory-store/queues/{NAME}/items:discard"),
        );
        send(|| {
            self.agent
                .post(&url)
                .header("x-api-key", &self.key)
                .header("Content-Type", "application/json")
                .send_json(json!({ "readId": read_id }))
        })?;
        Ok(())
    }

    /// Ids of the record's entries (`h-<UTC hour>-s<shard>-p<part>`), oldest hour first. Listed in the
    /// `global` scope (where `GetDataStore(name)` writes): listed without a scope, Roblox answers ids
    /// like `global/h-…`, which no entry URL takes.
    pub fn list_record(&self, universe: i64, max: usize) -> Result<Vec<String>, ApiError> {
        let mut ids = vec![];
        let mut token = String::new();
        loop {
            let mut url = self.url(
                universe,
                &format!("data-stores/{NAME}/scopes/global/entries?maxPageSize=256"),
            );
            // Tokens hold `+`, `/`, `#`, `=` (`2#global/h-…`): sent as is, Roblox reads another token.
            if !token.is_empty() {
                url.push_str("&pageToken=");
                url.push_str(&crate::cloud::urlencode(&token));
            }
            let v = match send(|| self.agent.get(&url).header("x-api-key", &self.key).call()) {
                Ok((_, v)) => v,
                // No server has written the record yet: the data store does not exist.
                Err(e) if e.status == 404 => break,
                // A later page refused: read what was listed (finished hours are deleted once read, so
                // the next rounds list fewer and reach the rest).
                Err(e) if !token.is_empty() && e.status == 400 && !ids.is_empty() => break,
                Err(e) => return Err(e),
            };
            for e in v["dataStoreEntries"].as_array().into_iter().flatten() {
                // The key alone, whatever scope prefix (`global/`) an answer puts before it.
                if let Some(id) = e["id"].as_str().and_then(|i| i.rsplit('/').next()) {
                    if record_hour(id).is_some() {
                        ids.push(id.to_string());
                    }
                }
            }
            token = v["nextPageToken"].as_str().unwrap_or_default().to_string();
            if token.is_empty() || ids.len() >= max {
                break;
            }
        }
        ids.sort_by_key(|id| (record_hour(id), id.clone()));
        Ok(ids)
    }

    /// The batches of one record entry (one JSON per line).
    pub fn get_record(&self, universe: i64, id: &str) -> Result<Vec<Value>, ApiError> {
        let url = self.url(universe, &format!("data-stores/{NAME}/entries/{id}"));
        match send(|| self.agent.get(&url).header("x-api-key", &self.key).call()) {
            Ok((_, v)) => Ok(parse_record(&v["value"])),
            // Deleted since it was listed.
            Err(e) if e.status == 404 => Ok(vec![]),
            Err(e) => Err(e),
        }
    }

    pub fn delete_record(&self, universe: i64, id: &str) -> Result<(), ApiError> {
        let url = self.url(universe, &format!("data-stores/{NAME}/entries/{id}"));
        match send(|| {
            self.agent
                .delete(&url)
                .header("x-api-key", &self.key)
                .call()
        }) {
            // Already gone: what was wanted.
            Err(e) if e.status == 404 => Ok(()),
            r => r.map(|_| ()),
        }
    }
}

impl Client {
    /// Adds a reply to a player's waiting replies (data store entry `fb-<userId>`, a JSON list the
    /// Feedback module empties when it hands them over). Read, appended, written back with the read's
    /// etag (retried when a server changed it meanwhile); created when there is none.
    pub fn push_reply(&self, universe: i64, user_id: i64, reply: &Value) -> Result<(), ApiError> {
        let id = format!("fb-{user_id}");
        let url = self.url(universe, &format!("data-stores/{NAME}/entries/{id}"));
        let mut attempt = 0;
        loop {
            let (mut list, etag) =
                match send(|| self.agent.get(&url).header("x-api-key", &self.key).call()) {
                    Ok((_, v)) => {
                        let list = match decode(&v["value"]) {
                            Value::Array(a) => a,
                            _ => vec![],
                        };
                        (list, v["etag"].as_str().map(str::to_string))
                    }
                    Err(e) if e.status == 404 => (vec![], None),
                    Err(e) => return Err(e),
                };
            // Sent twice (a retry after an answer that was lost): once is enough.
            if !list.iter().any(|r| r["id"] == reply["id"]) {
                list.push(reply.clone());
            }
            let mut body = json!({ "value": list });
            if let Some(etag) = &etag {
                body["etag"] = json!(etag);
            }
            let patch = format!("{url}?allowMissing=true");
            match send(|| {
                self.agent
                    .patch(&patch)
                    .header("x-api-key", &self.key)
                    .header("Content-Type", "application/json")
                    .send_json(&body)
            }) {
                Ok(_) => return Ok(()),
                // Changed by a server since it was read (etag): read it again.
                Err(e) if matches!(e.status, 409 | 412) && attempt < 4 => attempt += 1,
                Err(e) => return Err(e),
            }
        }
    }
}

/// What a refused reply means, in words.
pub fn explain_reply(e: &ApiError) -> String {
    match e.status {
        403 => format!(
            "the key cannot write replies ({}). On create.roblox.com › Open Cloud › API keys, add to the live \
             key, under « universe-datastores », Create entry and Update entry for the experience",
            e.message
        ),
        _ => explain(e),
    }
}

/// `h-2026120814-s3-p0` → unix time of that UTC hour.
pub fn record_hour(id: &str) -> Option<i64> {
    let h = id.strip_prefix("h-")?.split('-').next()?;
    if h.len() != 10 || !h.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let day = crate::stats::parse_day(&format!("{}-{}-{}", &h[0..4], &h[4..6], &h[6..8])).ok()?;
    let hour: i64 = h[8..10].parse().ok()?;
    (hour < 24).then_some(day + hour * 3600)
}

/// A record entry's value: batches, one JSON per line (or a JSON array of them).
pub fn parse_record(v: &Value) -> Vec<Value> {
    match v {
        Value::String(s) => s
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .flat_map(|x| match x {
                Value::Array(a) => a,
                other => vec![other],
            })
            .collect(),
        Value::Array(a) => a.iter().map(decode).collect(),
        Value::Object(_) => vec![v.clone()],
        _ => vec![],
    }
}

/// The live API answers `{queueItems, id}` where its schema says `{items, readId}`: take both.
pub fn parse_read(v: &Value) -> Read {
    let items = v["queueItems"]
        .as_array()
        .or_else(|| v["items"].as_array())
        .map(|a| a.iter().map(|i| decode(&i["data"])).collect())
        .unwrap_or_default();
    let read_id = v["readId"]
        .as_str()
        .or_else(|| v["id"].as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Read { read_id, items }
}

/// What a refused live read means, in words.
pub fn explain(e: &ApiError) -> String {
    match e.status {
        401 => format!(
            "Roblox refused the key ({}): it may be expired or disabled",
            e.message
        ),
        403 => format!(
            "the key lacks a permission for live stats ({}). On create.roblox.com › Open Cloud › API keys, add to the \
             key the experience under « memory-store » (queue dequeue and discard, sorted map write) and « \
             universe-datastores » (list, read and delete entries)",
            e.message
        ),
        _ => e.to_string(),
    }
}

// -------------------------------------------------------------------------------------------------
// Storing batches

fn f(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn s(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Null => None,
        other => Some(other.to_string()),
    }
}

/// Stores one batch. Returns the number of events stored, or `None` when the batch was already
/// stored (or is not a batch).
pub fn ingest(
    conn: &Connection,
    game_id: i64,
    b: &Value,
    source: &str,
    now: i64,
) -> anyhow::Result<Option<usize>> {
    let (Some(server), Some(seq), Some(t)) = (b["s"].as_str(), b["n"].as_i64(), f(&b["t"])) else {
        return Ok(None);
    };
    let empty = vec![];
    let events = b["e"].as_array().unwrap_or(&empty);
    let fresh = conn.execute(
        "INSERT OR IGNORE INTO live_batch (game_id, server, seq, t, received_at, source, events, dropped)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            game_id,
            server,
            seq,
            t,
            now,
            source,
            events.len() as i64,
            b["d"].as_i64().unwrap_or(0)
        ],
    )?;
    if fresh == 0 {
        return Ok(None);
    }
    let players = b["p"].as_i64().unwrap_or(0);
    conn.execute(
        "INSERT INTO live_server (game_id, server, place_id, place_version, first_t, last_t, players, module_version)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6, ?7)
         ON CONFLICT (game_id, server) DO UPDATE SET
           first_t = MIN(first_t, excluded.first_t),
           place_version = CASE WHEN excluded.last_t >= last_t THEN excluded.place_version ELSE place_version END,
           module_version = COALESCE(excluded.module_version, module_version),
           players = CASE WHEN excluded.last_t >= last_t THEN excluded.players ELSE players END,
           last_t = MAX(last_t, excluded.last_t)",
        params![
            game_id,
            server,
            b["pl"].as_i64(),
            b["pv"].as_i64(),
            t,
            players,
            b["v"].as_i64()
        ],
    )?;
    for place in b["u"].as_array().into_iter().flatten() {
        if let Some(id) = place[0].as_i64() {
            conn.execute(
                "INSERT INTO live_place (game_id, place_id, name, listed_t) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (game_id, place_id) DO UPDATE SET
                   name = CASE WHEN excluded.listed_t >= listed_t THEN excluded.name ELSE name END,
                   listed_t = MAX(listed_t, excluded.listed_t)",
                params![game_id, id, place[1].as_str(), t],
            )?;
        }
    }
    conn.execute(
        "INSERT INTO live_ccu (game_id, minute, server, players, t) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (game_id, minute, server) DO UPDATE SET
           players = CASE WHEN excluded.t >= t THEN excluded.players ELSE players END,
           t = MAX(t, excluded.t)",
        params![game_id, (t / 60.0).floor() as i64, server, players, t],
    )?;
    let mut stored = 0;
    for e in events {
        let (Some(kind), Some(et), Some(user)) = (e[0].as_str(), f(&e[1]), e[2].as_i64()) else {
            continue;
        };
        match kind {
            "s" => {
                session(conn, game_id, server, user, et, None, e[3].as_i64())?;
            }
            "e" => {
                let start = f(&e[3]).unwrap_or(et);
                session(conn, game_id, server, user, start, Some(et), None)?;
            }
            "c" => event(
                conn,
                game_id,
                et,
                user,
                "event",
                s(&e[3]),
                None,
                None,
                f(&e[4]),
                None,
            )?,
            "o" => event(
                conn,
                game_id,
                et,
                user,
                "onboarding",
                Some("Onboarding".into()),
                e[3].as_i64(),
                s(&e[4]),
                None,
                None,
            )?,
            "f" => event(
                conn,
                game_id,
                et,
                user,
                "funnel",
                s(&e[3]),
                e[4].as_i64(),
                s(&e[5]),
                None,
                s(&e[6]),
            )?,
            "$" => event(
                conn,
                game_id,
                et,
                user,
                "economy",
                s(&e[4]),
                None,
                s(&e[3]),
                f(&e[5]),
                s(&e[7]),
            )?,
            // A purchase: { "r", t, user, robux, "pass" | "product", id, name, purchase id }.
            "r" => {
                let purchase = s(&e[7]);
                // Receipts can be processed twice (Roblox retries them): one row per purchase.
                if let Some(pid) = &purchase {
                    let seen: bool = conn.query_row(
                        "SELECT EXISTS (SELECT 1 FROM live_event WHERE game_id = ?1 AND kind = 'robux' AND extra = ?2)",
                        params![game_id, pid],
                        |r| r.get(0),
                    )?;
                    if seen {
                        continue;
                    }
                }
                event(
                    conn,
                    game_id,
                    et,
                    user,
                    "robux",
                    s(&e[6]),
                    e[5].as_i64(),
                    s(&e[4]),
                    f(&e[3]),
                    purchase,
                )?
            }
            "p" => event(
                conn,
                game_id,
                et,
                user,
                "progress",
                s(&e[3]),
                e[4].as_i64(),
                s(&e[5]),
                None,
                None,
            )?,
            // A script error: { "x", t, 0, message, script, first trace line, count }.
            "x" => {
                let (Some(msg), Some(script)) = (s(&e[3]), s(&e[4])) else {
                    continue;
                };
                conn.execute(
                    "INSERT INTO live_error (game_id, day, message, script, trace, count, first_t, last_t)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)
                     ON CONFLICT (game_id, day, script, message) DO UPDATE SET
                       count = count + excluded.count, servers = servers + 1,
                       trace = COALESCE(excluded.trace, trace),
                       first_t = MIN(first_t, excluded.first_t), last_t = MAX(last_t, excluded.last_t)",
                    params![
                        game_id,
                        (et / 86400.0).floor() as i64,
                        msg,
                        script,
                        s(&e[5]).filter(|t| !t.is_empty()),
                        e[6].as_i64().unwrap_or(1).max(1),
                        et
                    ],
                )?;
            }
            "fb" | "fr" | "fd" => {
                if !crate::feedback::ingest(conn, game_id, server, kind, et, user, e)? {
                    continue;
                }
            }
            _ => continue,
        }
        stored += 1;
    }
    Ok(Some(stored))
}

/// A script error seen on the game's servers.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LiveError {
    pub message: String,
    pub script: String,
    pub trace: Option<String>,
    pub count: i64,
    pub batches: i64,
    pub first_t: f64,
    pub last_t: f64,
}

/// The game's script errors since `since` (unix time), most frequent first.
pub fn errors(
    conn: &Connection,
    game_id: i64,
    since: f64,
    limit: usize,
) -> anyhow::Result<Vec<LiveError>> {
    let mut st = conn.prepare(
        "SELECT message, script, MAX(trace), SUM(count), SUM(servers), MIN(first_t), MAX(last_t)
         FROM live_error WHERE game_id = ?1 AND last_t >= ?2
         GROUP BY script, message ORDER BY SUM(count) DESC, MAX(last_t) DESC LIMIT ?3",
    )?;
    let rows = st.query_map(params![game_id, since, limit as i64], |r| {
        Ok(LiveError {
            message: r.get(0)?,
            script: r.get(1)?,
            trace: r.get(2)?,
            count: r.get(3)?,
            batches: r.get(4)?,
            first_t: r.get(5)?,
            last_t: r.get(6)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn session(
    conn: &Connection,
    game_id: i64,
    server: &str,
    user: i64,
    start: f64,
    end: Option<f64>,
    came_from: Option<i64>,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO live_session (game_id, server, user_id, start, end, came_from) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (game_id, server, user_id, start) DO UPDATE SET
           end = COALESCE(excluded.end, end), came_from = COALESCE(excluded.came_from, came_from)",
        params![game_id, server, user, start, end, came_from],
    )?;
    let last = end.unwrap_or(start);
    conn.execute(
        "INSERT INTO live_player (game_id, user_id, first_seen, last_seen) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (game_id, user_id) DO UPDATE SET
           first_seen = MIN(first_seen, excluded.first_seen), last_seen = MAX(last_seen, excluded.last_seen)",
        params![game_id, user, start, last],
    )?;
    Ok(())
}

#[allow(clippy::too_many_arguments)] // one column each
fn event(
    conn: &Connection,
    game_id: i64,
    t: f64,
    user: i64,
    kind: &str,
    name: Option<String>,
    step: Option<i64>,
    label: Option<String>,
    value: Option<f64>,
    extra: Option<String>,
) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO live_event (game_id, t, user_id, kind, name, step, label, value, extra)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![game_id, t, user, kind, name, step, label, value, extra],
    )?;
    Ok(())
}

// -------------------------------------------------------------------------------------------------
// Polling

#[derive(Debug, Clone, Default, Serialize)]
pub struct PollReport {
    pub game: String,
    /// New batches stored (queue and record).
    pub batches: usize,
    pub events: usize,
    /// Record entries read (finished hours are deleted once read).
    pub record: usize,
    /// Record entries left for the next round.
    pub record_left: usize,
    pub error: Option<String>,
}

/// One round for one game: marks RoVibe as open, empties the queue and, with `record`, reads the data
/// store record the servers keep (all of it after a day closed), deleting its finished hours.
pub fn poll(
    conn: &Connection,
    client: &Client,
    game_id: i64,
    slug: &str,
    universe: i64,
    record: bool,
) -> PollReport {
    let mut r = PollReport {
        game: slug.to_string(),
        ..Default::default()
    };
    let now = crate::util::now();
    if let Err(e) = poll_inner(conn, client, game_id, universe, record, now, &mut r) {
        r.error = Some(e);
    }
    let _ = conn.execute(
        "INSERT INTO live_poll (game_id, polled_at, ok_at, error) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (game_id) DO UPDATE SET polled_at = excluded.polled_at,
           ok_at = COALESCE(excluded.ok_at, ok_at), error = excluded.error",
        params![
            game_id,
            now,
            r.error.is_none().then_some(now),
            r.error.as_deref()
        ],
    );
    r
}

fn store_all(
    conn: &Connection,
    game_id: i64,
    items: &[Value],
    source: &str,
    now: i64,
    r: &mut PollReport,
) -> Result<(), String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    for b in items {
        if let Some(n) = ingest(&tx, game_id, b, source, now).map_err(|e| e.to_string())? {
            r.batches += 1;
            r.events += n;
        }
    }
    tx.commit().map_err(|e| e.to_string())
}

fn poll_inner(
    conn: &Connection,
    client: &Client,
    game_id: i64,
    universe: i64,
    record: bool,
    now: i64,
    r: &mut PollReport,
) -> Result<(), String> {
    client
        .mark_consumer(universe, now)
        .map_err(|e| explain(&e))?;
    // A busy game can have many batches waiting: up to 40 reads of 100 per round.
    for _ in 0..40 {
        let read = client
            .read_queue(universe, READ_MAX)
            .map_err(|e| explain(&e))?;
        let n = read.items.len();
        store_all(conn, game_id, &read.items, "queue", now, r)?;
        if let Some(id) = &read.read_id {
            if n > 0 {
                client.discard(universe, id).map_err(|e| explain(&e))?;
            }
        }
        if n < READ_MAX as usize {
            break;
        }
    }
    if record {
        let ids = client
            .list_record(universe, 5000)
            .map_err(|e| explain(&e))?;
        // At most 200 entries a round: Open Cloud allows 300 data store reads a minute per experience.
        // A finished hour (ended 10 min ago: no server writes to it any more) is deleted once read;
        // the current hours are read again next round (their batches are stored once).
        for id in ids.iter().take(200) {
            let items = client.get_record(universe, id).map_err(|e| explain(&e))?;
            store_all(conn, game_id, &items, "record", now, r)?;
            r.record += 1;
            if record_hour(id).is_some_and(|h| now >= h + 3600 + 600) {
                client
                    .delete_record(universe, id)
                    .map_err(|e| explain(&e))?;
            }
        }
        r.record_left = ids.len().saturating_sub(200);
    }
    Ok(())
}

/// One round for the given games (every game with a universe id when empty). Errors only when no
/// key is configured; each game's own failure is in its report.
pub fn poll_games(
    conn: &Connection,
    paths: &crate::Paths,
    games: &[crate::games::Game],
    record: bool,
) -> anyhow::Result<Vec<PollReport>> {
    let Some((key, _)) = key(paths)? else {
        anyhow::bail!(
            "no key for live stats: add the live permissions to your analytics key, or set a live key \
             (rovibe stats key set live). Needed: {SCOPES}"
        );
    };
    let client = Client::new(&key);
    let all;
    let list = if games.is_empty() {
        all = crate::games::list_active(conn, None)?;
        &all
    } else {
        games
    };
    Ok(list
        .iter()
        .filter_map(|g| {
            g.universe_id
                .map(|u| poll(conn, &client, g.id, &g.slug, u, record))
        })
        .collect())
}

#[derive(Debug, Clone, Serialize)]
pub struct PollState {
    pub polled_at: i64,
    pub ok_at: Option<i64>,
    pub error: Option<String>,
}

/// The Live module version the game's newest server runs (`None` before any batch that says).
pub fn running_module_version(conn: &Connection, game_id: i64) -> anyhow::Result<Option<i64>> {
    Ok(conn
        .query_row(
            "SELECT module_version FROM live_server WHERE game_id = ?1 AND module_version IS NOT NULL
             ORDER BY last_t DESC LIMIT 1",
            [game_id],
            |r| r.get(0),
        )
        .optional()?)
}

/// A place of the game that sends no live data.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SilentPlace {
    pub place_id: i64,
    pub name: Option<String>,
}

/// The places of the game (as its servers listed them in the last 30 days) whose servers never sent a
/// batch: they do not run the Live module. A player the game sends there looks like they quit, so
/// their session is cut short there (a lobby stay before such a place can count as a bounce).
/// Empty until a server running Live 3 or later has listed the places.
pub fn silent_places(
    conn: &Connection,
    game_id: i64,
    now: i64,
) -> anyhow::Result<Vec<SilentPlace>> {
    let mut q = conn.prepare(
        "SELECT place_id, name FROM live_place p WHERE game_id = ?1 AND listed_t >= ?2
           AND NOT EXISTS (SELECT 1 FROM live_server v WHERE v.game_id = p.game_id AND v.place_id = p.place_id)
         ORDER BY place_id",
    )?;
    let rows = q.query_map(params![game_id, now - 30 * 86400], |r| {
        Ok(SilentPlace {
            place_id: r.get(0)?,
            name: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The places named for a message: `Lobby (123), 456`.
pub fn place_names(places: &[SilentPlace]) -> String {
    places
        .iter()
        .map(|p| match &p.name {
            Some(n) if !n.is_empty() => format!("{n} ({})", p.place_id),
            _ => p.place_id.to_string(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn poll_state(conn: &Connection, game_id: i64) -> anyhow::Result<Option<PollState>> {
    Ok(conn
        .query_row(
            "SELECT polled_at, ok_at, error FROM live_poll WHERE game_id = ?1",
            [game_id],
            |r| {
                Ok(PollState {
                    polled_at: r.get(0)?,
                    ok_at: r.get(1)?,
                    error: r.get(2)?,
                })
            },
        )
        .optional()?)
}

// -------------------------------------------------------------------------------------------------
// Numbers

/// Seconds east of UTC on this computer at `t` (days are local days).
pub fn local_offset(t: i64) -> i64 {
    if let Ok(v) = std::env::var("ROVIBE_TZ_OFFSET") {
        if let Ok(n) = v.trim().parse() {
            return n;
        }
    }
    // SAFETY: localtime_r only writes into the tm we give it.
    unsafe {
        let tt: libc::time_t = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&tt, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff
    }
}

/// Unix time of the local midnight that starts the day of `t`.
pub fn day_start(t: i64) -> i64 {
    let off = local_offset(t);
    (t + off).div_euclid(86400) * 86400 - off
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Retention {
    /// Players whose first session was on the cohort day.
    pub cohort: i64,
    /// Of them, those who played on the day it is about.
    pub returned: i64,
    /// `returned / cohort`, when the cohort is not empty.
    pub rate: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Step {
    pub step: i64,
    pub label: String,
    /// Players (onboarding) or attempts (other funnels) that reached the step today.
    pub count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Funnel {
    pub name: String,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Named {
    pub name: String,
    pub count: i64,
    pub sum: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Currency {
    pub currency: String,
    pub earned: f64,
    pub spent: f64,
}

/// The live numbers of a game, for today (local day) so far.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Snapshot {
    pub now: i64,
    pub day_start: i64,
    /// First batch ever stored: numbers before it do not exist, and players who played before it
    /// count as new on their first session after it.
    pub since: Option<f64>,
    /// Time of the newest batch.
    pub last_batch: Option<f64>,
    /// Players online now, and on how many servers.
    pub online: i64,
    pub servers: i64,
    pub peak_today: i64,
    pub players_today: i64,
    pub new_today: i64,
    pub sessions_today: i64,
    /// Average length of the sessions that started today and ended (seconds).
    pub avg_session_s: Option<f64>,
    /// Time played today per player (seconds).
    pub playtime_per_player_s: Option<f64>,
    /// New players today whose first session is over, and how many of them left within 60 s.
    pub bounce_base: i64,
    pub bounced: i64,
    pub bounce: Option<f64>,
    /// Yesterday's new players who came back today (so far), and the last full day.
    pub d1_today: Retention,
    pub d1: Retention,
    /// New players of 7 days ago who came back today (so far), and the last full day.
    pub d7_today: Retention,
    pub d7: Retention,
    /// New players of 30 days ago who came back today (so far), and the last full day.
    pub d30_today: Retention,
    pub d30: Retention,
    pub funnels: Vec<Funnel>,
    pub events: Vec<Named>,
    pub economy: Vec<Currency>,
    /// Batches the game could not send (buffer full), today.
    pub dropped_today: i64,
}

/// SQL for each stay's end: its own, else now when its server is still sending, else the
/// server's last batch (a server that stopped without a goodbye).
const SESSION_END: &str =
    "COALESCE(s.end, CASE WHEN v.last_t >= ?2 - ?3 THEN ?2 ELSE MAX(v.last_t, s.start) END)";

/// SQL defining `ss`, the game's sessions: one row per player's session, with `user_id`, `start`,
/// `fin` (its end, see [`SESSION_END`]), `end` (NULL while one of its stays is open) and `over`.
///
/// `live_session` holds a player's stays on each server. A game that sends players to other servers
/// (lobby → match) makes several stays of one session: a stay that starts before the previous ones
/// ended, or at most [`CONTINUE_S`] after ([`CONTINUE_TELEPORT_S`] when the module saw a teleport),
/// continues them. A session is `over` once it ended that long ago, as no stay can continue it anymore.
///
/// Parameters: ?1 game, ?2 now, ?3 [`SERVER_FRESH_S`], ?4 and ?5 the time span the query looks at
/// (only stays within [`STITCH_MARGIN_S`] of it are read).
pub(crate) fn sessions_cte() -> String {
    format!(
        "WITH stay AS (SELECT s.user_id, s.start, s.end, s.came_from, {SESSION_END} AS fin
                       FROM live_session s LEFT JOIN live_server v ON v.game_id = s.game_id AND v.server = s.server
                       WHERE s.game_id = ?1 AND s.start >= ?4 - {STITCH_MARGIN_S} AND s.start < ?5 + {STITCH_MARGIN_S}),
              chained AS (SELECT *, MAX(fin) OVER (PARTITION BY user_id ORDER BY start, fin
                                                   ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING) AS before
                          FROM stay),
              numbered AS (SELECT *, SUM(before IS NULL OR start > before + CASE WHEN came_from IS NULL
                                         THEN {CONTINUE_S} ELSE {CONTINUE_TELEPORT_S} END)
                                       OVER (PARTITION BY user_id ORDER BY start, fin ROWS UNBOUNDED PRECEDING) AS visit
                           FROM chained),
              ss AS (SELECT user_id, MIN(start) AS start, MAX(fin) AS fin, COUNT(*) AS stays,
                            CASE WHEN COUNT(end) = COUNT(*) THEN MAX(end) END AS end,
                            (COUNT(end) = COUNT(*) OR MAX(fin) < ?2) AND MAX(fin) <= ?2 - {CONTINUE_S} AS over
                     FROM numbered GROUP BY user_id, visit)"
    )
}

fn retention(
    conn: &Connection,
    game_id: i64,
    cohort_day: i64,
    on_day: i64,
    until: i64,
) -> anyhow::Result<Retention> {
    let (cohort, returned): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(EXISTS (SELECT 1 FROM live_session s WHERE s.game_id = p.game_id
              AND s.user_id = p.user_id AND s.start >= ?3 AND s.start < ?4)), 0)
         FROM live_player p WHERE p.game_id = ?1 AND p.first_seen >= ?2 AND p.first_seen < ?2 + 86400",
        params![game_id, cohort_day, on_day, until],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(Retention {
        cohort,
        returned,
        rate: (cohort > 0).then_some(returned as f64 / cohort as f64),
    })
}

/// The per-player numbers of a stretch of time (a day, or several).
#[derive(Debug, Clone, Default, Serialize)]
pub struct Window {
    /// Different players who played between its start and its end.
    pub players: i64,
    /// Seconds played in it, every player together.
    pub playtime_s: f64,
    /// Sessions that started in it, and the average length of those that are over.
    pub sessions: i64,
    pub avg_session_s: Option<f64>,
    /// Players whose first session (that RoVibe knows of) started in it.
    pub new_players: i64,
    /// New players whose first session is over, and how many of them left within 60 s.
    pub bounce_base: i64,
    pub bounced: i64,
}

impl Window {
    pub fn playtime_per_player_s(&self) -> Option<f64> {
        (self.players > 0).then_some(self.playtime_s / self.players as f64)
    }

    pub fn bounce(&self) -> Option<f64> {
        (self.bounce_base > 0).then_some(self.bounced as f64 / self.bounce_base as f64)
    }
}

/// Numbers of the sessions between `from` and `to` (both clipped to `now`).
pub fn window(
    conn: &Connection,
    game_id: i64,
    from: i64,
    to: i64,
    now: i64,
) -> anyhow::Result<Window> {
    let cte = sessions_cte();
    let to = to.min(now);
    let p = params![game_id, now, SERVER_FRESH_S, from, to];
    let (players, playtime_s): (i64, f64) = conn.query_row(
        &format!(
            "{cte} SELECT COUNT(DISTINCT user_id), COALESCE(SUM(MIN(fin, ?5) - MAX(start, ?4)), 0)
             FROM ss WHERE start < ?5 AND fin > ?4"
        ),
        p,
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (sessions, avg_session_s): (i64, Option<f64>) = conn.query_row(
        &format!(
            "{cte} SELECT COUNT(*), AVG(CASE WHEN over THEN fin - start END)
             FROM ss WHERE start >= ?4 AND start < ?5"
        ),
        p,
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let new_players: i64 = conn.query_row(
        "SELECT COUNT(*) FROM live_player WHERE game_id = ?1 AND first_seen >= ?2 AND first_seen < ?3",
        params![game_id, from, to],
        |r| r.get(0),
    )?;
    // Bounce: a new player's first session, over, shorter than a minute. A session goes on across the
    // game's servers (sessions_cte): a lobby left for a match is not a bounce.
    let (bounce_base, bounced): (i64, i64) = conn.query_row(
        &format!(
            "{cte} SELECT COUNT(*), COALESCE(SUM(ss.fin - ss.start < 60), 0)
             FROM live_player p JOIN ss ON ss.user_id = p.user_id AND ss.start = p.first_seen
             WHERE p.game_id = ?1 AND p.first_seen >= ?4 AND p.first_seen < ?5 AND ss.over"
        ),
        p,
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    Ok(Window {
        players,
        playtime_s,
        sessions,
        avg_session_s,
        new_players,
        bounce_base,
        bounced,
    })
}

/// Funnels, events and currencies between `from` and `to`.
fn activity(
    conn: &Connection,
    game_id: i64,
    from: i64,
    to: i64,
) -> anyhow::Result<(Vec<Funnel>, Vec<Named>, Vec<Currency>)> {
    // Funnels: onboarding counts players, the others count attempts (their session ids).
    let mut funnels: Vec<Funnel> = vec![];
    let mut q = conn.prepare(
        "SELECT kind, name, step, MAX(label),
                CASE WHEN kind = 'onboarding' THEN COUNT(DISTINCT user_id)
                     ELSE COUNT(DISTINCT COALESCE(extra, user_id)) END
         FROM live_event WHERE game_id = ?1 AND kind IN ('onboarding', 'funnel') AND t >= ?2 AND t < ?3
         GROUP BY kind, name, step ORDER BY kind DESC, name, step",
    )?;
    let rows = q.query_map(params![game_id, from, to], |r| {
        Ok((
            r.get::<_, Option<String>>(1)?.unwrap_or_default(),
            r.get::<_, Option<i64>>(2)?.unwrap_or(0),
            r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            r.get::<_, i64>(4)?,
        ))
    })?;
    for row in rows {
        let (name, step, label, count) = row?;
        match funnels.last_mut() {
            Some(f) if f.name == name => f.steps.push(Step { step, label, count }),
            _ => funnels.push(Funnel {
                name,
                steps: vec![Step { step, label, count }],
            }),
        }
    }
    let mut q = conn.prepare(
        "SELECT name, COUNT(*), COALESCE(SUM(value), 0) FROM live_event
         WHERE game_id = ?1 AND kind = 'event' AND t >= ?2 AND t < ?3 GROUP BY name ORDER BY COUNT(*) DESC LIMIT 25",
    )?;
    let events = q
        .query_map(params![game_id, from, to], |r| {
            Ok(Named {
                name: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                count: r.get(1)?,
                sum: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let mut q = conn.prepare(
        "SELECT name, COALESCE(SUM(CASE WHEN label = '+' THEN value END), 0),
                COALESCE(SUM(CASE WHEN label = '-' THEN value END), 0)
         FROM live_event WHERE game_id = ?1 AND kind = 'economy' AND t >= ?2 AND t < ?3 GROUP BY name ORDER BY name",
    )?;
    let economy = q
        .query_map(params![game_id, from, to], |r| {
            Ok(Currency {
                currency: r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                earned: r.get(1)?,
                spent: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok((funnels, events, economy))
}

/// One day of a [`Period`].
#[derive(Debug, Clone, Serialize)]
pub struct DayNumbers {
    /// Local midnight.
    pub day_start: i64,
    #[serde(flatten)]
    pub numbers: Window,
    pub peak_online: i64,
    /// This day's new players who came back the next day (still counting for yesterday's).
    pub d1: Retention,
}

/// The live numbers of the last days (today included), for the Live section's « 7 days » and for
/// agents analysing the game.
#[derive(Debug, Clone, Serialize)]
pub struct Period {
    pub now: i64,
    pub days: u32,
    /// Midnight of its first day.
    pub from: i64,
    /// First batch ever stored: before it, nothing was recorded.
    pub since: Option<f64>,
    /// The whole period: players are counted once; playtime per player is per player and day.
    pub total: Window,
    /// Sum over the days of each day's players (one player on two days counts twice).
    pub player_days: i64,
    pub peak_online: i64,
    /// New players of the days before the last full one, back the next day (each day's cohort).
    pub d1: Retention,
    /// New players of 8 to 14 days ago (`days` ago and more), back 7 days later.
    pub d7: Retention,
    /// New players of 31 to `days` + 30 days ago, back 30 days later.
    pub d30: Retention,
    pub per_day: Vec<DayNumbers>,
    pub funnels: Vec<Funnel>,
    pub events: Vec<Named>,
    pub economy: Vec<Currency>,
    pub dropped: i64,
}

impl Period {
    /// Time played per player and day (Roblox's « playtime per user »).
    pub fn playtime_per_player_day_s(&self) -> Option<f64> {
        (self.player_days > 0).then_some(self.total.playtime_s / self.player_days as f64)
    }

    /// The period as a [`Snapshot`] of its per-player numbers, for [`grades`].
    pub fn as_snapshot(&self) -> Snapshot {
        Snapshot {
            now: self.now,
            day_start: self.from,
            since: self.since,
            players_today: self.player_days,
            new_today: self.total.new_players,
            sessions_today: self.total.sessions,
            avg_session_s: self.total.avg_session_s,
            playtime_per_player_s: self.playtime_per_player_day_s(),
            bounce_base: self.total.bounce_base,
            bounced: self.total.bounced,
            bounce: self.total.bounce(),
            d1: self.d1.clone(),
            d7: self.d7.clone(),
            d30: self.d30.clone(),
            ..Default::default()
        }
    }
}

fn add(a: &Retention, b: &Retention) -> Retention {
    let (cohort, returned) = (a.cohort + b.cohort, a.returned + b.returned);
    Retention {
        cohort,
        returned,
        rate: (cohort > 0).then_some(returned as f64 / cohort as f64),
    }
}

/// The last `days` local days, today included.
pub fn period(conn: &Connection, game_id: i64, now: i64, days: u32) -> anyhow::Result<Period> {
    let days = days.clamp(1, 90);
    let today = day_start(now);
    // Midnight `n` days before today (days can be 23 or 25 hours long).
    let day = |n: i64| day_start(today - n * 86400 + 43200);
    let from = day(days as i64 - 1);
    let since: Option<f64> = conn.query_row(
        "SELECT MIN(t) FROM live_batch WHERE game_id = ?1",
        [game_id],
        |r| r.get(0),
    )?;
    let mut per_day = vec![];
    let mut player_days = 0;
    for n in (0..days as i64).rev() {
        let (start, end) = (day(n), if n == 0 { now } else { day(n - 1) });
        let numbers = window(conn, game_id, start, end, now)?;
        player_days += numbers.players;
        let peak_online = online_series(conn, game_id, start, end, 86400 * 2)?
            .iter()
            .map(|p| p.1)
            .max()
            .unwrap_or(0);
        let next_end = if n <= 1 { now } else { day(n - 2) };
        let d1 = if n == 0 {
            Retention::default()
        } else {
            retention(conn, game_id, start, end, next_end)?
        };
        per_day.push(DayNumbers {
            day_start: start,
            numbers,
            peak_online,
            d1,
        });
    }
    // Retention over full days only: cohorts whose next day (or 7th day) is over and in the period.
    let mut d1 = Retention::default();
    let mut d7 = Retention::default();
    let mut d30 = Retention::default();
    for n in 1..=days as i64 {
        let back = day(n);
        let back_end = day(n - 1);
        d1 = add(&d1, &retention(conn, game_id, day(n + 1), back, back_end)?);
        d7 = add(&d7, &retention(conn, game_id, day(n + 7), back, back_end)?);
        d30 = add(
            &d30,
            &retention(conn, game_id, day(n + 30), back, back_end)?,
        );
    }
    let (funnels, events, economy) = activity(conn, game_id, from, now + 1)?;
    let dropped: i64 = conn.query_row(
        "SELECT COALESCE(SUM(dropped), 0) FROM live_batch WHERE game_id = ?1 AND t >= ?2",
        params![game_id, from],
        |r| r.get(0),
    )?;
    Ok(Period {
        now,
        days,
        from,
        since,
        total: window(conn, game_id, from, now, now)?,
        player_days,
        peak_online: per_day.iter().map(|d| d.peak_online).max().unwrap_or(0),
        d1,
        d7,
        d30,
        per_day,
        funnels,
        events,
        economy,
        dropped,
    })
}

/// Players online at each `step`-second bucket between `from` and `to`: the highest count of the
/// bucket's minutes, each minute the sum of every server's latest count.
pub fn online_series(
    conn: &Connection,
    game_id: i64,
    from: i64,
    to: i64,
    step: i64,
) -> anyhow::Result<Vec<(i64, i64)>> {
    let step = step.max(60);
    let mut q = conn.prepare(
        "SELECT (minute * 60 / ?4) * ?4 AS b, MAX(n) FROM
           (SELECT minute, SUM(players) AS n FROM live_ccu WHERE game_id = ?1 AND minute >= ?2 / 60 AND minute < ?3 / 60
            GROUP BY minute)
         GROUP BY b ORDER BY b",
    )?;
    let rows = q
        .query_map(params![game_id, from, to, step], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?
        .collect::<Result<Vec<(i64, i64)>, _>>()?;
    Ok(rows)
}

pub fn snapshot(conn: &Connection, game_id: i64, now: i64) -> anyhow::Result<Snapshot> {
    let today = day_start(now);
    let yesterday = day_start(today - 43200);
    let day = |n: i64| day_start(today - n * 86400 + 43200);
    let fresh = SERVER_FRESH_S;
    let (since, last_batch): (Option<f64>, Option<f64>) = conn.query_row(
        "SELECT MIN(t), MAX(t) FROM live_batch WHERE game_id = ?1",
        [game_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let (online, servers): (i64, i64) = conn.query_row(
        "SELECT COALESCE(SUM(players), 0), COUNT(*) FROM live_server WHERE game_id = ?1 AND last_t >= ?2 - ?3",
        params![game_id, now, fresh],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let peak_today = online_series(conn, game_id, today, now + 60, 86400 * 2)?
        .iter()
        .map(|p| p.1)
        .max()
        .unwrap_or(0)
        .max(online);
    let w = window(conn, game_id, today, now, now)?;
    let d1_today = retention(conn, game_id, yesterday, today, now)?;
    let d1 = retention(conn, game_id, day(2), yesterday, today)?;
    let d7_today = retention(conn, game_id, day(7), today, now)?;
    let d7 = retention(conn, game_id, day(8), yesterday, today)?;
    let d30_today = retention(conn, game_id, day(30), today, now)?;
    let d30 = retention(conn, game_id, day(31), yesterday, today)?;

    let (funnels, events, economy) = activity(conn, game_id, today, now + 1)?;
    let dropped_today: i64 = conn.query_row(
        "SELECT COALESCE(SUM(dropped), 0) FROM live_batch WHERE game_id = ?1 AND t >= ?2",
        params![game_id, today],
        |r| r.get(0),
    )?;
    Ok(Snapshot {
        now,
        day_start: today,
        since,
        last_batch,
        online,
        servers,
        peak_today,
        players_today: w.players,
        new_today: w.new_players,
        sessions_today: w.sessions,
        avg_session_s: w.avg_session_s,
        playtime_per_player_s: w.playtime_per_player_s(),
        bounce_base: w.bounce_base,
        bounced: w.bounced,
        bounce: w.bounce(),
        d1_today,
        d1,
        d7_today,
        d7,
        d30_today,
        d30,
        funnels,
        events,
        economy,
        dropped_today,
    })
}

/// Roblox's share for the creator on game passes and developer products sold in the game.
pub const CREATOR_SHARE: f64 = 0.7;

/// Robux players spent in the game (game passes, developer products), as the Live module saw them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Robux {
    /// Since the start of the day.
    pub today: i64,
    pub last_24h: i64,
    pub last_7d: i64,
    pub purchases_today: i64,
    /// Different players who bought something today.
    pub buyers_today: i64,
    /// Players today (to read buyers as a share).
    pub players_today: i64,
    /// What sold over the last 7 days, most Robux first.
    pub items: Vec<RobuxItem>,
    /// First purchase RoVibe ever saw (none: the game reports no purchase yet).
    pub since: Option<f64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RobuxItem {
    pub name: String,
    /// `pass` or `product`.
    pub kind: String,
    pub purchases: i64,
    pub robux: i64,
}

impl Robux {
    /// About what the creator gets of `robux` spent ([`CREATOR_SHARE`]).
    pub fn earned(robux: i64) -> i64 {
        (robux as f64 * CREATOR_SHARE).floor() as i64
    }
}

/// The Robux line of the agents' summaries (none while the game reports no purchase).
fn robux_line(conn: &Connection, game_id: i64, now: i64, out: &mut String) -> anyhow::Result<()> {
    let r = robux(conn, game_id, now, day_start(now))?;
    if r.since.is_none() {
        return Ok(());
    }
    let items: Vec<String> = r
        .items
        .iter()
        .map(|i| format!("{} ({}) x{} = {}", i.name, i.kind, i.purchases, i.robux))
        .collect();
    out.push_str(&format!(
        "- Robux spent: {} today ({} purchases, {} buyers), {} last 24 h, {} last 7 days (creator gets ~70 %). \
         Best sellers over 7 days: {}\n",
        r.today,
        r.purchases_today,
        r.buyers_today,
        r.last_24h,
        r.last_7d,
        if items.is_empty() { "none".into() } else { items.join(", ") }
    ));
    Ok(())
}

/// The Robux numbers at `now`, the day starting at `day_start`.
pub fn robux(conn: &Connection, game_id: i64, now: i64, day_start: i64) -> anyhow::Result<Robux> {
    let sum = |from: f64| -> anyhow::Result<(i64, i64, i64)> {
        Ok(conn.query_row(
            "SELECT COALESCE(SUM(value), 0), COUNT(*), COUNT(DISTINCT user_id) FROM live_event
             WHERE game_id = ?1 AND kind = 'robux' AND t >= ?2 AND t <= ?3",
            params![game_id, from, now as f64 + 1.0],
            |r| Ok((r.get::<_, f64>(0)? as i64, r.get(1)?, r.get(2)?)),
        )?)
    };
    let (today, purchases_today, buyers_today) = sum(day_start as f64)?;
    let last_24h = sum((now - 86_400) as f64)?.0;
    let week = (now - 7 * 86_400) as f64;
    let last_7d = sum(week)?.0;
    let mut q = conn.prepare(
        "SELECT COALESCE(name, '?'), COALESCE(label, ''), COUNT(*), COALESCE(SUM(value), 0) FROM live_event
         WHERE game_id = ?1 AND kind = 'robux' AND t >= ?2 GROUP BY name, label
         ORDER BY SUM(value) DESC LIMIT 6",
    )?;
    let items = q
        .query_map(params![game_id, week], |r| {
            Ok(RobuxItem {
                name: r.get(0)?,
                kind: r.get(1)?,
                purchases: r.get(2)?,
                robux: r.get::<_, f64>(3)? as i64,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let since: Option<f64> = conn.query_row(
        "SELECT MIN(t) FROM live_event WHERE game_id = ?1 AND kind = 'robux'",
        params![game_id],
        |r| r.get(0),
    )?;
    let players_today = window(conn, game_id, day_start, now, now)?.players;
    Ok(Robux {
        today,
        last_24h,
        last_7d,
        purchases_today,
        buyers_today,
        players_today,
        items,
        since,
    })
}

/// Drops minute counts and events older than `keep_days` (sessions and players stay: retention
/// needs them).
pub fn prune(conn: &Connection, keep_days: u32, now: i64) -> anyhow::Result<()> {
    if keep_days == 0 {
        return Ok(());
    }
    let before = now - keep_days as i64 * 86400;
    conn.execute("DELETE FROM live_ccu WHERE minute < ?1", [before / 60])?;
    conn.execute("DELETE FROM live_event WHERE t < ?1", [before])?;
    conn.execute("DELETE FROM live_batch WHERE t < ?1", [before])?;
    Ok(())
}

// -------------------------------------------------------------------------------------------------
// Grades: how much each number helps Roblox recommend the game

/// How a number compares, for Roblox's recommendations (create.roblox.com/docs/discovery): its key
/// signals are per-user averages (playtime per user, capped at 60 min a day; play days, i.e. players
/// coming back; first-play bounce), not totals, so online and player counts are not graded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Grade {
    Catastrophic,
    Poor,
    Average,
    Good,
    Excellent,
}

impl Grade {
    pub fn label(self) -> &'static str {
        match self {
            Grade::Catastrophic => crate::tr_noop!("Catastrophic"),
            Grade::Poor => crate::tr_noop!("Poor"),
            Grade::Average => crate::tr_noop!("Average"),
            Grade::Good => crate::tr_noop!("Good"),
            Grade::Excellent => crate::tr_noop!("Excellent"),
        }
    }

    /// `rv-grade-…` CSS class name part.
    pub fn key(self) -> &'static str {
        match self {
            Grade::Catastrophic => "catastrophic",
            Grade::Poor => "poor",
            Grade::Average => "average",
            Grade::Good => "good",
            Grade::Excellent => "excellent",
        }
    }
}

/// Fewest players (or sessions) behind a number before it is graded: below, one player swings it.
pub const GRADE_MIN_SAMPLE: i64 = 10;

/// The four limits between the five grades, worst to best, for a number where higher is better
/// (`lower_is_better` turns them around).
struct Bands {
    limits: [f64; 4],
    lower_is_better: bool,
}

/// Limits from Roblox games' spread (GameAnalytics 2025 Roblox report: session length P25 2.4 min,
/// median 6.6, P75 14.5, P90 26.4; daily playtime per player P25 6.6 min, median 16.8, P75 34.6;
/// D1 median about 8 to 11 %, top 10 % 15 to 19 %; D7 median about 1 to 1.8 %, top 10 % 2 to 6 %).
/// Bounce has no public spread: its limits are an estimate.
const SESSION_MIN: Bands = Bands {
    limits: [2.5, 5.0, 9.0, 14.5],
    lower_is_better: false,
};
const PLAYTIME_MIN: Bands = Bands {
    limits: [6.5, 12.0, 20.0, 35.0],
    lower_is_better: false,
};
const BOUNCE_PCT: Bands = Bands {
    limits: [40.0, 25.0, 15.0, 8.0],
    lower_is_better: true,
};
const D1_PCT: Bands = Bands {
    limits: [4.0, 8.0, 12.0, 18.0],
    lower_is_better: false,
};
const D7_PCT: Bands = Bands {
    limits: [0.5, 1.0, 2.0, 4.0],
    lower_is_better: false,
};
/// D30: median about 0.5 %, top 1 % about 4.7 % (same report); the limits between are an estimate
/// following D7's spread.
const D30_PCT: Bands = Bands {
    limits: [0.15, 0.3, 0.7, 1.5],
    lower_is_better: false,
};

/// The limits between the grades of a graded number (`session`, `playtime`: minutes; `bounce`, `d1`,
/// `d7`, `d30`: percent), worst to best, and whether lower is better.
pub fn grade_limits(key: &str) -> Option<([f64; 4], bool)> {
    let b = match key {
        "session" => &SESSION_MIN,
        "playtime" => &PLAYTIME_MIN,
        "bounce" => &BOUNCE_PCT,
        "d1" => &D1_PCT,
        "d7" => &D7_PCT,
        "d30" => &D30_PCT,
        _ => return None,
    };
    Some((b.limits, b.lower_is_better))
}

impl Bands {
    fn grade(&self, v: f64) -> Grade {
        const G: [Grade; 5] = [
            Grade::Catastrophic,
            Grade::Poor,
            Grade::Average,
            Grade::Good,
            Grade::Excellent,
        ];
        let passed = self
            .limits
            .iter()
            .filter(|&&l| if self.lower_is_better { v < l } else { v >= l })
            .count();
        G[passed]
    }
}

/// One graded number of the Live section.
#[derive(Debug, Clone, Serialize)]
pub struct Graded {
    /// `session`, `playtime`, `bounce`, `d1`, `d7`, `d30`.
    pub key: &'static str,
    /// None when too few players to judge yet.
    pub grade: Option<Grade>,
    /// What was graded, in words (the value and its sample, or why it is not graded).
    pub basis: String,
}

/// The grade of each per-player number of `s`. Retention is graded on the last full day (today's
/// count is still growing), falling back to today's when that day had too few new players.
pub fn grades(s: &Snapshot) -> Vec<Graded> {
    grades_over(s, None)
}

/// [`grades`] of a [`Period::as_snapshot`] of `days` days (`None`: today's snapshot).
pub fn grades_over(s: &Snapshot, days: Option<u32>) -> Vec<Graded> {
    let few = |n: i64, what: &str| format!("only {n} {what} so far: too few to judge");
    let mut out = vec![];
    let mut push = |key, b: &Bands, v: Option<f64>, n: i64, what: &str, shown: String| {
        let (grade, basis) = match v {
            Some(v) if n >= GRADE_MIN_SAMPLE => (Some(b.grade(v)), shown),
            Some(_) => (None, few(n, what)),
            None => (None, format!("no {what} yet")),
        };
        out.push(Graded { key, grade, basis });
    };
    push(
        "session",
        &SESSION_MIN,
        s.avg_session_s.map(|x| x / 60.0),
        s.sessions_today,
        "sessions",
        format!("{} per session", duration(s.avg_session_s)),
    );
    // Roblox counts at most 60 minutes per player and day.
    push(
        "playtime",
        &PLAYTIME_MIN,
        s.playtime_per_player_s.map(|x| (x / 60.0).min(60.0)),
        s.players_today,
        "players",
        if days.is_some() {
            format!("{} per player and day", duration(s.playtime_per_player_s))
        } else {
            format!("{} per player today", duration(s.playtime_per_player_s))
        },
    );
    push(
        "bounce",
        &BOUNCE_PCT,
        s.bounce.map(|x| x * 100.0),
        s.bounce_base,
        "new players",
        format!("{} of new players left within 60 s", pct(s.bounce)),
    );
    for (key, b, full, today, label) in [
        ("d1", &D1_PCT, &s.d1, &s.d1_today, "D1"),
        ("d7", &D7_PCT, &s.d7, &s.d7_today, "D7"),
        ("d30", &D30_PCT, &s.d30, &s.d30_today, "D30"),
    ] {
        let (r, when) = if days.is_some() {
            (full, "cohorts of the period")
        } else if full.cohort >= GRADE_MIN_SAMPLE || today.cohort < GRADE_MIN_SAMPLE {
            (full, "last full day")
        } else {
            (today, "today so far")
        };
        push(
            key,
            b,
            r.rate.map(|x| x * 100.0),
            r.cohort,
            "new players in the cohort",
            format!(
                "{label} {} ({when}, {}/{})",
                pct(r.rate),
                r.returned,
                r.cohort
            ),
        );
    }
    out
}

// -------------------------------------------------------------------------------------------------
// Text

fn pct(r: Option<f64>) -> String {
    r.map(|x| format!("{:.1} %", x * 100.0))
        .unwrap_or_else(|| "—".into())
}

pub fn duration(s: Option<f64>) -> String {
    match s {
        None => "—".into(),
        Some(s) if s < 60.0 => format!("{s:.0} s"),
        Some(s) if s < 3600.0 => format!("{} min {:02} s", (s / 60.0) as i64, (s % 60.0) as i64),
        Some(s) => format!(
            "{} h {:02} min",
            (s / 3600.0) as i64,
            ((s % 3600.0) / 60.0) as i64
        ),
    }
}

fn retention_text(r: &Retention) -> String {
    if r.cohort == 0 {
        "—".into()
    } else {
        format!("{} ({}/{})", pct(r.rate), r.returned, r.cohort)
    }
}

/// A few lines for people and agents (`rovibe live show`, the `live_summary` tool).
pub fn summary(conn: &Connection, game_id: i64, name: &str, now: i64) -> anyhow::Result<String> {
    let s = snapshot(conn, game_id, now)?;
    let poll = poll_state(conn, game_id)?;
    let mut out = format!("Live stats of « {name} » (today since local midnight):\n");
    if s.since.is_none() {
        out.push_str(
            "No live data yet: the game needs the Live module (rovibe stats instrument), a published server, and \
             RoVibe reading it (the window, or `rovibe live watch`).\n",
        );
        if let Some(p) = poll.and_then(|p| p.error) {
            out.push_str(&format!("Last read failed: {p}\n"));
        }
        return Ok(out);
    }
    let age = s.last_batch.map(|t| now as f64 - t).unwrap_or(f64::MAX);
    out.push_str(&format!(
        "- Online now: {} on {} server(s); peak today {}\n",
        s.online, s.servers, s.peak_today
    ));
    out.push_str(&format!(
        "- Players today: {} ({} new); sessions: {}\n",
        s.players_today, s.new_today, s.sessions_today
    ));
    out.push_str(&format!(
        "- Average session: {}; average playtime per player today: {}\n",
        duration(s.avg_session_s),
        duration(s.playtime_per_player_s)
    ));
    out.push_str(&format!(
        "- Bounce (new players gone within 60 s): {} of {}\n",
        pct(s.bounce),
        s.bounce_base
    ));
    out.push_str(&format!(
        "- D1: {} yesterday's new players back today; last full day {}\n",
        retention_text(&s.d1_today),
        retention_text(&s.d1)
    ));
    out.push_str(&format!(
        "- D7: {} back today; last full day {}\n",
        retention_text(&s.d7_today),
        retention_text(&s.d7)
    ));
    out.push_str(&format!(
        "- D30: {} back today; last full day {}\n",
        retention_text(&s.d30_today),
        retention_text(&s.d30)
    ));
    for f in &s.funnels {
        let first = f.steps.first().map(|x| x.count).unwrap_or(0).max(1) as f64;
        let steps: Vec<String> = f
            .steps
            .iter()
            .map(|x| {
                format!(
                    "{} {} ({:.0} %)",
                    x.label,
                    x.count,
                    x.count as f64 * 100.0 / first
                )
            })
            .collect();
        out.push_str(&format!("- Funnel {}: {}\n", f.name, steps.join(" → ")));
    }
    if !s.events.is_empty() {
        let ev: Vec<String> = s
            .events
            .iter()
            .take(10)
            .map(|e| format!("{} {}", e.name, e.count))
            .collect();
        out.push_str(&format!("- Events today: {}\n", ev.join(", ")));
    }
    for c in &s.economy {
        out.push_str(&format!(
            "- {}: +{} earned, -{} spent today\n",
            c.currency, c.earned, c.spent
        ));
    }
    robux_line(conn, game_id, now, &mut out)?;
    let graded: Vec<String> = grades(&s)
        .iter()
        .filter_map(|g| {
            g.grade
                .map(|x| format!("{} {}", g.key, x.label().to_lowercase()))
        })
        .collect();
    if !graded.is_empty() {
        out.push_str(&format!(
            "- For Roblox's recommendations (per-player signals vs other Roblox games): {}\n",
            graded.join(", ")
        ));
    }
    if age > 120.0 {
        out.push_str(&format!(
            "Note: the newest data is {} old (no player online, or RoVibe was not reading).\n",
            duration(Some(age))
        ));
    }
    let since_days = (now as f64 - s.since.unwrap_or(0.0)) / 86400.0;
    if since_days < 8.0 {
        out.push_str(&format!(
            "Note: live data started {} ago; until it covers a week, returning players can count as new.\n",
            duration(Some(since_days * 86400.0))
        ));
    }
    if s.dropped_today > 0 {
        out.push_str(&format!(
            "Note: {} events were dropped today by full server buffers.\n",
            s.dropped_today
        ));
    }
    silent_note(conn, game_id, now, &mut out)?;
    Ok(out)
}

/// The last `days` days in a few lines, with one line per day (`rovibe live show --days`, the
/// `live_summary` tool): what an agent reads to analyse the game.
pub fn period_summary(
    conn: &Connection,
    game_id: i64,
    name: &str,
    now: i64,
    days: u32,
) -> anyhow::Result<String> {
    let p = period(conn, game_id, now, days)?;
    let mut out = format!(
        "Live stats of « {name} », last {} days (today included, local days):\n",
        p.days
    );
    if p.since.is_none() {
        out.push_str("No live data yet.\n");
        return Ok(out);
    }
    let t = &p.total;
    out.push_str(&format!(
        "- Players: {} different ({} new); sessions: {}; peak online {}\n",
        t.players, t.new_players, t.sessions, p.peak_online
    ));
    out.push_str(&format!(
        "- Average playtime per player and day: {}; average session: {}\n",
        duration(p.playtime_per_player_day_s()),
        duration(t.avg_session_s)
    ));
    out.push_str(&format!(
        "- Bounce (new players gone within 60 s): {} of {}\n",
        pct(t.bounce()),
        t.bounce_base
    ));
    out.push_str(&format!(
        "- D1 (new players back the next day, full days): {}; D7 (new players of 8 to {} days ago, back 7 days later): {}\n",
        retention_text(&p.d1),
        p.days + 7,
        retention_text(&p.d7)
    ));
    out.push_str(&format!(
        "- D30 (new players of 31 to {} days ago, back 30 days later): {}\n",
        p.days + 30,
        retention_text(&p.d30)
    ));
    let graded: Vec<String> = grades_over(&p.as_snapshot(), Some(p.days))
        .iter()
        .filter_map(|g| {
            g.grade
                .map(|x| format!("{} {}", g.key, x.label().to_lowercase()))
        })
        .collect();
    if !graded.is_empty() {
        out.push_str(&format!(
            "- For Roblox's recommendations (per-player signals vs other Roblox games): {}\n",
            graded.join(", ")
        ));
    }
    out.push_str("Per day (players, new, sessions, playtime/player, avg session, bounce, D1 next day, peak online):\n");
    for d in &p.per_day {
        let n = &d.numbers;
        let day = crate::stats::day_of(d.day_start + local_offset(d.day_start));
        out.push_str(&format!(
            "  {day}: {}, {} new, {} sessions, {}, {}, bounce {}, D1 {}, peak {}\n",
            n.players,
            n.new_players,
            n.sessions,
            duration(n.playtime_per_player_s()),
            duration(n.avg_session_s),
            pct(n.bounce()),
            if d.d1.cohort == 0 {
                "—".into()
            } else {
                retention_text(&d.d1)
            },
            d.peak_online
        ));
    }
    for f in &p.funnels {
        let first = f.steps.first().map(|x| x.count).unwrap_or(0).max(1) as f64;
        let steps: Vec<String> = f
            .steps
            .iter()
            .map(|x| {
                format!(
                    "{} {} ({:.0} %)",
                    x.label,
                    x.count,
                    x.count as f64 * 100.0 / first
                )
            })
            .collect();
        out.push_str(&format!("- Funnel {}: {}\n", f.name, steps.join(" → ")));
    }
    if !p.events.is_empty() {
        let ev: Vec<String> = p
            .events
            .iter()
            .take(15)
            .map(|e| format!("{} {}", e.name, e.count))
            .collect();
        out.push_str(&format!("- Events: {}\n", ev.join(", ")));
    }
    for c in &p.economy {
        out.push_str(&format!(
            "- {}: +{} earned, -{} spent\n",
            c.currency, c.earned, c.spent
        ));
    }
    robux_line(conn, game_id, now, &mut out)?;
    let since = p.since.unwrap_or(0.0);
    if since > p.from as f64 {
        out.push_str(&format!(
            "Note: live data only started {} ago: the days before have no numbers, and players who \
             played before then count as new.\n",
            duration(Some(now as f64 - since))
        ));
    }
    if p.dropped > 0 {
        out.push_str(&format!(
            "Note: {} events were dropped by full server buffers.\n",
            p.dropped
        ));
    }
    silent_note(conn, game_id, now, &mut out)?;
    Ok(out)
}

/// The note on places that send no live data, for the summaries agents read.
fn silent_note(conn: &Connection, game_id: i64, now: i64, out: &mut String) -> anyhow::Result<()> {
    let silent = silent_places(conn, game_id, now)?;
    if !silent.is_empty() {
        out.push_str(&format!(
            "Note: these places of the game send no live data (no Live module): {}. Players sent there look like \
             they quit, so their sessions are cut short (a lobby stay before one can count as a bounce).\n",
            place_names(&silent)
        ));
    }
    Ok(())
}

/// The task of an agent asked, from the Live section, to analyse the game's stats and propose
/// improvements (it reads them with its tools; it changes nothing until the user picks).
pub fn analysis_task(days: u32, language: &str) -> String {
    format!(
        "Analyse this game's stats and find how to improve them. The user is new to game design: be concrete \
         and simple, and answer in {language}.\n\
         1. Read the numbers: live_summary with days={days} (one line per day) and without days (today). \
         Roblox's own analytics are on the Creator Hub (create.roblox.com › the experience › Analytics) if the \
         user wants to compare.\n\
         2. Read the game's design documents (docs/, GDD.md) and, where it helps, its code, to know what players \
         actually do.\n\
         3. Explain what the numbers say, and which of them hold the game back most in Roblox's recommendations \
         (they weigh playtime per player, counted up to 60 min a day; first-play bounce; players coming back the \
         next days; then co-play and spending). Name the likely causes in this game.\n\
         4. Propose the 5 most useful improvements, best first: what to change in the game, why it should move \
         which number, how to check it in the stats afterwards, and the effort.\n\
         Say what the data cannot tell yet (live data started recently, few players, missing days). Do not change \
         the game's code, its place or publish anything: wait for the user to choose what to do."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Connection, i64) {
        let conn = crate::db::open_in_memory().unwrap();
        conn.execute(
            "INSERT INTO game (slug, name, environment, folder_name, universe_id, created_at, updated_at)
             VALUES ('boat', 'Boat', 'env', 'Boat', 5, 0, 0)",
            [],
        )
        .unwrap();
        (conn, 1)
    }

    fn batch(server: &str, seq: i64, t: f64, players: i64, events: Value) -> Value {
        json!({"v": 1, "s": server, "n": seq, "t": t, "pl": 9, "pv": 3, "p": players, "e": events})
    }

    #[test]
    fn period_over_days() {
        // SAFETY: tests in this module are the only readers of this variable.
        unsafe { std::env::set_var("ROVIBE_TZ_OFFSET", "3600") };
        let (conn, g) = setup();
        let today = day_start(1_765_200_000);
        let day = |n: i64| today - n * 86400;
        let now = today + 10 * 3600;
        // 9 days ago: players 1 and 2 new (1 back 7 days later, 2 days ago).
        // 3 days ago: players 3, 4, 5 new, 10 min each; 3 and 4 back 2 days ago (D1 2/3).
        // 2 days ago: 3 and 4 (20 min each), 1 (5 min). Today: 3, 30 s (not new, no bounce).
        let s = |u: i64, t: i64, len: i64| json!([["s", t, u], ["e", t + len, u, t]]);
        let mut seq = 0;
        let mut add = |t: i64, ev: Value| {
            seq += 1;
            ingest(
                &conn,
                g,
                &batch("srv", seq, t as f64 + 3000.0, 0, ev),
                "record",
                now,
            )
            .unwrap();
        };
        add(day(9) + 3600, s(1, day(9) + 3600, 600));
        add(day(9) + 7200, s(2, day(9) + 7200, 30));
        for (i, u) in [3, 4, 5].into_iter().enumerate() {
            add(
                day(3) + 3600 * (i as i64 + 1),
                s(u, day(3) + 3600 * (i as i64 + 1), 600),
            );
        }
        add(day(2) + 3600, s(3, day(2) + 3600, 1200));
        add(day(2) + 7200, s(4, day(2) + 7200, 1200));
        add(day(2) + 9000, s(1, day(2) + 9000, 300));
        add(today + 3600, s(3, today + 3600, 30));
        let p = period(&conn, g, now, 7).unwrap();
        assert_eq!(p.per_day.len(), 7);
        assert_eq!(p.from, day(6));
        assert_eq!(p.total.players, 4, "{p:?}");
        assert_eq!(p.total.new_players, 3);
        assert_eq!(p.total.sessions, 7);
        assert_eq!(p.player_days, 3 + 3 + 1);
        let d3 = &p.per_day[3];
        assert_eq!(d3.day_start, day(3));
        assert_eq!((d3.numbers.players, d3.numbers.new_players), (3, 3));
        assert_eq!((d3.d1.returned, d3.d1.cohort), (2, 3));
        // Full-day cohorts only: day 3's (2/3); the 9-day-old cohort is back on day 2 (D7 1/2).
        assert_eq!((p.d1.returned, p.d1.cohort), (2, 3), "{:?}", p.d1);
        assert_eq!((p.d7.returned, p.d7.cohort), (1, 2), "{:?}", p.d7);
        // Playtime per player and day: (30 + 45 + 0.5) min over 7 player-days.
        let per = p.playtime_per_player_day_s().unwrap();
        assert!((per - (1800.0 + 2700.0 + 30.0) / 7.0).abs() < 1.0, "{per}");
        assert_eq!(p.total.bounce_base, 3);
        assert_eq!(p.total.bounced, 0);
        let text = period_summary(&conn, g, "Boat", now, 7).unwrap();
        assert!(text.contains("Players: 4 different (3 new)"), "{text}");
        assert!(
            text.contains("D1 (new players back the next day, full days): 66.7 % (2/3)"),
            "{text}"
        );
        let task = analysis_task(7, "French");
        assert!(
            task.contains("days=7") && task.contains("answer in French"),
            "{task}"
        );
    }

    #[test]
    fn grades_per_player_numbers() {
        let ret = |returned, cohort| Retention {
            cohort,
            returned,
            rate: (cohort > 0).then_some(returned as f64 / cohort as f64),
        };
        let s = Snapshot {
            sessions_today: 40,
            avg_session_s: Some(16.0 * 60.0),
            players_today: 30,
            // Over Roblox's 60-minute cap: graded as 60.
            playtime_per_player_s: Some(90.0 * 60.0),
            bounce_base: 20,
            bounced: 10,
            bounce: Some(0.5),
            // The full day had too few new players, today has enough: today's count is graded.
            d1: ret(1, 4),
            d1_today: ret(1, 12),
            d7: ret(0, 3),
            d7_today: ret(0, 2),
            ..Default::default()
        };
        let g = grades(&s);
        let of = |k: &str| g.iter().find(|x| x.key == k).unwrap();
        assert_eq!(of("session").grade, Some(Grade::Excellent));
        assert_eq!(of("playtime").grade, Some(Grade::Excellent));
        assert_eq!(of("bounce").grade, Some(Grade::Catastrophic));
        assert_eq!(of("d1").grade, Some(Grade::Average), "{:?}", of("d1"));
        assert!(of("d1").basis.contains("today so far"), "{:?}", of("d1"));
        assert_eq!(of("d7").grade, None);
        assert!(of("d7").basis.contains("too few"), "{:?}", of("d7"));
        // Bounds: a limit belongs to the better grade.
        assert_eq!(D1_PCT.grade(8.0), Grade::Average);
        assert_eq!(D1_PCT.grade(7.9), Grade::Poor);
        assert_eq!(BOUNCE_PCT.grade(8.0), Grade::Good);
        assert_eq!(BOUNCE_PCT.grade(7.9), Grade::Excellent);
        assert_eq!(BOUNCE_PCT.grade(15.0), Grade::Average);
        assert_eq!(SESSION_MIN.grade(1.0), Grade::Catastrophic);
    }

    #[test]
    fn reads_both_queue_shapes() {
        let live = json!({"queueItems": [{"data": "{\"s\":\"a\",\"n\":1,\"t\":5}"}], "id": "r1"});
        let r = parse_read(&live);
        assert_eq!(r.read_id.as_deref(), Some("r1"));
        assert_eq!(r.items[0]["s"], "a");
        let schema = json!({"items": [{"data": {"s": "b", "n": 2, "t": 5}}], "readId": "r2"});
        let r = parse_read(&schema);
        assert_eq!(r.read_id.as_deref(), Some("r2"));
        assert_eq!(r.items[0]["n"], 2);
        let empty = parse_read(&json!({}));
        assert!(empty.items.is_empty() && empty.read_id.is_none());
        assert_eq!(record_hour("h-2025120814-s3-p0"), Some(1765202400));
        assert_eq!(record_hour("h-20251208-s3-p0"), None);
        assert_eq!(record_hour("other"), None);
        let v = json!("{\"s\":\"a\",\"n\":1,\"t\":5}\n{\"s\":\"a\",\"n\":2,\"t\":6}\n");
        let r = parse_record(&v);
        assert_eq!(r.len(), 2);
        assert_eq!(r[1]["n"], 2);
    }

    #[test]
    fn teleports_continue_the_session() {
        // SAFETY: tests in this module are the only readers of this variable.
        unsafe { std::env::set_var("ROVIBE_TZ_OFFSET", "3600") };
        let (conn, g) = setup();
        let today = day_start(1_765_200_000);
        let now = today + 10 * 3600;
        let t = (today + 3600) as f64;
        // Every player is new today and spends 20 s in the lobby (srv-lobby) before a match.
        let lobby = batch(
            "srv-lobby",
            1,
            t + 1000.0,
            0,
            json!([
                // 10: the match server saw them before the lobby said goodbye (Live 2, no teleport mark).
                ["s", t, 10],
                ["e", t + 20.0, 10, t],
                // 11: the match 40 s after the lobby (a slow teleport, Live 2).
                ["s", t + 100.0, 11],
                ["e", t + 120.0, 11, t + 100.0],
                // 12: the match 200 s after the lobby, with the teleport mark (Live 3).
                ["s", t + 200.0, 12],
                ["e", t + 220.0, 12, t + 200.0],
                // 13: left, and played again 200 s later: two sessions, the first a bounce.
                ["s", t + 300.0, 13],
                ["e", t + 320.0, 13, t + 300.0],
                // 14: left the lobby 30 s ago: a teleport may still come, not counted yet.
                ["s", now as f64 - 50.0, 14],
                ["e", now as f64 - 30.0, 14, now as f64 - 50.0]
            ]),
        );
        let matches = batch(
            "srv-match",
            1,
            t + 1500.0,
            0,
            json!([
                ["s", t + 15.0, 10, 777],
                ["e", t + 900.0, 10, t + 15.0],
                ["s", t + 160.0, 11],
                ["e", t + 700.0, 11, t + 160.0],
                ["s", t + 420.0, 12, 777],
                ["e", t + 1000.0, 12, t + 420.0],
                ["s", t + 520.0, 13],
                ["e", t + 820.0, 13, t + 520.0]
            ]),
        );
        // The lobby (place 9) lists the game's places; the match server is place 42, 43 sends nothing.
        let mut lobby = lobby;
        lobby["u"] = json!([[9, "Lobby"], [42, "Match"], [43, "Arena"]]);
        let mut matches = matches;
        matches["pl"] = json!(42);
        assert!(silent_places(&conn, g, now).unwrap().is_empty());
        for b in [&lobby, &matches] {
            ingest(&conn, g, b, "record", now).unwrap();
        }
        let silent = silent_places(&conn, g, now).unwrap();
        assert_eq!(place_names(&silent), "Arena (43)");
        assert!(
            summary(&conn, g, "Boat", now)
                .unwrap()
                .contains("Arena (43)")
        );
        let came_from: Option<i64> = conn
            .query_row(
                "SELECT came_from FROM live_session WHERE user_id = 12 AND server = 'srv-match'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(came_from, Some(777));
        let s = snapshot(&conn, g, now).unwrap();
        assert_eq!(s.new_today, 5);
        assert_eq!(s.sessions_today, 6); // 10, 11, 12 one each; 13 two; 14 one
        assert_eq!((s.bounce_base, s.bounced), (4, 1)); // only 13 bounced; 14 is not over yet
        // Sessions over: 10 (900 s), 11 (600 s), 12 (800 s), 13 (20 s, 300 s).
        assert_eq!(
            s.avg_session_s,
            Some((900.0 + 600.0 + 800.0 + 20.0 + 300.0) / 5.0)
        );
        let c = crate::live_chart::chart(
            &conn,
            g,
            &crate::live_chart::Metric::Bounce,
            crate::live_chart::Range::Day,
            now,
        )
        .unwrap();
        assert_eq!(c.total, Some(0.25));
        // Two minutes later, 14's lobby stay is a bounce: nobody continued it.
        let s = snapshot(&conn, g, now + 120).unwrap();
        assert_eq!((s.bounce_base, s.bounced), (5, 2));
    }

    #[test]
    fn computes_the_day() {
        // SAFETY: tests in this module are the only readers of this variable.
        unsafe { std::env::set_var("ROVIBE_TZ_OFFSET", "3600") };
        let (conn, g) = setup();
        let today = day_start(1_765_200_000); // 2025-12-08 local (UTC+1)
        assert_eq!((today + 3600) % 86400, 0);
        let y = today - 86400;
        let d8 = today - 8 * 86400;
        let now = today + 10 * 3600;
        let n = now as f64;
        // Yesterday: players 1, 2, 3 were new; 1 comes back today. 8 days ago player 4 was new, came back yesterday.
        let b1 = batch(
            "srv-a",
            1,
            y as f64 + 100.0,
            3,
            json!([
                ["s", y + 10, 1],
                ["s", y + 20, 2],
                ["e", y + 50, 2, y + 20],
                ["s", y + 30, 3],
                ["e", y + 4000, 1, y + 10],
                ["e", y + 400, 3, y + 30]
            ]),
        );
        let b0 = batch(
            "srv-z",
            1,
            d8 as f64 + 5.0,
            1,
            json!([["e", d8 + 600, 4, d8 + 5]]),
        );
        let b2 = batch(
            "srv-z",
            2,
            y as f64 + 700.0,
            1,
            json!([["s", y + 600, 4], ["e", y + 900, 4, y + 600]]),
        );
        // Today: player 1 back (still on), player 5 new and gone after 30 s, player 6 new and still on.
        let b3 = batch(
            "srv-b",
            1,
            n - 20.0,
            2,
            json!([
                ["s", today + 3600, 1],
                ["s", n - 600.0, 5],
                ["e", n - 570.0, 5, n - 600.0],
                ["s", n - 300.0, 6],
                ["o", n - 300.0, 6, 1, "Joined"],
                ["o", n - 200.0, 6, 2, "FirstRace"],
                ["o", n - 590.0, 5, 1, "Joined"],
                ["f", n - 100.0, 6, "Shop", 1, "Opened", "a1"],
                ["f", n - 90.0, 6, "Shop", 1, "Opened", "a2"],
                ["f", n - 80.0, 6, "Shop", 2, "Bought", "a2"],
                ["c", n - 50.0, 6, "RoundWon", 1],
                ["c", n - 40.0, 1, "RoundWon", 1],
                ["$", n - 30.0, 6, "+", "Coins", 50, 50, "Gameplay"],
                ["$", n - 20.0, 6, "-", "Coins", 20, 30, "Shop"],
                ["r", n - 15.0, 6, 399, "pass", 111, "VIP", null],
                ["r", n - 12.0, 5, 49, "product", 222, "100 gems", "rcpt-1"],
                ["r", n - 11.0, 5, 49, "product", 222, "100 gems", "rcpt-1"]
            ]),
        );
        for b in [&b0, &b1, &b2, &b3] {
            assert!(ingest(&conn, g, b, "queue", now).unwrap().is_some());
        }
        // The same batch twice is stored once.
        assert_eq!(ingest(&conn, g, &b3, "record", now).unwrap(), None);
        let s = snapshot(&conn, g, now).unwrap();
        assert_eq!((s.online, s.servers), (2, 1)); // srv-a and srv-z went quiet yesterday
        assert_eq!(s.players_today, 3);
        assert_eq!(s.new_today, 2);
        assert_eq!(s.sessions_today, 3);
        assert_eq!((s.bounce_base, s.bounced), (1, 1)); // player 6 is still in their first session
        assert_eq!(
            s.d1_today,
            Retention {
                cohort: 3,
                returned: 1,
                rate: Some(1.0 / 3.0)
            }
        );
        assert_eq!(s.d7.cohort, 1);
        assert_eq!(s.d7.returned, 1);
        let onboarding = s.funnels.iter().find(|f| f.name == "Onboarding").unwrap();
        assert_eq!(onboarding.steps.len(), 2);
        assert_eq!(onboarding.steps[0].count, 2);
        let shop = s.funnels.iter().find(|f| f.name == "Shop").unwrap();
        assert_eq!((shop.steps[0].count, shop.steps[1].count), (2, 1));
        assert_eq!(s.events[0].count, 2);
        assert_eq!(s.economy[0].earned, 50.0);
        assert_eq!(s.economy[0].spent, 20.0);
        // Robux: a retried receipt counts once.
        let r = robux(&conn, g, now, s.day_start).unwrap();
        assert_eq!((r.today, r.purchases_today, r.buyers_today), (448, 2, 2));
        assert_eq!((r.last_24h, r.last_7d), (448, 448));
        assert_eq!(r.items[0].name, "VIP");
        assert_eq!(Robux::earned(r.today), 313);
        // Player 1 has played 9 h so far today, 5 for 30 s, 6 for 5 min.
        let pt = s.playtime_per_player_s.unwrap();
        assert!(
            (pt - (9.0 * 3600.0 + 30.0 + 300.0) / 3.0).abs() < 1.0,
            "{pt}"
        );
        // Script errors, counted per batch, summed over batches.
        let errs = |seq: i64, count: i64| {
            batch(
                "srv-b",
                seq,
                n - 5.0,
                2,
                json!([
                    [
                        "x",
                        n - 6.0,
                        0,
                        "Shop:12: attempt to index nil with 'Coins'",
                        "ServerScriptService.Server.Shop",
                        "ServerScriptService.Server.Shop:12",
                        count
                    ],
                    [
                        "x",
                        n - 6.0,
                        0,
                        "Race:3: oops",
                        "ServerScriptService.Server.Race",
                        "",
                        1
                    ]
                ]),
            )
        };
        ingest(&conn, g, &errs(2, 5), "queue", now).unwrap();
        ingest(&conn, g, &errs(3, 2), "queue", now).unwrap();
        let e = errors(&conn, g, n - 3600.0, 10).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!((e[0].count, e[0].batches), (7, 2));
        assert_eq!(e[0].script, "ServerScriptService.Server.Shop");
        assert_eq!(e[1].trace, None);
        let text = summary(&conn, g, "Boat", now).unwrap();
        assert!(text.contains("Online now: 2"), "{text}");
        assert!(
            text.contains("Funnel Shop: Opened 2 (100 %) → Bought 1 (50 %)"),
            "{text}"
        );
        assert_eq!(
            online_series(&conn, g, today, now + 60, 300)
                .unwrap()
                .last()
                .unwrap()
                .1,
            2
        );
    }
}

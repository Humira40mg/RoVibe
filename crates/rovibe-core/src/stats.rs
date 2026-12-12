//! Game stats (plan §7): Roblox Open Cloud analytics fetched once a day into `stat_point`, so the
//! history stays yours, with annotations (publishes, updates, campaigns) to read the curves.
//!
//! API: `POST {base}/analytics-query-api/v1/universes/{id}/metrics` with the `x-api-key` header;
//! the answer is `response.values[].{breakdowns[], dataPoints[].{time, value, status?}}`, or `202` /
//! `done: false` with a `path` to poll. Key permission: `universe.analytics:read`.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Context;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::Config;
use crate::games::Game;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    Count,
    /// A rate. Whether Roblox sends 0–1 or 0–100 is not documented: see [`as_percent`].
    Rate,
    Minutes,
    Robux,
}

/// One series RoVibe keeps.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Def {
    /// Short name used by the CLI, the window and `stats_summary`.
    pub key: &'static str,
    /// Roblox metric name (create.roblox.com/docs/cloud/guides/analytics/metrics).
    pub metric: &'static str,
    pub label: &'static str,
    pub unit: Unit,
    pub breakdown: &'static [&'static str],
    /// A dimension of `breakdown` that Roblox only accepts as a filter (CustomEventName, CurrencyType,
    /// FunnelName): its values are listed with `dimension-values`, then each one is queried on its own.
    pub split: Option<&'static str>,
    /// Granularity `None` over the last 28 days, stored as one snapshot per fetch day (funnels).
    pub snapshot: bool,
    /// Shown on the dashboard tile.
    pub tile: bool,
    pub help: &'static str,
}

const fn d(
    key: &'static str,
    metric: &'static str,
    label: &'static str,
    unit: Unit,
    tile: bool,
    help: &'static str,
) -> Def {
    Def {
        key,
        metric,
        label,
        unit,
        breakdown: &[],
        split: None,
        snapshot: false,
        tile,
        help,
    }
}

pub const DEFS: &[Def] = &[
    d(
        "dau",
        "DailyActiveUsers",
        crate::tr_noop!("Daily players"),
        Unit::Count,
        true,
        crate::tr_noop!("Different players who played that day."),
    ),
    d(
        "visits",
        "Visits",
        crate::tr_noop!("Visits"),
        Unit::Count,
        false,
        crate::tr_noop!("Joins that day (a player can join several times)."),
    ),
    d(
        "bounce",
        "RFYDuration0To60",
        crate::tr_noop!("Home bounce"),
        Unit::Rate,
        true,
        crate::tr_noop!(
            "Share of players coming from the Home recommendations who left within a minute. Lower is better."
        ),
    ),
    d(
        "ptr",
        "RFYPlayThroughRate",
        crate::tr_noop!("Home play-through"),
        Unit::Rate,
        true,
        crate::tr_noop!("Share of Home impressions that turned into a play."),
    ),
    d(
        "d1",
        "ForwardD1Retention",
        crate::tr_noop!("Retention D1"),
        Unit::Rate,
        true,
        crate::tr_noop!("Share of that day's new players who came back the next day."),
    ),
    d(
        "d7",
        "ForwardD7Retention",
        crate::tr_noop!("Retention D7"),
        Unit::Rate,
        true,
        crate::tr_noop!("Share of that day's new players who came back 7 days later."),
    ),
    d(
        "d30",
        "ForwardD30Retention",
        crate::tr_noop!("Retention D30"),
        Unit::Rate,
        false,
        crate::tr_noop!("Share of that day's new players who came back 30 days later."),
    ),
    d(
        "playtime",
        "AveragePlayTimeMinutesPerDAU",
        crate::tr_noop!("Playtime per player"),
        Unit::Minutes,
        true,
        crate::tr_noop!("Average minutes played per daily player."),
    ),
    d(
        "session",
        "AverageSessionLengthMinutes",
        crate::tr_noop!("Session length"),
        Unit::Minutes,
        true,
        crate::tr_noop!("Average length of one session."),
    ),
    d(
        "revenue",
        "DailyRevenue",
        crate::tr_noop!("Revenue"),
        Unit::Robux,
        true,
        crate::tr_noop!("Robux earned that day."),
    ),
    d(
        "payers",
        "PayingUsers",
        crate::tr_noop!("Paying players"),
        Unit::Count,
        false,
        crate::tr_noop!("Players who paid that day."),
    ),
    Def {
        key: "sources",
        metric: "DailyActiveUsers",
        label: crate::tr_noop!("Traffic sources"),
        unit: Unit::Count,
        breakdown: &["AcquisitionSource"],
        split: None,
        snapshot: false,
        tile: false,
        help: crate::tr_noop!("Daily players by where they came from."),
    },
    Def {
        key: "events",
        metric: "CustomEventCount",
        label: crate::tr_noop!("Game events"),
        unit: Unit::Count,
        breakdown: &["CustomEventName"],
        split: Some("CustomEventName"),
        snapshot: false,
        tile: false,
        help: crate::tr_noop!("How many times each event the game logs (Stats.event) happened."),
    },
    Def {
        key: "event-values",
        metric: "CustomEventSumValue",
        label: crate::tr_noop!("Game event values"),
        unit: Unit::Count,
        breakdown: &["CustomEventName"],
        split: Some("CustomEventName"),
        snapshot: false,
        tile: false,
        help: crate::tr_noop!("Sum of the values of each logged event."),
    },
    Def {
        key: "economy",
        metric: "EconomyTransactionAmount",
        label: crate::tr_noop!("Economy"),
        unit: Unit::Count,
        breakdown: &["FlowType", "CurrencyType"],
        split: Some("CurrencyType"),
        snapshot: false,
        tile: false,
        help: crate::tr_noop!("In-game currency earned (sources) and spent (sinks)."),
    },
    Def {
        key: "funnels",
        metric: "FunnelStepCompletionRate",
        label: crate::tr_noop!("Funnels"),
        unit: Unit::Rate,
        breakdown: &["FunnelName", "FunnelStep"],
        split: Some("FunnelName"),
        snapshot: true,
        tile: false,
        help: crate::tr_noop!(
            "Completion of each funnel step over the last 28 days (onboarding and the game's own funnels)."
        ),
    },
];

pub fn def(key: &str) -> Option<&'static Def> {
    DEFS.iter().find(|d| d.key == key || d.metric == key)
}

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

fn rfc3339(day: &str) -> String {
    format!("{day}T00:00:00Z")
}

// -------------------------------------------------------------------------------------------------
// Open Cloud client

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Point {
    pub day: String,
    pub value: Option<f64>,
    /// `Projected`, `NotStatisticallySignificant`, or none.
    pub status: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Series {
    /// `Dimension=Value` pairs joined by `;`, empty for the whole game.
    pub breakdown: String,
    pub points: Vec<Point>,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub code: Option<i64>,
    pub message: String,
    /// Seconds Roblox asks to wait before retrying (`retry-after`, else `x-ratelimit-reset`).
    pub retry_after: Option<f64>,
}

/// `code` of a 429 that means the query asks for too many data points (not a rate limit).
pub const DATA_POINT_BUDGET: i64 = 3000;

impl ApiError {
    /// Over the analytics data-point budget: the same query will always be refused, a smaller one won't.
    pub fn over_budget(&self) -> bool {
        self.status == 429
            && (self.code == Some(DATA_POINT_BUDGET)
                || self.message.to_lowercase().contains("budget"))
    }

    /// Worth sending again after a wait: a rate limit, or Roblox busy.
    pub fn retryable(&self) -> bool {
        (self.status == 429 && !self.over_budget()) || matches!(self.status, 500 | 502 | 503)
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            401 | 403 if !self.message.is_empty() && self.code == Some(KEY_EXPLAINED) => {
                write!(f, "{}", self.message)
            }
            401 | 403 => write!(
                f,
                "the analytics key was refused ({}): it needs the universe.analytics:read permission for this \
                 experience (Creator Hub › Open Cloud › API keys)",
                self.status
            ),
            429 if !self.over_budget() => write!(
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

/// `ApiError::code` of a refusal whose message already says what is wrong with the key.
const KEY_EXPLAINED: i64 = -1;

/// Why a key was refused, from `POST /api-keys/v1/introspect` (which only describes the key).
pub fn explain_refusal(introspection: &Value, status: u16) -> String {
    let fix = "edit the key on create.roblox.com › Open Cloud › API Keys: under Access Permissions add the \
               universe-analytics system, pick this experience, tick read, and save (the key itself stays the same)";
    if introspection["enabled"] == json!(false) {
        return format!(
            "the analytics key is disabled ({status}): enable it on create.roblox.com › Open Cloud › API Keys"
        );
    }
    if introspection["expired"] == json!(true) {
        return format!(
            "the analytics key has expired ({status}): regenerate it, then save it again in RoVibe"
        );
    }
    let Some(scopes) = introspection["scopes"].as_array() else {
        return format!("the analytics key was refused ({status}): {fix}");
    };
    let analytics = scopes.iter().any(|s| {
        s["name"].as_str().is_some_and(|n| n.contains("analytics"))
            || s["operations"].as_array().is_some_and(|o| {
                o.iter()
                    .any(|o| o.as_str() == Some("universe.analytics:read"))
            })
    });
    if scopes.is_empty() {
        format!("the analytics key has no permission at all ({status}): {fix}")
    } else if !analytics {
        format!("the analytics key has no universe-analytics permission ({status}): {fix}")
    } else {
        format!(
            "the analytics key has universe-analytics but Roblox refused it for this experience ({status}): check that \
             the key lists this experience (or is not restricted by experience), and that your account has a role \
             with analytics access in the group that owns it"
        )
    }
}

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
    /// Seconds between polls of a long-running query.
    poll_s: f64,
    /// When the last queries were sent, to stay under [`QUERIES_PER_MINUTE`].
    sent: Mutex<VecDeque<Instant>>,
}

/// Roblox allows 30 analytics queries (metrics and dimension-values POSTs) a minute per key owner;
/// RoVibe sends at most this many, leaving room for anything else the account runs.
pub const QUERIES_PER_MINUTE: usize = 25;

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
            poll_s: 1.0,
            sent: Mutex::new(VecDeque::new()),
        }
    }

    fn answer(
        &self,
        r: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    ) -> Result<(u16, Value), ApiError> {
        answer(r)
    }

    /// Waits until one more query keeps the last minute under [`QUERIES_PER_MINUTE`], and counts it.
    fn pace(&self) {
        let minute = Duration::from_secs(60);
        let mut sent = self.sent.lock().unwrap_or_else(|e| e.into_inner());
        while let Some(&first) = sent.front() {
            if first.elapsed() >= minute {
                sent.pop_front();
            } else if sent.len() >= QUERIES_PER_MINUTE {
                std::thread::sleep(minute - first.elapsed());
            } else {
                break;
            }
        }
        sent.push_back(Instant::now());
    }

    /// What Roblox says about this key (`POST /api-keys/v1/introspect`): name, owner, scopes, enabled, expired.
    pub fn introspect(&self) -> Result<Value, ApiError> {
        let url = format!("{}/api-keys/v1/introspect", self.base);
        let (_, v) = self.answer(
            self.agent
                .post(&url)
                .header("Content-Type", "application/json")
                .send_json(json!({ "apiKey": self.key })),
        )?;
        Ok(v)
    }

    /// One metric between two days (`end` excluded), polling long-running queries.
    #[allow(clippy::too_many_arguments)] // the query's own fields, as Roblox names them
    pub fn metric(
        &self,
        universe: i64,
        metric: &str,
        granularity: &str,
        start: &str,
        end: &str,
        breakdown: &[&str],
        filter: Option<(&str, &str)>,
    ) -> Result<Vec<Series>, ApiError> {
        let mut body = json!({
            "metric": metric,
            "granularity": granularity,
            "startTime": rfc3339(start),
            "endTime": rfc3339(end),
        });
        if !breakdown.is_empty() {
            body["breakdown"] = json!(breakdown);
        }
        if let Some((dim, value)) = filter {
            body["filter"] = json!([{ "dimension": dim, "values": [value], "operation": "In" }]);
        }
        let v = self.run(universe, "metrics", metric, &body)?;
        Ok(parse_values(&v["response"]["values"]))
    }

    /// The values a dimension took for a metric between two days, biggest first (at most `limit`).
    pub fn dimension_values(
        &self,
        universe: i64,
        metric: &str,
        dimension: &str,
        start: &str,
        end: &str,
        limit: u32,
    ) -> Result<Vec<String>, ApiError> {
        let body = json!({
            "metric": metric,
            "dimensions": [dimension],
            "startTime": rfc3339(start),
            "endTime": rfc3339(end),
            "granularity": "None",
            "limit": limit,
        });
        let v = self.run(universe, "dimension-values", metric, &body)?;
        Ok(v["response"]["values"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| d["dimension"].as_str().is_none_or(|d| d == dimension))
            .flat_map(|d| d["values"].as_array().cloned().unwrap_or_default())
            .filter_map(|x| match &x["value"] {
                Value::String(s) => Some(s.clone()),
                Value::Null => None,
                other => Some(other.to_string()),
            })
            .collect())
    }

    /// POSTs a query to `…/universes/{universe}/{endpoint}` and polls it until it is done.
    fn run(
        &self,
        universe: i64,
        endpoint: &str,
        metric: &str,
        body: &Value,
    ) -> Result<Value, ApiError> {
        let url = format!(
            "{}/analytics-query-api/v1/universes/{universe}/{endpoint}",
            self.base
        );
        let (_, mut v) = send(|| {
            self.pace();
            self.agent
                .post(&url)
                .header("x-api-key", &self.key)
                .send_json(body)
        })?;
        let mut waited = 0.0;
        while v["done"] == false {
            let path = v["path"].as_str().unwrap_or_default().to_string();
            if path.is_empty() || waited > 120.0 {
                return Err(ApiError {
                    status: 0,
                    code: None,
                    message: format!("the {metric} query did not finish"),
                    retry_after: None,
                });
            }
            std::thread::sleep(Duration::from_secs_f64(self.poll_s));
            waited += self.poll_s;
            let url = format!(
                "{}/analytics-query-api/{}",
                self.base,
                path.trim_start_matches('/')
            );
            v = send(|| self.agent.get(&url).header("x-api-key", &self.key).call())?.1;
        }
        if v["error"].is_object() {
            let code = v["error"]["code"].as_i64();
            return Err(ApiError {
                // A finished query over the data-point budget reads like the 429 Roblox answers for it.
                status: if code == Some(DATA_POINT_BUDGET) {
                    429
                } else {
                    200
                },
                code,
                message: v["error"]["message"].as_str().unwrap_or("").to_string(),
                retry_after: None,
            });
        }
        Ok(v)
    }
}

fn parse_values(values: &Value) -> Vec<Series> {
    let mut out = vec![];
    for s in values.as_array().into_iter().flatten() {
        let breakdown = s["breakdowns"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|b| {
                format!(
                    "{}={}",
                    b["dimension"].as_str().unwrap_or(""),
                    b["value"]
                        .as_str()
                        .map(str::to_string)
                        .unwrap_or_else(|| b["value"].to_string())
                )
            })
            .collect::<Vec<_>>()
            .join(";");
        let points = s["dataPoints"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let day: String = p["time"].as_str()?.chars().take(10).collect();
                Some(Point {
                    day,
                    value: p["value"].as_f64(),
                    status: p["status"].as_str().map(str::to_string),
                })
            })
            .collect();
        out.push(Series { breakdown, points });
    }
    out
}

// -------------------------------------------------------------------------------------------------
// Fetching into the database

#[derive(Debug, Clone, Default, Serialize)]
pub struct FetchReport {
    pub game: String,
    pub from: String,
    pub to: String,
    pub points: usize,
    /// Metric key → why it failed (the others are kept).
    pub errors: BTreeMap<String, String>,
}

fn query_split(
    client: &Client,
    universe: i64,
    d: &Def,
    start: &str,
    end: &str,
    filter: Option<(&str, &str)>,
    depth: u32,
) -> Result<Vec<Series>, ApiError> {
    let granularity = if d.snapshot { "None" } else { "OneDay" };
    let breakdown: Vec<&str> = d
        .breakdown
        .iter()
        .copied()
        .filter(|b| Some(*b) != d.split)
        .collect();
    match client.metric(
        universe,
        d.metric,
        granularity,
        start,
        end,
        &breakdown,
        filter,
    ) {
        // Over the data-point budget: two halves. (A rate limit is waited out in `send`: splitting
        // would only send more queries.)
        Err(e) if e.over_budget() && depth < 3 && !d.snapshot => {
            let (a, b) = (parse_day(start).unwrap_or(0), parse_day(end).unwrap_or(0));
            let mid = day_of(a + ((b - a) / 86400 / 2) * 86400);
            if mid == start {
                return Err(e);
            }
            let mut x = query_split(client, universe, d, start, &mid, filter, depth + 1)?;
            let y = query_split(client, universe, d, &mid, end, filter, depth + 1)?;
            for s in y {
                match x.iter_mut().find(|t| t.breakdown == s.breakdown) {
                    Some(t) => t.points.extend(s.points),
                    None => x.push(s),
                }
            }
            Ok(x)
        }
        r => r,
    }
}

/// Most values of a filter-only dimension fetched (each one is a query of its own).
const SPLIT_LIMIT: u32 = 25;

/// One definition's series. A filter-only dimension (`Def::split`) is listed first, then each of its
/// values is queried with a filter, and put back into the breakdown in the definition's order.
fn query_def(
    client: &Client,
    universe: i64,
    d: &Def,
    start: &str,
    end: &str,
) -> Result<Vec<Series>, ApiError> {
    let Some(split) = d.split else {
        return query_split(client, universe, d, start, end, None, 0);
    };
    let values = match client.dimension_values(universe, d.metric, split, start, end, SPLIT_LIMIT) {
        // Funnel names may only be listed through a funnel metric that does not require them.
        Err(e) if split == "FunnelName" && e.status == 400 => client.dimension_values(
            universe,
            "FunnelUserTotalCount",
            split,
            start,
            end,
            SPLIT_LIMIT,
        )?,
        r => r?,
    };
    let mut out = vec![];
    for v in values {
        for mut s in query_split(client, universe, d, start, end, Some((split, &v)), 0)? {
            let mut pairs: Vec<(String, String)> = s
                .breakdown
                .split(';')
                .filter_map(|kv| kv.split_once('='))
                .map(|(k, x)| (k.to_string(), x.to_string()))
                .filter(|(k, _)| k != split)
                .collect();
            pairs.push((split.to_string(), v.clone()));
            pairs.sort_by_key(|(k, _)| {
                d.breakdown
                    .iter()
                    .position(|b| b == k)
                    .unwrap_or(usize::MAX)
            });
            s.breakdown = pairs
                .iter()
                .map(|(k, x)| format!("{k}={x}"))
                .collect::<Vec<_>>()
                .join(";");
            out.push(s);
        }
    }
    Ok(out)
}

/// Fetches the last `days` full days (UTC) of every series of [`DEFS`] (or only `only`) and upserts them.
pub fn fetch(
    conn: &Connection,
    client: &Client,
    game: &Game,
    today: &str,
    days: u32,
    only: Option<&[&str]>,
) -> anyhow::Result<FetchReport> {
    let universe = game.universe_id.with_context(|| {
        format!(
            "« {} » has no universe id: rovibe game edit {} --universe <id>",
            game.name, game.slug
        )
    })?;
    let end = today.to_string();
    let start = add_days(today, -(days.max(1) as i64))?;
    let snap_start = add_days(today, -28)?;
    let snap_day = add_days(today, -1)?;
    let mut rep = FetchReport {
        game: game.slug.clone(),
        from: start.clone(),
        to: add_days(today, -1)?,
        ..FetchReport::default()
    };
    let at = crate::util::now();
    for d in DEFS {
        if only.is_some_and(|o| !o.contains(&d.key)) {
            continue;
        }
        let r = if d.snapshot {
            query_def(client, universe, d, &snap_start, &end)
        } else {
            query_def(client, universe, d, &start, &end)
        };
        let series = match r {
            Ok(s) => s,
            Err(mut e) => {
                // A refused key fails every metric the same way: say why once, and stop there.
                let refused = e.status == 401 || e.status == 403;
                if refused {
                    if let Ok(v) = client.introspect() {
                        e.message = explain_refusal(&v, e.status);
                        e.code = Some(KEY_EXPLAINED);
                    }
                }
                rep.errors.insert(d.key.to_string(), e.to_string());
                if refused {
                    break;
                }
                continue;
            }
        };
        let tx = conn.unchecked_transaction()?;
        for s in &series {
            for p in &s.points {
                let day = if d.snapshot { &snap_day } else { &p.day };
                tx.execute(
                    "INSERT INTO stat_point (game_id, metric, day, breakdown, value, status, fetched_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT (game_id, metric, day, breakdown) DO UPDATE \
                     SET value = excluded.value, status = excluded.status, fetched_at = excluded.fetched_at",
                    params![game.id, d.metric, day, s.breakdown, p.value, p.status, at],
                )?;
                rep.points += 1;
            }
        }
        tx.commit()?;
    }
    // A partial fetch (`only`) updates the record of the full one: the series it got are no longer in
    // error, the others keep their state.
    let (mut points, mut errors) = (rep.points as i64, rep.errors.clone());
    if let Some(o) = only {
        if let Some(prev) = last_fetch(conn, game.id)? {
            let mut e = prev.errors;
            e.retain(|k, _| !o.contains(&k.as_str()));
            e.extend(rep.errors.clone());
            errors = e;
            points += prev.points;
        }
    }
    conn.execute(
        "INSERT INTO stat_fetch (game_id, fetched_at, points, errors) VALUES (?1, ?2, ?3, ?4) \
         ON CONFLICT (game_id) DO UPDATE SET fetched_at = excluded.fetched_at, points = excluded.points, \
         errors = excluded.errors",
        params![
            game.id,
            at,
            points,
            (!errors.is_empty()).then(|| serde_json::to_string(&errors).unwrap_or_default())
        ],
    )?;
    Ok(rep)
}

#[derive(Debug, Clone, Serialize)]
pub struct LastFetch {
    pub at: i64,
    pub points: i64,
    pub errors: BTreeMap<String, String>,
}

pub fn last_fetch(conn: &Connection, game_id: i64) -> anyhow::Result<Option<LastFetch>> {
    Ok(conn
        .query_row(
            "SELECT fetched_at, points, errors FROM stat_fetch WHERE game_id = ?1",
            [game_id],
            |r| {
                let e: Option<String> = r.get(2)?;
                Ok(LastFetch {
                    at: r.get(0)?,
                    points: r.get(1)?,
                    errors: e
                        .and_then(|e| serde_json::from_str(&e).ok())
                        .unwrap_or_default(),
                })
            },
        )
        .optional()?)
}

// -------------------------------------------------------------------------------------------------
// Reading

/// Stored series of one definition since `from` (included), each sorted by day.
pub fn series(conn: &Connection, game_id: i64, d: &Def, from: &str) -> anyhow::Result<Vec<Series>> {
    let mut st = conn.prepare(
        "SELECT breakdown, day, value, status FROM stat_point WHERE game_id = ?1 AND metric = ?2 \
         AND day >= ?3 AND (?4 = (breakdown = '')) ORDER BY breakdown, day",
    )?;
    let rows = st.query_map(
        params![game_id, d.metric, from, d.breakdown.is_empty()],
        |r| {
            Ok((
                r.get::<_, String>(0)?,
                Point {
                    day: r.get(1)?,
                    value: r.get(2)?,
                    status: r.get(3)?,
                },
            ))
        },
    )?;
    let mut out: Vec<Series> = vec![];
    for row in rows {
        let (b, p) = row?;
        // Keep only series whose dimensions are this definition's (DAU totals vs by source).
        if !d.breakdown.is_empty() {
            let dims: Vec<&str> = b.split(';').filter_map(|x| x.split('=').next()).collect();
            if dims != d.breakdown {
                continue;
            }
        }
        match out.last_mut() {
            Some(s) if s.breakdown == b => s.points.push(p),
            _ => out.push(Series {
                breakdown: b,
                points: vec![p],
            }),
        }
    }
    Ok(out)
}

/// Whether a rate series is a 0–1 fraction (then shown ×100). Roblox does not document it: a series
/// whose values all stay within 0–1 is taken as fractions.
pub fn rates_are_fractions(points: &[Point]) -> bool {
    points
        .iter()
        .filter_map(|p| p.value)
        .all(|v| v.abs() <= 1.0)
}

pub fn as_percent(v: f64, fractions: bool) -> f64 {
    if fractions { v * 100.0 } else { v }
}

/// One value with its unit, for people.
pub fn format_value(unit: Unit, v: f64, fractions: bool) -> String {
    match unit {
        Unit::Rate => format!("{:.1} %", as_percent(v, fractions)),
        Unit::Minutes if v >= 60.0 => format!("{}h{:02}", (v / 60.0) as i64, (v % 60.0) as i64),
        Unit::Minutes => format!("{v:.1} min"),
        Unit::Robux => format!("R$ {}", v.round() as i64),
        Unit::Count if v >= 10_000.0 => format!("{:.1}k", v / 1000.0),
        Unit::Count => format!("{}", v.round() as i64),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Tile {
    pub key: &'static str,
    pub label: &'static str,
    pub unit: Unit,
    pub help: &'static str,
    /// Latest day with a value, its value and status.
    pub last: Option<Point>,
    /// Mean of the last 7 days with a value, and its change against the 7 before (relative, %).
    pub avg7: Option<f64>,
    pub delta7: Option<f64>,
    /// Same over 28 days.
    pub avg28: Option<f64>,
    pub delta28: Option<f64>,
    pub fractions: bool,
}

fn mean(xs: &[f64]) -> Option<f64> {
    (!xs.is_empty()).then(|| xs.iter().sum::<f64>() / xs.len() as f64)
}

fn change(now: Option<f64>, before: Option<f64>) -> Option<f64> {
    match (now, before) {
        (Some(a), Some(b)) if b.abs() > f64::EPSILON => Some((a - b) / b.abs() * 100.0),
        _ => None,
    }
}

/// The dashboard tiles of a game, from the stored history (the last 70 days before `today`: two
/// 28-day windows, plus the days Roblox has not computed yet).
pub fn tiles(conn: &Connection, game_id: i64, today: &str) -> anyhow::Result<Vec<Tile>> {
    let from = add_days(today, -70)?;
    let mut out = vec![];
    for d in DEFS.iter().filter(|d| d.tile) {
        let pts: Vec<Point> = series(conn, game_id, d, &from)?
            .into_iter()
            .next()
            .map(|s| s.points)
            .unwrap_or_default();
        // Values that are only estimates still show, but not in the averages.
        let solid: Vec<f64> = pts
            .iter()
            .filter(|p| p.status.as_deref() != Some("NotStatisticallySignificant"))
            .filter_map(|p| p.value)
            .collect();
        let tail = |n: usize, skip: usize| -> Option<f64> {
            let len = solid.len();
            (len >= skip + n.min(1)).then(|| {
                let end = len - skip.min(len);
                let start = end.saturating_sub(n);
                mean(&solid[start..end])
            })?
        };
        let avg7 = tail(7, 0);
        let avg28 = tail(28, 0);
        out.push(Tile {
            key: d.key,
            label: d.label,
            unit: d.unit,
            help: d.help,
            last: pts.iter().rev().find(|p| p.value.is_some()).cloned(),
            avg7,
            delta7: if solid.len() >= 14 {
                change(avg7, tail(7, 7))
            } else {
                None
            },
            avg28,
            delta28: if solid.len() >= 56 {
                change(avg28, tail(28, 28))
            } else {
                None
            },
            fractions: rates_are_fractions(&pts),
        });
    }
    Ok(out)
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

// -------------------------------------------------------------------------------------------------
// Summary for agents and the CLI

fn arrow(delta: Option<f64>) -> String {
    match delta {
        Some(x) if x.abs() < 0.5 => ", stable vs the 7 days before".into(),
        Some(x) => format!(
            ", {}{:.0} % vs the 7 days before",
            if x > 0.0 { "+" } else { "" },
            x
        ),
        None => String::new(),
    }
}

/// About ten lines of text: the tiles, the top events, and the latest annotations.
pub fn summary(
    conn: &Connection,
    cfg: &Config,
    game: &Game,
    today: &str,
) -> anyhow::Result<String> {
    let mut out = format!("Stats of « {} »", game.name);
    match last_fetch(conn, game.id)? {
        Some(f) => {
            let (y, mo, d, h, mi, _) = crate::util::civil(f.at);
            let when = format!("{y}-{mo:02}-{d:02} {h:02}:{mi:02} UTC");
            if f.points == 0 && !f.errors.is_empty() {
                out.push_str(&format!(
                    "\n- The last fetch ({when}) FAILED: {}. The numbers below (if any) are older.",
                    f.errors
                        .values()
                        .next()
                        .map(|e| e.trim_end_matches('.').to_string())
                        .unwrap_or_default()
                ));
            } else {
                out.push_str(&format!(
                    " (fetched {when}; Roblox numbers arrive a day late)"
                ));
                if !f.errors.is_empty() {
                    out.push_str(&format!(
                        "\n- Not fetched: {}",
                        f.errors
                            .iter()
                            .map(|(k, v)| format!("{k} ({v})"))
                            .collect::<Vec<_>>()
                            .join("; ")
                    ));
                }
            }
        }
        None => {
            out.push_str(": never fetched (rovibe stats fetch).");
            return Ok(out);
        }
    }
    out.push('\n');
    for t in tiles(conn, game.id, today)? {
        let Some(avg) = t.avg7 else { continue };
        out.push_str(&format!(
            "- {}: {} (7-day average{})\n",
            t.label,
            format_value(t.unit, avg, t.fractions),
            arrow(t.delta7)
        ));
    }
    if let Some(d) = def("events") {
        let mut totals: Vec<(String, f64)> = series(conn, game.id, d, &add_days(today, -7)?)?
            .into_iter()
            .map(|s| {
                (
                    s.breakdown
                        .trim_start_matches("CustomEventName=")
                        .to_string(),
                    s.points.iter().filter_map(|p| p.value).sum(),
                )
            })
            .collect();
        totals.sort_by(|a, b| b.1.total_cmp(&a.1));
        if !totals.is_empty() {
            out.push_str(&format!(
                "- Game events (7 days): {}\n",
                totals
                    .iter()
                    .take(5)
                    .map(|(n, v)| format!("{n} {}", v.round() as i64))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    }
    let ann = annotations(conn, cfg, game, &add_days(today, -28)?)?;
    for a in ann.iter().rev().take(3) {
        out.push_str(&format!("- {} {}: {}\n", a.day, a.kind, a.text));
    }
    Ok(out.trim_end().to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn refusal_explained_from_introspection() {
        let m = |v: serde_json::Value| super::explain_refusal(&v, 403);
        assert!(
            m(json!({"scopes": [], "enabled": true, "expired": false}))
                .contains("no permission at all")
        );
        assert!(
            m(json!({"scopes": [{"name": "universe-datastores", "operations": ["universe-datastores.objects:read"]}],
                "enabled": true}))
            .contains("no universe-analytics permission")
        );
        assert!(
            m(json!({"scopes": [{"name": "universe-analytics", "operations": ["universe.analytics:read"]}]}))
                .contains("for this experience")
        );
        assert!(m(json!({"scopes": [], "enabled": false})).contains("disabled"));
        assert!(m(json!({"scopes": [], "expired": true})).contains("expired"));
    }

    use super::*;

    #[test]
    fn rate_limit_is_not_the_budget() {
        let e = |status, code: Option<i64>, message: &str| ApiError {
            status,
            code,
            message: message.into(),
            retry_after: None,
        };
        // Roblox's per-minute limit: waited out, then sent again.
        let limit = e(429, Some(0), "");
        assert!(limit.retryable() && !limit.over_budget());
        assert!(limit.to_string().contains("rate limit"), "{limit}");
        // Too many data points: split, never retried as is.
        let budget = e(
            429,
            Some(DATA_POINT_BUDGET),
            "The query exceeded the data point budget.",
        );
        assert!(budget.over_budget() && !budget.retryable());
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

    #[test]
    fn parses_series() {
        let v = json!([
            {"breakdowns": [{"dimension": "Platform", "value": "Computer"}],
             "dataPoints": [{"time": "2026-01-01T00:00:00Z", "value": 8200},
                            {"time": "2026-01-02T00:00:00Z", "value": 0.12, "status": "Projected"}]},
            {"breakdowns": [], "dataPoints": [{"time": "2026-01-01T00:00:00Z"}]}
        ]);
        let s = parse_values(&v);
        assert_eq!(s[0].breakdown, "Platform=Computer");
        assert_eq!(s[0].points[1].status.as_deref(), Some("Projected"));
        assert_eq!(s[1].breakdown, "");
        assert_eq!(s[1].points[0].value, None);
    }

    #[test]
    fn values_for_people() {
        assert_eq!(format_value(Unit::Rate, 0.123, true), "12.3 %");
        assert_eq!(format_value(Unit::Rate, 12.3, false), "12.3 %");
        assert_eq!(format_value(Unit::Minutes, 75.0, false), "1h15");
        assert_eq!(format_value(Unit::Count, 12_345.0, false), "12.3k");
        assert!(rates_are_fractions(&[Point {
            day: "x".into(),
            value: Some(0.4),
            status: None
        }]));
    }
}

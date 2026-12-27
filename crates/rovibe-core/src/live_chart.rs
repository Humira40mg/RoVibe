//! Charts of the live numbers (live.rs): any number of the Stats page over a chosen stretch of time
//! (24 hours, 7, 30 or 90 days, or everything recorded), hour by hour or local day by local day, with
//! the stretch just before it to compare.
//!
//! Everything is computed from the sessions, players and events RoVibe stored, in one read of each per
//! chart: a 90-day chart reads the database a handful of times, not once per day.

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, params};
use serde::Serialize;

use crate::live::{SERVER_FRESH_S, day_start, sessions_cte};

/// A number that can be charted. Events, currencies and funnels carry their name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Metric {
    /// Players online (the most at once in each bucket).
    Online,
    /// Different players.
    Players,
    /// Players whose first session RoVibe knows of started in the bucket.
    New,
    Sessions,
    /// Time played per player (per player and day over days).
    Playtime,
    /// Average session length.
    Session,
    /// Share of new players whose first session lasted less than 60 s.
    Bounce,
    /// Share of each day's new players back 1, 7 or 30 days later.
    D1,
    D7,
    D30,
    /// How many times the game logged this custom event.
    Event(String),
    /// Currency earned or spent.
    Earned(String),
    Spent(String),
    /// Attempts (players, for onboarding) that reached the funnel's last step, of those that started it.
    Funnel(String),
    /// Robux players spent in the game (game passes and developer products).
    Robux,
}

/// How a metric's values read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Unit {
    Count,
    /// Seconds.
    Seconds,
    /// A fraction (0.25 = 25 %).
    Rate,
    /// A sum of amounts (currency).
    Amount,
}

impl Metric {
    /// `online`, `d30`, `event:BossDefeated`…, as `rovibe live chart --metric` takes it.
    pub fn key(&self) -> String {
        match self {
            Metric::Online => "online".into(),
            Metric::Players => "players".into(),
            Metric::New => "new".into(),
            Metric::Sessions => "sessions".into(),
            Metric::Playtime => "playtime".into(),
            Metric::Session => "session".into(),
            Metric::Bounce => "bounce".into(),
            Metric::D1 => "d1".into(),
            Metric::D7 => "d7".into(),
            Metric::D30 => "d30".into(),
            Metric::Event(n) => format!("event:{n}"),
            Metric::Earned(n) => format!("earned:{n}"),
            Metric::Spent(n) => format!("spent:{n}"),
            Metric::Funnel(n) => format!("funnel:{n}"),
            Metric::Robux => "robux".into(),
        }
    }

    pub fn parse(s: &str) -> Option<Metric> {
        let s = s.trim();
        if let Some((kind, name)) = s.split_once(':') {
            let name = name.to_string();
            return match kind {
                "event" => Some(Metric::Event(name)),
                "earned" => Some(Metric::Earned(name)),
                "spent" => Some(Metric::Spent(name)),
                "funnel" => Some(Metric::Funnel(name)),
                _ => None,
            };
        }
        Some(match s.to_lowercase().as_str() {
            "online" => Metric::Online,
            "players" => Metric::Players,
            "new" => Metric::New,
            "sessions" => Metric::Sessions,
            "playtime" => Metric::Playtime,
            "session" => Metric::Session,
            "bounce" => Metric::Bounce,
            "d1" => Metric::D1,
            "d7" => Metric::D7,
            "d30" => Metric::D30,
            "robux" => Metric::Robux,
            _ => return None,
        })
    }

    pub fn unit(&self) -> Unit {
        match self {
            Metric::Playtime | Metric::Session => Unit::Seconds,
            Metric::Bounce | Metric::D1 | Metric::D7 | Metric::D30 | Metric::Funnel(_) => {
                Unit::Rate
            }
            Metric::Earned(_) | Metric::Spent(_) | Metric::Robux => Unit::Amount,
            _ => Unit::Count,
        }
    }

    /// Lower is better (a rise is coloured as bad news).
    pub fn lower_is_better(&self) -> bool {
        matches!(self, Metric::Bounce)
    }

    /// Days after their first day that retention looks at.
    pub fn retention_days(&self) -> Option<i64> {
        match self {
            Metric::D1 => Some(1),
            Metric::D7 => Some(7),
            Metric::D30 => Some(30),
            _ => None,
        }
    }

    /// Its key in [`crate::live::grades`], when it is graded.
    pub fn grade_key(&self) -> Option<&'static str> {
        match self {
            Metric::Playtime => Some("playtime"),
            Metric::Session => Some("session"),
            Metric::Bounce => Some("bounce"),
            Metric::D1 => Some("d1"),
            Metric::D7 => Some("d7"),
            Metric::D30 => Some("d30"),
            _ => None,
        }
    }

    /// The whole stretch's value is the sum of its buckets (not an average, a peak or a distinct count).
    pub fn summed(&self) -> bool {
        matches!(
            self,
            Metric::New
                | Metric::Sessions
                | Metric::Event(_)
                | Metric::Earned(_)
                | Metric::Spent(_)
                | Metric::Robux
        )
    }
}

/// The stretch of time a chart shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Range {
    /// The last 24 hours, hour by hour (players online: every 15 minutes).
    Day,
    /// The last 7 days, day by day (players online: hour by hour).
    Week,
    Month,
    Quarter,
    /// Everything recorded, day by day (at most 400 days).
    All,
}

impl Range {
    pub const EVERY: [Range; 5] = [
        Range::Day,
        Range::Week,
        Range::Month,
        Range::Quarter,
        Range::All,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Range::Day => "24h",
            Range::Week => "7d",
            Range::Month => "30d",
            Range::Quarter => "90d",
            Range::All => "all",
        }
    }

    pub fn parse(s: &str) -> Option<Range> {
        Range::EVERY
            .into_iter()
            .find(|r| r.key().eq_ignore_ascii_case(s.trim()))
    }

    /// Days shown (`None`: everything).
    pub fn days(self) -> Option<i64> {
        match self {
            Range::Day => Some(1),
            Range::Week => Some(7),
            Range::Month => Some(30),
            Range::Quarter => Some(90),
            Range::All => None,
        }
    }

    /// Whether `metric` can be shown over this range: retention is per day, so not over 24 hours.
    pub fn fits(self, metric: &Metric) -> bool {
        !(self == Range::Day && metric.retention_days().is_some())
    }
}

/// One point of a chart.
#[derive(Debug, Clone, Serialize)]
pub struct Bucket {
    pub start: i64,
    pub end: i64,
    /// `None`: nothing to show (before the first data, no sample, or a cohort whose day N is not over).
    pub value: Option<f64>,
    /// What the value is made of: count / total for rates (returned / cohort, bounced / new players),
    /// time played / players for playtime, sum of lengths / sessions for sessions.
    pub num: f64,
    pub den: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Chart {
    pub metric: Metric,
    pub unit: Unit,
    pub range: Range,
    pub now: i64,
    /// Buckets are hours (or 15 minutes) rather than local days.
    pub hourly: bool,
    pub buckets: Vec<Bucket>,
    /// The stretch just before, bucket by bucket (empty for `All`).
    pub previous: Vec<Option<f64>>,
    /// The whole stretch's value: a sum, a peak, different players, or the average of its parts.
    pub total: Option<f64>,
    pub previous_total: Option<f64>,
    /// First batch ever stored.
    pub since: Option<f64>,
}

impl Chart {
    /// Change of the total against the stretch before, in percent (points for rates).
    pub fn change(&self) -> Option<f64> {
        let (now, before) = (self.total?, self.previous_total?);
        if self.unit == Unit::Rate {
            return Some((now - before) * 100.0);
        }
        (before.abs() > 1e-9).then(|| (now - before) / before.abs() * 100.0)
    }
}

/// Bucket starts and the end of the last bucket.
struct Grid {
    starts: Vec<i64>,
    end: i64,
}

impl Grid {
    fn from(&self) -> i64 {
        self.starts.first().copied().unwrap_or(self.end)
    }

    fn bounds(&self, i: usize) -> (i64, i64) {
        (
            self.starts[i],
            self.starts.get(i + 1).copied().unwrap_or(self.end),
        )
    }

    fn index(&self, t: f64) -> Option<usize> {
        if self.starts.is_empty() || t < self.starts[0] as f64 || t >= self.end as f64 {
            return None;
        }
        Some(self.starts.partition_point(|&s| (s as f64) <= t) - 1)
    }

    fn len(&self) -> usize {
        self.starts.len()
    }
}

/// Local midnight `n` days before today's.
fn day_back(today: i64, n: i64) -> i64 {
    day_start(today - n * 86400 + 43200)
}

/// `count` local days ending `back` days before today (today itself when `back` is 0).
fn days_grid(now: i64, back: i64, count: i64) -> Grid {
    let today = day_start(now);
    let starts: Vec<i64> = (back..back + count)
        .rev()
        .map(|n| day_back(today, n))
        .collect();
    let end = if back == 0 {
        now
    } else {
        day_back(today, back - 1)
    };
    Grid { starts, end }
}

/// `count` steps of `step` seconds, the last one holding `now`, shifted `shift` steps back.
fn steps_grid(now: i64, step: i64, count: i64, shift: i64) -> Grid {
    let last = now.div_euclid(step) * step - shift * count * step;
    let starts: Vec<i64> = (0..count).rev().map(|n| last - n * step).collect();
    let end = if shift == 0 { now } else { last + step };
    Grid { starts, end }
}

/// The grids of a chart and of the stretch before it (`None` for `All`).
fn grids(
    metric: &Metric,
    range: Range,
    now: i64,
    since: Option<f64>,
) -> (Grid, Option<Grid>, bool) {
    let range = if range.fits(metric) {
        range
    } else {
        Range::Week
    };
    let online = *metric == Metric::Online;
    match range {
        Range::Day => {
            let (step, count) = if online { (900, 96) } else { (3600, 24) };
            (
                steps_grid(now, step, count, 0),
                Some(steps_grid(now, step, count, 1)),
                true,
            )
        }
        Range::Week if online => (
            steps_grid(now, 3600, 168, 0),
            Some(steps_grid(now, 3600, 168, 1)),
            true,
        ),
        Range::All => {
            let first = since.map_or(now, |s| s as i64);
            let days = ((day_start(now) - day_start(first)) / 86400 + 1).clamp(1, 400);
            (days_grid(now, 0, days), None, false)
        }
        r => {
            let n = r.days().unwrap_or(30);
            (days_grid(now, 0, n), Some(days_grid(now, n, n)), false)
        }
    }
}

/// The chart of `metric` over `range`.
pub fn chart(
    conn: &Connection,
    game_id: i64,
    metric: &Metric,
    range: Range,
    now: i64,
) -> anyhow::Result<Chart> {
    let since: Option<f64> = conn.query_row(
        "SELECT MIN(t) FROM live_batch WHERE game_id = ?1",
        [game_id],
        |r| r.get(0),
    )?;
    let (grid, before, hourly) = grids(metric, range, now, since);
    let (buckets, total) = compute(conn, game_id, metric, &grid, now, since)?;
    let (previous, previous_total) = match before {
        // Nothing recorded then: no comparison.
        Some(g) if since.is_some_and(|s| s < g.end as f64) => {
            let (b, t) = compute(conn, game_id, metric, &g, now, since)?;
            (b.into_iter().map(|b| b.value).collect(), t)
        }
        _ => (vec![], None),
    };
    Ok(Chart {
        metric: metric.clone(),
        unit: metric.unit(),
        range: if range.fits(metric) {
            range
        } else {
            Range::Week
        },
        now,
        hourly,
        buckets,
        previous,
        total,
        previous_total,
        since,
    })
}

fn ratio(num: f64, den: f64) -> Option<f64> {
    (den > 0.0).then_some(num / den)
}

/// The buckets of `grid` and the whole grid's value.
fn compute(
    conn: &Connection,
    game_id: i64,
    metric: &Metric,
    grid: &Grid,
    now: i64,
    since: Option<f64>,
) -> anyhow::Result<(Vec<Bucket>, Option<f64>)> {
    let n = grid.len();
    let (from, to) = (grid.from(), grid.end.min(now));
    let mut num = vec![0.0f64; n];
    let mut den = vec![0.0f64; n];
    // Buckets with values: the ones after the first data (a count of 0 there is a real 0).
    let mut known: Vec<bool> = (0..n)
        .map(|i| since.is_some_and(|s| (grid.bounds(i).1 as f64) > s && grid.bounds(i).0 <= now))
        .collect();
    let mut total: Option<f64>;
    match metric {
        Metric::Online => {
            let mut q = conn.prepare(
                "SELECT minute, SUM(players) FROM live_ccu WHERE game_id = ?1 AND minute >= ?2 / 60 AND minute < ?3 / 60
                 GROUP BY minute",
            )?;
            let rows = q.query_map(params![game_id, from, to + 60], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })?;
            for row in rows {
                let (minute, players) = row?;
                if let Some(i) = grid.index((minute * 60) as f64) {
                    num[i] = num[i].max(players as f64);
                }
            }
            den.iter_mut().for_each(|d| *d = 1.0);
            total = known
                .iter()
                .zip(&num)
                .filter(|(k, _)| **k)
                .map(|(_, v)| *v)
                .reduce(f64::max);
        }
        Metric::Players | Metric::Playtime | Metric::Sessions | Metric::Session => {
            let cte = sessions_cte();
            let mut q = conn.prepare(&format!(
                "{cte} SELECT user_id, start, fin, over FROM ss WHERE start < ?5 AND fin > ?4"
            ))?;
            let rows = q.query_map(params![game_id, now, SERVER_FRESH_S, from, to], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, f64>(1)?,
                    r.get::<_, f64>(2)?,
                    r.get::<_, bool>(3)?,
                ))
            })?;
            let mut players: Vec<HashSet<i64>> = vec![HashSet::new(); n];
            let mut everyone: HashSet<i64> = HashSet::new();
            let mut playtime = vec![0.0f64; n];
            let (mut started, mut lengths, mut finished) =
                (vec![0.0f64; n], vec![0.0f64; n], vec![0.0f64; n]);
            for row in rows {
                let (user, start, fin, over) = row?;
                let (a, b) = (start.max(from as f64), fin.min(to as f64));
                if b > a {
                    everyone.insert(user);
                    let (Some(i), Some(j)) = (grid.index(a), grid.index((b - 1e-3).max(a))) else {
                        continue;
                    };
                    for k in i..=j {
                        let (s, e) = grid.bounds(k);
                        let part = b.min(e as f64) - a.max(s as f64);
                        if part > 0.0 {
                            players[k].insert(user);
                            playtime[k] += part;
                        }
                    }
                }
                if let Some(i) = grid.index(start) {
                    started[i] += 1.0;
                    if over {
                        lengths[i] += fin - start;
                        finished[i] += 1.0;
                    }
                }
            }
            let count: Vec<f64> = players.iter().map(|p| p.len() as f64).collect();
            match metric {
                Metric::Players => {
                    num = count;
                    den = vec![1.0; n];
                    total = Some(everyone.len() as f64);
                }
                Metric::Playtime => {
                    num = playtime;
                    den = count;
                    // Per player and day over days; per player over 24 hours.
                    let player_parts: f64 =
                        if grid.len() > 1 && grid.bounds(0).1 - grid.bounds(0).0 < 86000 {
                            everyone.len() as f64
                        } else {
                            den.iter().sum()
                        };
                    total = ratio(num.iter().sum(), player_parts);
                }
                Metric::Sessions => {
                    num = started;
                    den = vec![1.0; n];
                    total = None;
                }
                _ => {
                    num = lengths;
                    den = finished;
                    total = ratio(num.iter().sum(), den.iter().sum());
                }
            }
        }
        Metric::New => {
            let mut q = conn.prepare(
                "SELECT first_seen FROM live_player WHERE game_id = ?1 AND first_seen >= ?2 AND first_seen < ?3",
            )?;
            for t in q.query_map(params![game_id, from, to], |r| r.get::<_, f64>(0))? {
                if let Some(i) = grid.index(t?) {
                    num[i] += 1.0;
                }
            }
            den = vec![1.0; n];
            total = None;
        }
        Metric::Bounce => {
            let cte = sessions_cte();
            let mut q = conn.prepare(&format!(
                "{cte} SELECT p.first_seen, ss.fin - ss.start
                 FROM live_player p JOIN ss ON ss.user_id = p.user_id AND ss.start = p.first_seen
                 WHERE p.game_id = ?1 AND p.first_seen >= ?4 AND p.first_seen < ?5 AND ss.over"
            ))?;
            let rows = q.query_map(params![game_id, now, SERVER_FRESH_S, from, to], |r| {
                Ok((r.get::<_, f64>(0)?, r.get::<_, f64>(1)?))
            })?;
            for row in rows {
                let (t, length) = row?;
                if let Some(i) = grid.index(t) {
                    den[i] += 1.0;
                    if length < 60.0 {
                        num[i] += 1.0;
                    }
                }
            }
            total = ratio(num.iter().sum(), den.iter().sum());
        }
        Metric::D1 | Metric::D7 | Metric::D30 => {
            let days = metric.retention_days().unwrap_or(1);
            let mut cohort: Vec<(i64, usize)> = vec![];
            let mut q = conn.prepare(
                "SELECT user_id, first_seen FROM live_player WHERE game_id = ?1 AND first_seen >= ?2 AND first_seen < ?3",
            )?;
            for row in q.query_map(params![game_id, from, to], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
            })? {
                let (user, t) = row?;
                if let Some(i) = grid.index(t) {
                    cohort.push((user, i));
                }
            }
            // The local days each of them played, around the days that matter.
            let mut played: HashSet<(i64, i64)> = HashSet::new();
            let mut day_of: HashMap<i64, i64> = HashMap::new();
            let mut q = conn.prepare(
                "SELECT user_id, start FROM live_session WHERE game_id = ?1 AND start >= ?2 AND start < ?3",
            )?;
            let users: HashSet<i64> = cohort.iter().map(|c| c.0).collect();
            for row in q.query_map(
                params![game_id, from + (days - 1) * 86400, to + (days + 2) * 86400],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?)),
            )? {
                let (user, start) = row?;
                if !users.contains(&user) {
                    continue;
                }
                // Hourly cache of the local day (localtime is slow-ish).
                let hour = (start as i64).div_euclid(3600);
                let d = *day_of
                    .entry(hour)
                    .or_insert_with(|| day_start(start as i64));
                played.insert((user, d));
            }
            // A cohort counts once its day N is over.
            let back_day: Vec<(i64, bool)> = (0..n)
                .map(|i| {
                    let back = day_start(grid.starts[i] + days * 86400 + 43200);
                    let back_end = day_start(back + 86400 + 43200);
                    (back, back_end <= now)
                })
                .collect();
            for (user, i) in cohort {
                if !back_day[i].1 {
                    continue;
                }
                den[i] += 1.0;
                if played.contains(&(user, back_day[i].0)) {
                    num[i] += 1.0;
                }
            }
            for (i, k) in known.iter_mut().enumerate() {
                *k = *k && back_day[i].1;
            }
            total = ratio(num.iter().sum(), den.iter().sum());
        }
        Metric::Robux => {
            let mut q = conn.prepare(
                "SELECT t, value FROM live_event WHERE game_id = ?1 AND kind = 'robux' AND t >= ?2 AND t < ?3",
            )?;
            let rows = q.query_map(params![game_id, from, to], |r| {
                Ok((r.get::<_, f64>(0)?, r.get::<_, Option<f64>>(1)?))
            })?;
            for row in rows {
                let (t, value) = row?;
                if let Some(i) = grid.index(t) {
                    num[i] += value.unwrap_or(0.0);
                }
            }
            den = vec![1.0; n];
            total = None;
        }
        Metric::Event(name) | Metric::Earned(name) | Metric::Spent(name) => {
            let (kind, label) = match metric {
                Metric::Event(_) => ("event", None),
                Metric::Earned(_) => ("economy", Some("+")),
                _ => ("economy", Some("-")),
            };
            let mut q = conn.prepare(
                "SELECT t, value FROM live_event WHERE game_id = ?1 AND kind = ?2 AND name = ?3
                   AND (?4 IS NULL OR label = ?4) AND t >= ?5 AND t < ?6",
            )?;
            let rows = q.query_map(params![game_id, kind, name, label, from, to], |r| {
                Ok((r.get::<_, f64>(0)?, r.get::<_, Option<f64>>(1)?))
            })?;
            for row in rows {
                let (t, value) = row?;
                if let Some(i) = grid.index(t) {
                    num[i] += if kind == "event" {
                        1.0
                    } else {
                        value.unwrap_or(0.0)
                    };
                }
            }
            den = vec![1.0; n];
            total = None;
        }
        Metric::Funnel(name) => {
            let mut q = conn.prepare(
                "SELECT t, step, CASE WHEN kind = 'onboarding' THEN CAST(user_id AS TEXT)
                                     ELSE COALESCE(extra, CAST(user_id AS TEXT)) END
                 FROM live_event WHERE game_id = ?1 AND kind IN ('onboarding', 'funnel') AND name = ?2
                   AND t >= ?3 AND t < ?4",
            )?;
            let rows: Vec<(f64, i64, String)> = q
                .query_map(params![game_id, name, from, to], |r| {
                    Ok((
                        r.get::<_, f64>(0)?,
                        r.get::<_, Option<i64>>(1)?.unwrap_or(0),
                        r.get::<_, String>(2)?,
                    ))
                })?
                .collect::<Result<_, _>>()?;
            let first = rows.iter().map(|r| r.1).min().unwrap_or(1);
            let last = rows.iter().map(|r| r.1).max().unwrap_or(1);
            let mut starts: Vec<HashSet<&str>> = vec![HashSet::new(); n];
            let mut ends: Vec<HashSet<&str>> = vec![HashSet::new(); n];
            let (mut all_starts, mut all_ends) = (HashSet::new(), HashSet::new());
            for (t, step, id) in &rows {
                let Some(i) = grid.index(*t) else { continue };
                if *step == first {
                    starts[i].insert(id.as_str());
                    all_starts.insert(id.as_str());
                }
                if *step == last {
                    ends[i].insert(id.as_str());
                    all_ends.insert(id.as_str());
                }
            }
            if last == first {
                // One step only: nothing to convert.
                ends = vec![HashSet::new(); n];
                all_ends.clear();
            }
            num = ends.iter().map(|e| e.len() as f64).collect();
            den = starts.iter().map(|s| s.len() as f64).collect();
            total = ratio(all_ends.len() as f64, all_starts.len() as f64).map(|r| r.min(1.0));
        }
    }
    let rate = matches!(metric.unit(), Unit::Rate | Unit::Seconds);
    let buckets: Vec<Bucket> = (0..n)
        .map(|i| {
            let (start, end) = grid.bounds(i);
            let value = if !known[i] {
                None
            } else if rate {
                ratio(num[i], den[i]).map(|v| {
                    if matches!(metric, Metric::Funnel(_)) {
                        v.min(1.0)
                    } else {
                        v
                    }
                })
            } else {
                Some(num[i])
            };
            Bucket {
                start,
                end,
                value,
                num: num[i],
                den: den[i],
            }
        })
        .collect();
    if metric.summed() || *metric == Metric::Sessions {
        total = known
            .iter()
            .any(|k| *k)
            .then(|| buckets.iter().filter_map(|b| b.value).sum::<f64>());
    }
    if !known.iter().any(|k| *k) {
        total = None;
    }
    Ok((buckets, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (Connection, i64) {
        // SAFETY: every test of the crate that sets it sets the same value (UTC+1).
        unsafe { std::env::set_var("ROVIBE_TZ_OFFSET", "3600") };
        let conn = crate::db::open_in_memory().unwrap();
        conn.execute(
            "INSERT INTO game (slug, name, environment, folder_name, universe_id, created_at, updated_at)
             VALUES ('boat', 'Boat', 'env', 'Boat', 5, 0, 0)",
            [],
        )
        .unwrap();
        (conn, 1)
    }

    /// A batch with `events` from server `s`, sequence `n`, at `t`.
    fn batch(conn: &Connection, s: &str, n: i64, t: f64, players: i64, events: serde_json::Value) {
        let b = serde_json::json!({"v": 1, "s": s, "n": n, "t": t, "p": players, "e": events});
        crate::live::ingest(conn, 1, &b, "record", t as i64).unwrap();
    }

    const DAY: i64 = 86400;

    #[test]
    fn keys_round_trip() {
        for m in [
            Metric::Online,
            Metric::D30,
            Metric::Event("Boss".into()),
            Metric::Funnel("Shop".into()),
            Metric::Spent("Coins".into()),
        ] {
            assert_eq!(Metric::parse(&m.key()), Some(m.clone()));
        }
        assert_eq!(Range::parse("30d"), Some(Range::Month));
        assert!(!Range::Day.fits(&Metric::D7));
        assert!(Range::Day.fits(&Metric::Players));
    }

    #[test]
    fn daily_players_sessions_and_d30() {
        let (conn, g) = setup();
        let t0 = 100 * DAY - 3600; // local midnight (UTC+1)
        // Day 0: players 1 and 2 new; player 1 plays 10 min, player 2 30 s (bounce).
        batch(
            &conn,
            "a",
            1,
            (t0 + 3600) as f64,
            2,
            serde_json::json!([
                ["s", t0 + 3600, 1],
                ["e", t0 + 4200, 1, t0 + 3600],
                ["s", t0 + 3600, 2],
                ["e", t0 + 3630, 2, t0 + 3600],
            ]),
        );
        // Day 30: player 1 comes back.
        let t30 = t0 + 30 * DAY;
        batch(
            &conn,
            "b",
            1,
            (t30 + 3600) as f64,
            1,
            serde_json::json!([["s", t30 + 3600, 1], ["e", t30 + 3900, 1, t30 + 3600],]),
        );
        let now = t0 + 40 * DAY + 600;
        let c = chart(&conn, g, &Metric::D30, Range::Quarter, now).unwrap();
        let day0 = c.buckets.iter().find(|b| b.start == t0).unwrap();
        assert_eq!((day0.num, day0.den), (1.0, 2.0));
        assert_eq!(day0.value, Some(0.5));
        assert_eq!(c.total, Some(0.5));
        // Cohorts whose day 30 is not over have no value.
        assert!(c.buckets.iter().rev().take(30).all(|b| b.value.is_none()));

        let c = chart(&conn, g, &Metric::Players, Range::Quarter, now).unwrap();
        assert_eq!(
            c.buckets.iter().find(|b| b.start == t0).unwrap().value,
            Some(2.0)
        );
        assert_eq!(
            c.buckets.iter().find(|b| b.start == t30).unwrap().value,
            Some(1.0)
        );
        assert_eq!(c.total, Some(2.0));
        // Days before the first data have no value; days after it without players are 0.
        assert!(c.buckets.first().unwrap().value.is_none());
        assert_eq!(
            c.buckets
                .iter()
                .find(|b| b.start == t0 + DAY)
                .unwrap()
                .value,
            Some(0.0)
        );

        let c = chart(&conn, g, &Metric::Bounce, Range::Quarter, now).unwrap();
        assert_eq!(c.total, Some(0.5));
        let c = chart(&conn, g, &Metric::Sessions, Range::Quarter, now).unwrap();
        assert_eq!(c.total, Some(3.0));
        let c = chart(&conn, g, &Metric::Session, Range::Quarter, now).unwrap();
        assert_eq!(c.total, Some((600.0 + 30.0 + 300.0) / 3.0));
        // Playtime per player and day: (600 + 30 + 300) / 3 player-days.
        let c = chart(&conn, g, &Metric::Playtime, Range::Quarter, now).unwrap();
        assert_eq!(c.total, Some(310.0));
    }

    #[test]
    fn hourly_events_funnels_and_previous() {
        let (conn, g) = setup();
        let t0 = 200 * DAY - 3600;
        batch(
            &conn,
            "a",
            1,
            (t0 + 60) as f64,
            3,
            serde_json::json!([
                ["s", t0 + 60, 1],
                ["c", t0 + 100, 1, "Boss", 1],
                ["c", t0 + 4000, 1, "Boss", 1],
                ["f", t0 + 100, 1, "Shop", 1, "Opened", "x"],
                ["f", t0 + 110, 2, "Shop", 1, "Opened", "y"],
                ["f", t0 + 120, 1, "Shop", 2, "Bought", "x"],
                ["$", t0 + 130, 1, "+", "Coins", 50, 50, "Gameplay"],
            ]),
        );
        batch(&conn, "a", 2, (t0 + 3700) as f64, 3, serde_json::json!([]));
        let now = t0 + 2 * 3600 + 10;
        let c = chart(&conn, g, &Metric::Event("Boss".into()), Range::Day, now).unwrap();
        assert!(c.hourly);
        assert_eq!(c.buckets.len(), 24);
        assert_eq!(c.total, Some(2.0));
        let c = chart(&conn, g, &Metric::Funnel("Shop".into()), Range::Day, now).unwrap();
        assert_eq!(c.total, Some(0.5));
        let c = chart(&conn, g, &Metric::Earned("Coins".into()), Range::Week, now).unwrap();
        assert_eq!(c.total, Some(50.0));
        let c = chart(&conn, g, &Metric::Online, Range::Day, now).unwrap();
        assert_eq!(c.total, Some(3.0));
        assert_eq!(c.buckets.len(), 96);
        // Nothing before: no comparison.
        assert!(c.previous.is_empty());
        assert_eq!(c.change(), None);
        // Retention over 24 hours falls back to 7 days.
        let c = chart(&conn, g, &Metric::D1, Range::Day, now).unwrap();
        assert_eq!(c.range, Range::Week);
        assert_eq!(c.buckets.len(), 7);
    }
}

//! Studio and GPU locks (plan §6.1): one holder per resource, a FIFO queue, a lifetime renewed by the
//! holder, a hard cap renewals cannot pass, and an owner process whose death frees the lock.
//!
//! Everything here is plain SQL inside `BEGIN IMMEDIATE` transactions, so several `rovibe` processes
//! (CLI calls, one `rovibe mcp` per agent, the window) can race safely on the same database.
//! Time and process liveness are parameters, so the rules are tested without sleeping or spawning.
//! The effects of an expiry (closing Studio, freeing VRAM) are not run here: callers get the list of
//! reaped locks and act on it (see `studio` and the CLI's `lock reap`).

use std::fmt;
use std::str::FromStr;

use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::journal;
use crate::procs::ProcId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Resource {
    Studio,
    Gpu,
}

impl Resource {
    pub const ALL: [Resource; 2] = [Resource::Studio, Resource::Gpu];

    pub fn as_str(self) -> &'static str {
        match self {
            Resource::Studio => "studio",
            Resource::Gpu => "gpu",
        }
    }
}

impl fmt::Display for Resource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Resource {
    type Err = anyhow::Error;
    fn from_str(s: &str) -> anyhow::Result<Resource> {
        match s.trim().to_ascii_lowercase().as_str() {
            "studio" => Ok(Resource::Studio),
            "gpu" => Ok(Resource::Gpu),
            _ => anyhow::bail!("unknown resource « {s} » (studio or gpu)"),
        }
    }
}

/// Who asks: a label for people (`user`, `agent:3`, `agent:boat-ui`…) and the owner process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Holder {
    pub label: String,
    pub agent_id: Option<i64>,
    pub owner: ProcId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Lock {
    pub resource: Resource,
    pub holder_label: String,
    pub holder_agent: Option<i64>,
    pub game_id: Option<i64>,
    pub owner_pid: u32,
    pub owner_starttime: u64,
    pub acquired_at: i64,
    pub expires_at: i64,
    pub max_until: i64,
    pub timer_unit: Option<String>,
    /// Last time its agent used Studio (a Studio tool call), for the idle release.
    pub last_used_at: Option<i64>,
    /// Released after this many seconds without use (0: only the lifetime counts).
    pub idle_s: i64,
}

impl Lock {
    /// When it is released for lack of use, if it can be.
    pub fn idle_deadline(&self) -> Option<i64> {
        (self.idle_s > 0).then(|| self.last_used_at.unwrap_or(self.acquired_at) + self.idle_s)
    }

    /// The first moment it ends: lifetime, or idle release.
    pub fn deadline(&self) -> i64 {
        self.idle_deadline()
            .map_or(self.expires_at, |d| d.min(self.expires_at))
    }

    pub fn owner(&self) -> ProcId {
        ProcId {
            pid: self.owner_pid,
            starttime: self.owner_starttime,
        }
    }

    fn from_row(r: &Row) -> rusqlite::Result<Lock> {
        let res: String = r.get("resource")?;
        Ok(Lock {
            resource: res.parse().map_err(|_| {
                rusqlite::Error::InvalidColumnType(0, res.clone(), rusqlite::types::Type::Text)
            })?,
            holder_label: r.get("holder_label")?,
            holder_agent: r.get("holder_agent")?,
            game_id: r.get("game_id")?,
            owner_pid: r.get("owner_pid")?,
            owner_starttime: r.get::<_, i64>("owner_starttime")? as u64,
            acquired_at: r.get("acquired_at")?,
            expires_at: r.get("expires_at")?,
            max_until: r.get("max_until")?,
            timer_unit: r.get("timer_unit")?,
            last_used_at: r.get("last_used_at")?,
            idle_s: r.get("idle_s")?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Waiter {
    pub id: i64,
    pub resource: Resource,
    pub holder_label: String,
    pub holder_agent: Option<i64>,
    pub game_id: Option<i64>,
    pub owner_pid: u32,
    pub owner_starttime: u64,
    pub ttl_s: i64,
    pub enqueued_at: i64,
}

impl Waiter {
    fn owner(&self) -> ProcId {
        ProcId {
            pid: self.owner_pid,
            starttime: self.owner_starttime,
        }
    }

    fn from_row(r: &Row) -> rusqlite::Result<Waiter> {
        let res: String = r.get("resource")?;
        Ok(Waiter {
            id: r.get("id")?,
            resource: res.parse().map_err(|_| {
                rusqlite::Error::InvalidColumnType(0, res.clone(), rusqlite::types::Type::Text)
            })?,
            holder_label: r.get("holder_label")?,
            holder_agent: r.get("holder_agent")?,
            game_id: r.get("game_id")?,
            owner_pid: r.get::<_, Option<u32>>("owner_pid")?.unwrap_or(0),
            owner_starttime: r.get::<_, Option<i64>>("owner_starttime")?.unwrap_or(0) as u64,
            ttl_s: r.get("ttl_s")?,
            enqueued_at: r.get("enqueued_at")?,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReapReason {
    /// The lifetime ran out without a renewal.
    Expired,
    /// The hard cap (`max_until`) was reached.
    HardCap,
    /// The owner process is gone (agent session ended, terminal closed…).
    OwnerDead,
    /// Its agent stopped using Studio for `idle_s` seconds.
    Idle,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reaped {
    pub lock: Lock,
    pub reason: ReapReason,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Acquire {
    Acquired {
        lock: Lock,
    },
    /// The caller already held it; nothing changed (use `renew` to extend).
    AlreadyHeld {
        lock: Lock,
    },
    /// Someone else holds it, or is ahead in the queue. `position` starts at 1.
    Queued {
        position: usize,
        held_by: Option<Lock>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub locks: Vec<Lock>,
    pub queue: Vec<Waiter>,
}

/// The request of one acquisition attempt.
#[derive(Debug, Clone)]
pub struct Request<'a> {
    pub resource: Resource,
    pub holder: &'a Holder,
    pub game_id: Option<i64>,
    pub ttl_s: i64,
    pub max_hold_s: i64,
    /// Release after this many seconds without use (0: never; see `touch`).
    pub idle_s: i64,
}

/// Runs `f` in a `BEGIN IMMEDIATE` transaction (the write lock is taken up front, so two
/// processes never both read "free" and both insert).
fn immediate<T>(
    conn: &Connection,
    f: impl FnOnce(&Connection) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    conn.execute_batch("BEGIN IMMEDIATE")?;
    match f(conn) {
        Ok(v) => {
            conn.execute_batch("COMMIT")?;
            Ok(v)
        }
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

pub fn get(conn: &Connection, res: Resource) -> anyhow::Result<Option<Lock>> {
    Ok(conn
        .query_row(
            "SELECT * FROM lock WHERE resource = ?1",
            [res.as_str()],
            Lock::from_row,
        )
        .optional()?)
}

fn queue_of(conn: &Connection, res: Resource) -> anyhow::Result<Vec<Waiter>> {
    let mut st = conn.prepare("SELECT * FROM lock_queue WHERE resource = ?1 ORDER BY id")?;
    let rows = st.query_map([res.as_str()], Waiter::from_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn status(conn: &Connection) -> anyhow::Result<Status> {
    let mut locks = Vec::new();
    let mut queue = Vec::new();
    for r in Resource::ALL {
        locks.extend(get(conn, r)?);
        queue.extend(queue_of(conn, r)?);
    }
    Ok(Status { locks, queue })
}

fn actor(label: &str) -> String {
    if label == "user" || label.starts_with("agent:") {
        label.to_string()
    } else {
        format!("agent:{label}")
    }
}

/// Frees every lock that expired, hit its cap or lost its owner, and drops dead waiters.
/// Returns the freed locks so the caller can run the expiry effects.
pub fn reap(
    conn: &Connection,
    now: i64,
    alive: &dyn Fn(ProcId) -> bool,
) -> anyhow::Result<Vec<Reaped>> {
    immediate(conn, |c| reap_in(c, now, alive))
}

fn reap_in(
    conn: &Connection,
    now: i64,
    alive: &dyn Fn(ProcId) -> bool,
) -> anyhow::Result<Vec<Reaped>> {
    let mut out = Vec::new();
    for r in Resource::ALL {
        if let Some(l) = get(conn, r)? {
            let reason = if now >= l.max_until {
                Some(ReapReason::HardCap)
            } else if now >= l.expires_at {
                Some(ReapReason::Expired)
            } else if l.idle_deadline().is_some_and(|d| now >= d) {
                Some(ReapReason::Idle)
            } else if !alive(l.owner()) {
                Some(ReapReason::OwnerDead)
            } else {
                None
            };
            if let Some(reason) = reason {
                conn.execute("DELETE FROM lock WHERE resource = ?1", [r.as_str()])?;
                journal::log(
                    conn,
                    "system",
                    l.game_id,
                    "lock.reaped",
                    &serde_json::json!({
                        "resource": r, "holder": l.holder_label, "reason": reason,
                        "held_s": now - l.acquired_at,
                    }),
                )?;
                out.push(Reaped { lock: l, reason });
            }
        }
        for w in queue_of(conn, r)? {
            if !alive(w.owner()) {
                conn.execute("DELETE FROM lock_queue WHERE id = ?1", [w.id])?;
            }
        }
    }
    Ok(out)
}

/// One non-blocking attempt. Reaps first (returned alongside), then takes the lock if it is free and
/// the caller is first in line, otherwise (re)joins the queue. Waiting is the caller's loop.
pub fn try_acquire(
    conn: &Connection,
    req: &Request,
    now: i64,
    alive: &dyn Fn(ProcId) -> bool,
) -> anyhow::Result<(Acquire, Vec<Reaped>)> {
    anyhow::ensure!(req.ttl_s > 0, "the lifetime must be positive");
    immediate(conn, |c| {
        let reaped = reap_in(c, now, alive)?;
        let res = req.resource;
        let me = req.holder.owner;
        if let Some(l) = get(c, res)? {
            if l.owner() == me {
                return Ok((Acquire::AlreadyHeld { lock: l }, reaped));
            }
        }
        let held = get(c, res)?;
        let queue = queue_of(c, res)?;
        let mine = queue.iter().position(|w| w.owner() == me);
        let first_in_line = queue.is_empty() || mine == Some(0);
        if held.is_none() && first_in_line {
            let max_until = now + req.max_hold_s.max(1);
            let lock = Lock {
                resource: res,
                holder_label: req.holder.label.clone(),
                holder_agent: req.holder.agent_id,
                game_id: req.game_id,
                owner_pid: me.pid,
                owner_starttime: me.starttime,
                acquired_at: now,
                expires_at: (now + req.ttl_s).min(max_until),
                max_until,
                timer_unit: None,
                last_used_at: Some(now),
                idle_s: req.idle_s.max(0),
            };
            c.execute(
                "INSERT INTO lock (resource, holder_agent, holder_label, game_id, owner_pid, owner_starttime,
                                   acquired_at, expires_at, max_until, last_used_at, idle_s)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    res.as_str(),
                    lock.holder_agent,
                    lock.holder_label,
                    lock.game_id,
                    lock.owner_pid,
                    lock.owner_starttime as i64,
                    lock.acquired_at,
                    lock.expires_at,
                    lock.max_until,
                    lock.last_used_at,
                    lock.idle_s
                ],
            )?;
            if let Some(i) = mine {
                c.execute("DELETE FROM lock_queue WHERE id = ?1", [queue[i].id])?;
            }
            journal::log(
                c,
                &actor(&lock.holder_label),
                lock.game_id,
                "lock.acquired",
                &serde_json::json!({ "resource": res, "ttl_s": req.ttl_s, "max_until": max_until, "idle_s": lock.idle_s }),
            )?;
            return Ok((Acquire::Acquired { lock }, reaped));
        }
        let position = match mine {
            Some(i) => i + 1,
            None => {
                c.execute(
                    "INSERT INTO lock_queue (resource, holder_label, holder_agent, game_id, owner_pid,
                                             owner_starttime, ttl_s, enqueued_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    params![
                        res.as_str(),
                        req.holder.label,
                        req.holder.agent_id,
                        req.game_id,
                        me.pid,
                        me.starttime as i64,
                        req.ttl_s,
                        now
                    ],
                )?;
                journal::log(
                    c,
                    &actor(&req.holder.label),
                    req.game_id,
                    "lock.queued",
                    &serde_json::json!({ "resource": res, "position": queue.len() + 1 }),
                )?;
                queue.len() + 1
            }
        };
        Ok((
            Acquire::Queued {
                position,
                held_by: held,
            },
            reaped,
        ))
    })
}

/// Leaves the queue (used when `--wait` runs out). No error if the caller was not queued.
pub fn leave_queue(conn: &Connection, res: Resource, owner: ProcId) -> anyhow::Result<bool> {
    let n = conn.execute(
        "DELETE FROM lock_queue WHERE resource = ?1 AND owner_pid = ?2 AND owner_starttime = ?3",
        params![res.as_str(), owner.pid, owner.starttime as i64],
    )?;
    Ok(n > 0)
}

/// Extends the holder's lock to `now + ttl_s`, never past its hard cap.
pub fn renew(
    conn: &Connection,
    res: Resource,
    owner: ProcId,
    ttl_s: i64,
    now: i64,
) -> anyhow::Result<Lock> {
    anyhow::ensure!(ttl_s > 0, "the lifetime must be positive");
    immediate(conn, |c| {
        let Some(mut l) = get(c, res)? else {
            anyhow::bail!("the {res} lock is not held");
        };
        anyhow::ensure!(
            l.owner() == owner,
            "the {res} lock is held by {} — only its holder can renew it",
            l.holder_label
        );
        anyhow::ensure!(
            now < l.max_until && now < l.expires_at,
            "the {res} lock has already expired"
        );
        l.expires_at = (now + ttl_s).min(l.max_until);
        l.last_used_at = Some(now);
        c.execute(
            "UPDATE lock SET expires_at = ?2, last_used_at = ?3 WHERE resource = ?1",
            params![res.as_str(), l.expires_at, now],
        )?;
        journal::log(
            c,
            &actor(&l.holder_label),
            l.game_id,
            "lock.renewed",
            &serde_json::json!({ "resource": res, "expires_at": l.expires_at, "capped": l.expires_at == l.max_until }),
        )?;
        Ok(l)
    })
}

/// Releases the caller's lock. `owner = None` is a forced release (`lock break`, user only).
pub fn release(
    conn: &Connection,
    res: Resource,
    owner: Option<ProcId>,
    actor_label: &str,
) -> anyhow::Result<Lock> {
    immediate(conn, |c| {
        let Some(l) = get(c, res)? else {
            anyhow::bail!("the {res} lock is not held");
        };
        if let Some(o) = owner {
            anyhow::ensure!(
                l.owner() == o,
                "the {res} lock is held by {} — only its holder can release it (the user can break it)",
                l.holder_label
            );
        }
        c.execute("DELETE FROM lock WHERE resource = ?1", [res.as_str()])?;
        journal::log(
            c,
            &actor(actor_label),
            l.game_id,
            if owner.is_some() {
                "lock.released"
            } else {
                "lock.broken"
            },
            &serde_json::json!({ "resource": res, "holder": l.holder_label, "held_s": crate::util::now() - l.acquired_at }),
        )?;
        Ok(l)
    })
}

/// Records the transient timer that will reap this lock, so a renewal or release can cancel it.
pub fn set_timer_unit(conn: &Connection, res: Resource, unit: Option<&str>) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE lock SET timer_unit = ?2 WHERE resource = ?1",
        params![res.as_str(), unit],
    )?;
    Ok(())
}

/// Arms (or re-arms after a renewal) the systemd timer that reaps `lock` at its deadline.
/// Returns the unit name, or `None` when timers are unavailable (reaping then happens on the next call).
pub fn arm_timer(
    conn: &Connection,
    lock: &Lock,
    now: i64,
    rovibe: &std::path::Path,
) -> anyhow::Result<Option<String>> {
    disarm_timer(lock);
    if !crate::timers::enabled() {
        set_timer_unit(conn, lock.resource, None)?;
        return Ok(None);
    }
    let name = format!("rovibe-lock-{}-{}-{}", lock.resource, lock.owner_pid, now);
    let unit = crate::timers::schedule(
        &name,
        (lock.deadline() - now).max(0) + 1,
        rovibe,
        &["lock", "reap"],
    )?;
    set_timer_unit(conn, lock.resource, Some(&unit))?;
    Ok(Some(unit))
}

pub fn disarm_timer(lock: &Lock) {
    if let Some(u) = &lock.timer_unit {
        crate::timers::cancel(u);
    }
}

/// Seconds-from-now of the earliest deadline among held locks (for the window's own wake-up).
pub fn next_deadline(conn: &Connection) -> anyhow::Result<Option<i64>> {
    Ok(status(conn)?.locks.iter().map(Lock::deadline).min())
}

/// The agent used Studio (`at`: when; later while a call runs): its studio lock, if it holds it, counts
/// as idle from then. Returns whether it held it.
pub fn touch(conn: &Connection, agent_id: i64, at: i64) -> anyhow::Result<bool> {
    Ok(conn.execute(
        "UPDATE lock SET last_used_at = ?2 WHERE resource = 'studio' AND holder_agent = ?1",
        params![agent_id, at],
    )? > 0)
}

/// Whether a tool call (Claude Code's `tool_name`) uses Roblox Studio: a tool of an MCP server whose
/// name mentions Studio (`mcp__roblox-studio__run_code`), or RoVibe's own `studio_*` tools.
pub fn is_studio_tool(tool: &str) -> bool {
    let Some(rest) = tool.strip_prefix("mcp__") else {
        return false;
    };
    let (server, name) = rest.split_once("__").unwrap_or((rest, ""));
    server.to_ascii_lowercase().contains("studio")
        || (server == "rovibe" && (name.starts_with("studio_") || name == "lock_renew"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use std::cell::RefCell;
    use std::collections::HashSet;

    fn holder(label: &str, pid: u32) -> Holder {
        Holder {
            label: label.into(),
            agent_id: None,
            owner: ProcId { pid, starttime: 7 },
        }
    }

    fn req<'a>(h: &'a Holder, res: Resource) -> Request<'a> {
        Request {
            resource: res,
            holder: h,
            game_id: None,
            ttl_s: 600,
            max_hold_s: 3600,
            idle_s: 0,
        }
    }

    struct World {
        dead: RefCell<HashSet<u32>>,
    }
    impl World {
        fn new() -> Self {
            World {
                dead: RefCell::new(HashSet::new()),
            }
        }
        fn alive(&self) -> impl Fn(ProcId) -> bool + '_ {
            move |p| !self.dead.borrow().contains(&p.pid)
        }
    }

    #[test]
    fn unused_studio_lock_is_released() {
        let c = db::open_in_memory().unwrap();
        let w = World::new();
        c.execute("INSERT INTO agent (id, name) VALUES (5, 'a')", [])
            .unwrap();
        let mut a = holder("agent:a", 1);
        a.agent_id = Some(5);
        let mut rq = req(&a, Resource::Studio);
        rq.ttl_s = 900;
        rq.idle_s = 300;
        try_acquire(&c, &rq, 1000, &w.alive()).unwrap();
        let l = get(&c, Resource::Studio).unwrap().unwrap();
        assert_eq!((l.idle_deadline(), l.deadline()), (Some(1300), 1300));
        assert_eq!(next_deadline(&c).unwrap(), Some(1300));
        // Using Studio pushes it back; another agent's use does not.
        assert!(touch(&c, 5, 1200).unwrap());
        assert!(!touch(&c, 6, 1250).unwrap());
        assert!(reap(&c, 1300, &w.alive()).unwrap().is_empty());
        // Still capped by the lifetime.
        assert!(touch(&c, 5, 1800).unwrap());
        assert_eq!(get(&c, Resource::Studio).unwrap().unwrap().deadline(), 1900);
        assert!(touch(&c, 5, 1250).unwrap());
        let r = reap(&c, 1550, &w.alive()).unwrap();
        assert_eq!(r[0].reason, ReapReason::Idle);
        assert!(get(&c, Resource::Studio).unwrap().is_none());
        // idle_s 0: only the lifetime counts.
        rq.idle_s = 0;
        try_acquire(&c, &rq, 2000, &w.alive()).unwrap();
        assert!(reap(&c, 2800, &w.alive()).unwrap().is_empty());
        assert!(is_studio_tool("mcp__roblox-studio__run_code"));
        assert!(is_studio_tool("mcp__rovibe__studio_switch"));
        assert!(!is_studio_tool("mcp__rovibe__assets_search"));
        assert!(!is_studio_tool("Bash"));
    }

    #[test]
    fn fifo_queue_and_release() {
        let c = db::open_in_memory().unwrap();
        let w = World::new();
        let (a, b, d) = (
            holder("agent:a", 1),
            holder("agent:b", 2),
            holder("agent:d", 3),
        );
        let (r, _) = try_acquire(&c, &req(&a, Resource::Studio), 100, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::Acquired { .. }));
        let (r, _) = try_acquire(&c, &req(&a, Resource::Studio), 101, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::AlreadyHeld { .. }));
        let (r, _) = try_acquire(&c, &req(&b, Resource::Studio), 102, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::Queued { position: 1, .. }));
        let (r, _) = try_acquire(&c, &req(&d, Resource::Studio), 103, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::Queued { position: 2, .. }));
        // Polling again keeps the same place.
        let (r, _) = try_acquire(&c, &req(&d, Resource::Studio), 104, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::Queued { position: 2, .. }));
        // The GPU is independent.
        let (r, _) = try_acquire(&c, &req(&d, Resource::Gpu), 104, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::Acquired { .. }));

        // Only the holder releases.
        assert!(release(&c, Resource::Studio, Some(b.owner), "agent:b").is_err());
        release(&c, Resource::Studio, Some(a.owner), "agent:a").unwrap();
        // d asks first after the release, but b is first in line.
        let (r, _) = try_acquire(&c, &req(&d, Resource::Studio), 105, &w.alive()).unwrap();
        assert!(matches!(
            r,
            Acquire::Queued {
                position: 2,
                held_by: None
            }
        ));
        let (r, _) = try_acquire(&c, &req(&b, Resource::Studio), 106, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::Acquired { .. }));
        let (r, _) = try_acquire(&c, &req(&d, Resource::Studio), 107, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::Queued { position: 1, .. }));
        let s = status(&c).unwrap();
        assert_eq!(s.locks.len(), 2);
        assert_eq!(s.queue.len(), 1);
    }

    #[test]
    fn expiry_hard_cap_and_renewal() {
        let c = db::open_in_memory().unwrap();
        let w = World::new();
        let a = holder("agent:a", 1);
        let mut rq = req(&a, Resource::Studio);
        rq.ttl_s = 900;
        rq.max_hold_s = 1800;
        let (Acquire::Acquired { lock }, _) = try_acquire(&c, &rq, 0, &w.alive()).unwrap() else {
            panic!()
        };
        assert_eq!((lock.expires_at, lock.max_until), (900, 1800));
        // Renewals move the deadline but never past the cap.
        assert_eq!(
            renew(&c, Resource::Studio, a.owner, 900, 800)
                .unwrap()
                .expires_at,
            1700
        );
        assert_eq!(
            renew(&c, Resource::Studio, a.owner, 900, 1600)
                .unwrap()
                .expires_at,
            1800
        );
        assert!(reap(&c, 1799, &w.alive()).unwrap().is_empty());
        let r = reap(&c, 1800, &w.alive()).unwrap();
        assert_eq!(r[0].reason, ReapReason::HardCap);
        assert!(get(&c, Resource::Studio).unwrap().is_none());

        // Plain expiry.
        try_acquire(&c, &rq, 2000, &w.alive()).unwrap();
        assert_eq!(
            reap(&c, 2900, &w.alive()).unwrap()[0].reason,
            ReapReason::Expired
        );
        // Renewing an expired lock fails.
        try_acquire(&c, &rq, 3000, &w.alive()).unwrap();
        assert!(renew(&c, Resource::Studio, a.owner, 60, 3900).is_err());
    }

    #[test]
    fn dead_owner_frees_the_lock_and_dead_waiters_leave() {
        let c = db::open_in_memory().unwrap();
        let w = World::new();
        let (a, b, d) = (
            holder("agent:a", 1),
            holder("agent:b", 2),
            holder("agent:d", 3),
        );
        try_acquire(&c, &req(&a, Resource::Studio), 0, &w.alive()).unwrap();
        try_acquire(&c, &req(&b, Resource::Studio), 1, &w.alive()).unwrap();
        try_acquire(&c, &req(&d, Resource::Studio), 2, &w.alive()).unwrap();
        w.dead.borrow_mut().insert(1);
        w.dead.borrow_mut().insert(2);
        // d's next poll reaps a (dead holder) and b (dead waiter) and gets the lock at once.
        let (r, reaped) = try_acquire(&c, &req(&d, Resource::Studio), 3, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::Acquired { .. }));
        assert_eq!(reaped.len(), 1);
        assert_eq!(reaped[0].reason, ReapReason::OwnerDead);
        assert_eq!(reaped[0].lock.holder_label, "agent:a");
        assert!(status(&c).unwrap().queue.is_empty());
    }

    #[test]
    fn same_pid_with_another_start_time_is_another_owner() {
        let c = db::open_in_memory().unwrap();
        let w = World::new();
        let a = holder("agent:a", 1);
        try_acquire(&c, &req(&a, Resource::Gpu), 0, &w.alive()).unwrap();
        let reused = Holder {
            owner: ProcId {
                pid: 1,
                starttime: 8,
            },
            ..a.clone()
        };
        assert!(release(&c, Resource::Gpu, Some(reused.owner), "agent:a").is_err());
        assert!(renew(&c, Resource::Gpu, reused.owner, 60, 1).is_err());
        let (r, _) = try_acquire(&c, &req(&reused, Resource::Gpu), 1, &w.alive()).unwrap();
        assert!(matches!(r, Acquire::Queued { .. }));
    }

    #[test]
    fn break_and_journal() {
        let c = db::open_in_memory().unwrap();
        let w = World::new();
        let a = holder("agent:a", 1);
        try_acquire(&c, &req(&a, Resource::Studio), 0, &w.alive()).unwrap();
        release(&c, Resource::Studio, None, "user").unwrap();
        assert!(get(&c, Resource::Studio).unwrap().is_none());
        let actions: Vec<String> = journal::recent(&c, None, 0, 10)
            .unwrap()
            .into_iter()
            .map(|e| e.action)
            .collect();
        assert!(actions.contains(&"lock.acquired".to_string()));
        assert!(actions.contains(&"lock.broken".to_string()));
    }

    #[test]
    fn resource_parsing() {
        assert_eq!("Studio".parse::<Resource>().unwrap(), Resource::Studio);
        assert!("printer".parse::<Resource>().is_err());
    }
}

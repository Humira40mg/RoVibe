//! Operations shared by the CLI, the MCP server and the window: locks with waiting, timers and expiry
//! effects; `studio switch`; the end of a Studio session (save, backup, size check).
//!
//! The context is behind a `Mutex` and is never held across an `.await`, so a waiting agent does not
//! block the other tools of its own MCP server.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use rovibe_core::locks::{self, Acquire, Holder, ReapReason, Reaped, Resource};
use rovibe_core::procs::{self, ProcId};
use rovibe_core::{Ctx, games, journal, util, worlds};
use serde::Serialize;

use crate::studio_client::{StudioInstance, StudioMcp};

fn lock_ctx(ctx: &Mutex<Ctx>) -> anyhow::Result<std::sync::MutexGuard<'_, Ctx>> {
    ctx.lock()
        .map_err(|_| anyhow::anyhow!("internal lock poisoned"))
}

fn alive(p: ProcId) -> bool {
    p.is_alive()
}

/// The `rovibe` binary that systemd timers run: next to the current executable.
pub fn rovibe_bin() -> PathBuf {
    let me = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("rovibe"));
    if me.file_name().and_then(|n| n.to_str()) == Some("rovibe") {
        return me;
    }
    me.with_file_name("rovibe")
}

pub struct AcquireArgs {
    pub resource: Resource,
    pub holder: Holder,
    pub game: Option<String>,
    pub ttl_s: Option<i64>,
    /// How long to wait in the queue; zero = one attempt (the caller then leaves the queue).
    pub wait: Duration,
}

/// Takes a lock, waiting in the FIFO queue up to `wait`. Arms the expiry timer on success.
pub async fn acquire(ctx: &Mutex<Ctx>, a: AcquireArgs) -> anyhow::Result<Acquire> {
    let (game_id, ttl_s, max_hold_s, idle_s) = {
        let c = lock_ctx(ctx)?;
        let game_id = match &a.game {
            Some(k) => Some(games::get(&c.db, k)?.id),
            None => None,
        };
        // Released when unused only for agents whose Studio calls RoVibe sees (Claude Code hooks).
        let watched = a.resource == Resource::Studio
            && a.holder.agent_id.is_some_and(|id| {
                rovibe_core::agents::get(&c.db, id)
                    .is_ok_and(|ag| rovibe_core::agents::has_hooks(&ag.backend))
            });
        (
            game_id,
            a.ttl_s.unwrap_or(c.config.locks.default_ttl_min * 60),
            c.config.locks.max_hold_min * 60,
            if watched {
                c.config.locks.studio_idle_min.max(0) * 60
            } else {
                0
            },
        )
    };
    let started = Instant::now();
    let mut pause = Duration::from_millis(500);
    loop {
        let (outcome, reaped) = {
            let c = lock_ctx(ctx)?;
            let req = locks::Request {
                resource: a.resource,
                holder: &a.holder,
                game_id,
                ttl_s,
                max_hold_s,
                idle_s,
                // Read again at each attempt: raising it lets the waiters in.
                holders: c.lock_holders(a.resource),
            };
            locks::try_acquire(&c.db, &req, util::now(), &alive)?
        };
        run_effects(ctx, &reaped).await;
        match outcome {
            Acquire::Acquired { mut lock } => {
                let c = lock_ctx(ctx)?;
                match locks::arm_timer(&c.db, &lock, util::now(), &rovibe_bin()) {
                    Ok(u) => lock.timer_unit = u,
                    Err(e) => journal::log(
                        &c.db,
                        "system",
                        lock.game_id,
                        "lock.timer_failed",
                        &serde_json::json!({ "error": e.to_string() }),
                    )?,
                }
                return Ok(Acquire::Acquired { lock });
            }
            Acquire::AlreadyHeld { .. } => return Ok(outcome),
            Acquire::Queued { .. } => {
                if started.elapsed() >= a.wait {
                    let c = lock_ctx(ctx)?;
                    locks::leave_queue(&c.db, a.resource, a.holder.owner)?;
                    return Ok(outcome);
                }
                let left = a.wait.saturating_sub(started.elapsed());
                tokio::time::sleep(pause.min(left)).await;
                pause = (pause * 2).min(Duration::from_secs(5));
            }
        }
    }
}

pub fn renew(
    ctx: &Mutex<Ctx>,
    res: Resource,
    owner: ProcId,
    ttl_s: Option<i64>,
) -> anyhow::Result<locks::Lock> {
    let c = lock_ctx(ctx)?;
    let ttl = ttl_s.unwrap_or(c.config.locks.default_ttl_min * 60);
    let now = util::now();
    let mut l = locks::renew(&c.db, res, owner, ttl, now)?;
    if let Ok(u) = locks::arm_timer(&c.db, &l, now, &rovibe_bin()) {
        l.timer_unit = u;
    }
    Ok(l)
}

#[derive(Debug, Serialize)]
pub struct Released {
    pub lock: locks::Lock,
    /// Present when the released lock was `studio` and a world session was open.
    pub session_end: Option<SessionEnd>,
}

/// Releases the caller's lock, or another holder's when the user breaks it. Ending a `studio` lock ends
/// that holder's Studio session: save, backup of the world, size check. Studio itself stays open.
pub async fn release(
    ctx: &Mutex<Ctx>,
    res: Resource,
    who: locks::Release,
    actor: &str,
) -> anyhow::Result<Released> {
    let lock = {
        let c = lock_ctx(ctx)?;
        locks::release(&c.db, res, who, actor)?
    };
    locks::disarm_timer(&lock);
    if res == Resource::Gpu && matches!(who, locks::Release::Break(_)) {
        // Broken by the user: the holder's GPU-heavy servers are stopped, as on expiry.
        let c = lock_ctx(ctx)?;
        let stopped = rovibe_core::servers::free_vram(&c.db, Some(lock.owner()), util::now())?;
        journal::log(
            &c.db,
            actor,
            lock.game_id,
            "gpu.freed",
            &serde_json::json!({ "stopped": stopped.iter().map(|i| i.server.clone()).collect::<Vec<_>>() }),
        )?;
    }
    let session_end = if res == Resource::Studio {
        end_session(ctx, Some(lock.owner()), "released")
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    Ok(Released { lock, session_end })
}

/// Reaps expired or orphaned locks and runs their effects (`rovibe lock reap`, run by the timers).
pub async fn reap(ctx: &Mutex<Ctx>) -> anyhow::Result<Vec<Reaped>> {
    let reaped = {
        let c = lock_ctx(ctx)?;
        locks::reap(&c.db, util::now(), &alive)?
    };
    run_effects(ctx, &reaped).await;
    // A timer that fired at an idle deadline the agent pushed back (it used Studio since): wake again
    // at the new one.
    if let Ok(c) = lock_ctx(ctx) {
        let now = util::now();
        for l in locks::status(&c.db)?.locks {
            if l.idle_s > 0 && l.deadline() > now {
                let _ = locks::arm_timer(&c.db, &l, now, &rovibe_bin());
            }
        }
    }
    Ok(reaped)
}

/// Effects of locks freed by expiry, hard cap or a dead owner.
/// `studio`: end the session (save + backup), then close Studio — unless the save needs the user,
/// in which case Studio is left open so no work is lost. `gpu`: stop the GPU-heavy servers that the
/// holder's RoVibe gateways started.
pub async fn run_effects(ctx: &Mutex<Ctx>, reaped: &[Reaped]) {
    for r in reaped {
        locks::disarm_timer(&r.lock);
        match r.lock.resource {
            Resource::Studio if r.reason == ReapReason::Idle => {
                // Unused: freed for the next agent like a release (save + backup); Studio stays open.
                let end = end_session(ctx, Some(r.lock.owner()), "idle").await;
                if let Ok(c) = lock_ctx(ctx) {
                    let _ = journal::log(
                        &c.db,
                        "system",
                        r.lock.game_id,
                        "studio.idle_release",
                        &serde_json::json!({
                            "holder": r.lock.holder_label,
                            "idle_s": r.lock.idle_s,
                            "saved": end.as_ref().ok().and_then(|e| e.as_ref()).map(|e| e.saves.iter().all(|s| s.ok)),
                        }),
                    );
                }
            }
            Resource::Studio if !other_studio_holders(ctx, r.lock.owner()).is_empty() => {
                // Others hold Studio too and work in it: only this holder's place is saved; Studio
                // stays open for them.
                let end = end_session(ctx, Some(r.lock.owner()), reason_str(r.reason)).await;
                if let Ok(c) = lock_ctx(ctx) {
                    let _ = journal::log(
                        &c.db,
                        "system",
                        r.lock.game_id,
                        "studio.expiry",
                        &serde_json::json!({
                            "closed_processes": 0,
                            "why": "other holders use Studio; left open",
                            "saved": end.as_ref().ok().and_then(|e| e.as_ref()).map(|e| e.saves.iter().all(|s| s.ok)),
                        }),
                    );
                }
            }
            Resource::Studio => {
                // Never close Studio without a successful save of everything open in it.
                let (saved_ok, error) =
                    match end_session(ctx, Some(r.lock.owner()), reason_str(r.reason)).await {
                        Ok(Some(e)) => (
                            e.saves.iter().all(|s| s.ok)
                                && (!e.saves.is_empty() || studio_pids(ctx).is_empty()),
                            None,
                        ),
                        Ok(None) => match studio_mcp(ctx).await {
                            Ok(m) => {
                                let s = save_all(ctx, &m, !studio_pids(ctx).is_empty(), None).await;
                                m.close().await;
                                match s {
                                    Ok(s) => (s.iter().all(|x| x.ok), None),
                                    Err(e) => (false, Some(e.to_string())),
                                }
                            }
                            // No Studio MCP: safe only if no Studio is running.
                            Err(e) => (studio_pids(ctx).is_empty(), Some(e.to_string())),
                        },
                        Err(e) => (false, Some(e.to_string())),
                    };
                let detail = if saved_ok {
                    let running = studio_pids(ctx).len();
                    let killed = close_studio(ctx).await;
                    serde_json::json!({ "closed_processes": running, "sigkill": killed })
                } else {
                    serde_json::json!({ "closed_processes": 0,
                                        "why": "Studio could not be saved; left open so nothing is lost",
                                        "error": error })
                };
                if let Ok(c) = lock_ctx(ctx) {
                    let _ = journal::log(&c.db, "system", r.lock.game_id, "studio.expiry", &detail);
                }
            }
            Resource::Gpu => {
                if let Ok(c) = lock_ctx(ctx) {
                    // Stop the GPU-heavy servers the gateways of that session started.
                    let stopped =
                        rovibe_core::servers::free_vram(&c.db, Some(r.lock.owner()), util::now());
                    let _ = journal::log(
                        &c.db,
                        "system",
                        r.lock.game_id,
                        "gpu.expiry",
                        &match stopped {
                            Ok(s) => serde_json::json!({
                                "reason": reason_str(r.reason),
                                "stopped": s.iter().map(|i| i.server.clone()).collect::<Vec<_>>(),
                            }),
                            Err(e) => {
                                serde_json::json!({ "reason": reason_str(r.reason), "error": e.to_string() })
                            }
                        },
                    );
                }
            }
        }
    }
}

fn reason_str(r: ReapReason) -> &'static str {
    match r {
        ReapReason::Expired => "expired",
        ReapReason::HardCap => "hard_cap",
        ReapReason::OwnerDead => "owner_dead",
        ReapReason::Idle => "idle",
    }
}

// ---------------------------------------------------------------------------------------------
// Studio
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    World,
    Scratch,
    Cloud,
}

#[derive(Debug, Serialize)]
pub struct Switched {
    pub studio_id: String,
    pub kind: Target,
    pub file: Option<PathBuf>,
    /// The target was already open: nothing was closed or launched.
    pub reused: bool,
    pub name: String,
    /// What the agent must know about this session (cloud place; code put into the world).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Said to whoever opens the cloud place in Studio.
pub const CLOUD_WARNING: &str = "This is the place ON ROBLOX, not the game's source: every upload \
(publish_saved, the user's Publish) is built from the world file and the code folder, which the other agents work \
on. Use this session only for Open Cloud calls (open_cloud_invoke: asset uploads, badges…), image uploads, reading \
and play tests. RoVibe refuses here anything that changes the place (Luau in Edit, insert_asset, multi_edit, \
generate_*, save_place…) and never saves it, so the user's Publish stays a single click. Then studio_switch to the \
world and put the assets there; change scripts in the code folder.";

#[derive(Debug, Serialize)]
pub struct SaveReport {
    pub studio_id: String,
    pub name: String,
    pub status: String,
    pub message: Option<String>,
    pub ok: bool,
}

#[derive(Debug, Serialize)]
pub struct SessionEnd {
    pub saves: Vec<SaveReport>,
    pub backup: Option<worlds::Backup>,
    pub size: Option<worlds::SizeVerdict>,
    pub note: Option<String>,
}

async fn studio_mcp(ctx: &Mutex<Ctx>) -> anyhow::Result<StudioMcp> {
    let cmd = lock_ctx(ctx)?.config.studio.studio_mcp_command();
    StudioMcp::spawn(&cmd, Duration::from_secs(10)).await
}

/// Studio's list of open places. While Studio is starting or showing a dialog it can briefly report
/// nothing: when Studio processes are running, an empty answer is retried before being believed.
async fn list_settled(m: &StudioMcp, studio_running: bool) -> anyhow::Result<Vec<StudioInstance>> {
    let mut list = m.list().await?;
    for _ in 0..3 {
        if !list.is_empty() || !studio_running {
            break;
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
        list = m.list().await?;
    }
    Ok(list)
}

/// Said in the save report of a cloud place RoVibe opened, which it never saves.
pub const CLOUD_NOT_SAVED: &str = "the place on Roblox: RoVibe never saves it (a save there is a new version on \
Roblox that the world does not have); its work belongs in the world";

/// Saves every open Studio instance (File > Save, never a publish), or only `only` (one holder's place
/// when several hold Studio), except the cloud place when RoVibe opened it (`studio_switch --cloud`):
/// saving it would make a version on Roblox the world does not have (with Team Create, every save is
/// one). If Studio is running but reports no open place, the answer contains one failed report, so
/// callers never treat "nothing saved" as "saved".
async fn save_all(
    ctx: &Mutex<Ctx>,
    m: &StudioMcp,
    studio_running: bool,
    only: Option<&str>,
) -> anyhow::Result<Vec<SaveReport>> {
    let mut out = Vec::new();
    let mut list = list_settled(m, studio_running).await?;
    if let Some(id) = only {
        list.retain(|s| s.id == id);
        if list.is_empty() {
            // That place is gone (Studio restarted): nothing of it is left to save.
            return Ok(out);
        }
    }
    let ours_cloud: std::collections::HashSet<String> = match lock_ctx(ctx) {
        Ok(c) => list
            .iter()
            .filter(|s| recorded_kind(&c.db, &s.id).as_deref() == Some("cloud"))
            .map(|s| s.id.clone())
            .collect(),
        Err(_) => Default::default(),
    };
    if list.is_empty() && studio_running {
        out.push(SaveReport {
            studio_id: String::new(),
            name: "Roblox Studio".into(),
            status: "Unknown".into(),
            message: Some(
                "Studio is running but reports no open place; nothing could be saved".into(),
            ),
            ok: false,
        });
    }
    for s in list {
        if ours_cloud.contains(&s.id) {
            out.push(SaveReport {
                ok: true,
                studio_id: s.id,
                name: s.name,
                status: "NotSaved".into(),
                message: Some(CLOUD_NOT_SAVED.into()),
            });
            continue;
        }
        let r = m.save(&s.id).await;
        out.push(match r {
            Ok(r) => SaveReport {
                ok: r.ok(),
                studio_id: s.id,
                name: s.name,
                status: r.status,
                message: r.message,
            },
            Err(e) => SaveReport {
                ok: false,
                studio_id: s.id,
                name: s.name,
                status: "Failed".into(),
                message: Some(e.to_string()),
            },
        });
    }
    Ok(out)
}

fn studio_pids(ctx: &Mutex<Ctx>) -> Vec<u32> {
    match lock_ctx(ctx) {
        Ok(c) => procs::find_by_program(&c.config.studio.process_match),
        Err(_) => vec![],
    }
}

/// SIGTERM, then SIGKILL after the grace period, to every Studio process. Returns pids that needed SIGKILL.
async fn close_studio(ctx: &Mutex<Ctx>) -> Vec<u32> {
    let (needle, grace) = match lock_ctx(ctx) {
        Ok(c) => (
            c.config.studio.process_match.clone(),
            Duration::from_secs(c.config.locks.studio_grace_s),
        ),
        Err(_) => return vec![],
    };
    let pids = procs::find_by_program(&needle);
    let killed = if pids.is_empty() {
        vec![]
    } else {
        tokio::task::spawn_blocking(move || procs::terminate(&pids, grace))
            .await
            .unwrap_or_default()
    };
    stop_launchers(ctx).await;
    killed
}

/// Launcher instances RoVibe started stay alive after Studio exits (a flatpak instance per launch):
/// stop them once Studio is closed.
async fn stop_launchers(ctx: &Mutex<Ctx>) {
    let ids: Vec<ProcId> = match lock_ctx(ctx) {
        Ok(c) => {
            let rows: Vec<ProcId> =
                c.db.prepare("SELECT pid, starttime FROM launcher")
                    .and_then(|mut st| {
                        st.query_map([], |r| {
                            Ok(ProcId {
                                pid: r.get(0)?,
                                starttime: r.get::<_, i64>(1)? as u64,
                            })
                        })?
                        .collect()
                    })
                    .unwrap_or_default();
            let _ = c.db.execute("DELETE FROM launcher", []);
            rows
        }
        Err(_) => return,
    };
    let pids: Vec<u32> = ids
        .iter()
        .filter(|i| i.is_alive())
        .flat_map(|i| procs::tree(i.pid))
        .collect();
    if !pids.is_empty() {
        let _ =
            tokio::task::spawn_blocking(move || procs::terminate(&pids, Duration::from_secs(3)))
                .await;
    }
}

/// The other studio holders (alive, before their deadline) than `me`.
fn other_studio_holders(ctx: &Mutex<Ctx>, me: ProcId) -> Vec<locks::Lock> {
    let now = util::now();
    match lock_ctx(ctx) {
        Ok(c) => locks::holders(&c.db, Resource::Studio)
            .unwrap_or_default()
            .into_iter()
            .filter(|l| l.owner() != me && l.deadline() > now && l.owner().is_alive())
            .collect(),
        Err(_) => vec![],
    }
}

/// End of a Studio session: save what is open, back up the world of the open `world` session and check
/// its size. `owner`: the studio lock owner whose session ends (None: the newest open session). While
/// others hold Studio, only that session's place is saved. Returns `None` when no session was open.
pub async fn end_session(
    ctx: &Mutex<Ctx>,
    owner: Option<ProcId>,
    outcome: &str,
) -> anyhow::Result<Option<SessionEnd>> {
    end_session_with(ctx, owner, outcome, None).await
}

/// Same, reusing saves already done by the caller (each save of a cloud place creates a version,
/// so never save twice in a row).
async fn end_session_with(
    ctx: &Mutex<Ctx>,
    owner: Option<ProcId>,
    outcome: &str,
    saved: Option<Vec<SaveReport>>,
) -> anyhow::Result<Option<SessionEnd>> {
    let (open, shared) = {
        let c = lock_ctx(ctx)?;
        let Some(open) = locks::open_session(&c.db, owner)? else {
            return Ok(None);
        };
        // Other holders' places are open too: they are theirs to save.
        let shared = locks::others_sessions(&c.db, open.owner.or(owner), util::now())?
            .iter()
            .any(|(_, s)| s.id != open.id);
        (open, shared)
    };
    let (sid, game_id, kind) = (open.id, open.game_id, open.kind.clone());
    let saves = match saved {
        Some(s) => s,
        None => match studio_mcp(ctx).await {
            Ok(m) => {
                let only = shared.then_some(open.studio_id.as_str());
                let s = save_all(ctx, &m, !studio_pids(ctx).is_empty(), only).await;
                m.close().await;
                s?
            }
            Err(e) => {
                // No Studio MCP: nothing can be saved from here; still back up what is on disk.
                vec![SaveReport {
                    studio_id: String::new(),
                    name: String::new(),
                    status: "Failed".into(),
                    message: Some(e.to_string()),
                    ok: false,
                }]
            }
        },
    };
    let c = lock_ctx(ctx)?;
    let now = util::now();
    let mut end = SessionEnd {
        saves,
        backup: None,
        size: None,
        note: None,
    };
    if kind == "world" {
        if let Some(gid) = game_id {
            let g = games::get(&c.db, &gid.to_string())?;
            match worlds::backup(&c.db, &c.config, &g, now) {
                Ok(b) => {
                    end.size = Some(worlds::size_verdict(&c.config, b.size_bytes));
                    end.backup = Some(b);
                }
                Err(e) => end.note = Some(format!("no backup: {e}")),
            }
            if end.size == Some(worlds::SizeVerdict::TooBig) {
                end.note = Some(format!(
                    "the world is over {} MB: uploads are refused until it is smaller",
                    c.config.studio.world_max_mb
                ));
            }
        }
    }
    if kind == "cloud" && end.saves.iter().any(|s| s.status == "Saved") {
        c.db.execute("UPDATE studio_session SET changed = 1 WHERE id = ?1", [sid])?;
        end.note = Some(
            "The cloud place was saved: a new version on Roblox that the world file does not have. Uploads \
             are refused while it holds work the world lacks (cloud_check): redo that work in the world."
                .into(),
        );
        let holder: Option<String> =
            c.db.query_row(
                "SELECT holder FROM studio_session WHERE id = ?1",
                [sid],
                |r| r.get(0),
            )
            .ok()
            .flatten();
        journal::log(
            &c.db,
            holder.as_deref().unwrap_or("system"),
            game_id,
            "cloud.saved",
            &serde_json::json!({ "outcome": outcome }),
        )?;
    }
    c.db.execute(
        "UPDATE studio_session SET closed_at = ?2, outcome = ?3 WHERE id = ?1",
        rusqlite::params![sid, now, outcome],
    )?;
    journal::log(
        &c.db,
        "system",
        game_id,
        "studio.session_end",
        &serde_json::to_value(&end)?,
    )?;
    Ok(Some(end))
}

/// Saves the game's world in Studio when RoVibe has it open there (before an upload reads the file).
/// Returns what Studio answered, or None when the world is not open.
pub async fn save_open_world(ctx: &Mutex<Ctx>, game_id: i64) -> anyhow::Result<Option<String>> {
    let open: Option<String> = {
        let c = lock_ctx(ctx)?;
        c.db.query_row(
            "SELECT studio_id FROM studio_session WHERE closed_at IS NULL AND game_id = ?1 AND kind = 'world'
             ORDER BY id DESC LIMIT 1",
            [game_id],
            |r| r.get(0),
        )
        .ok()
    };
    let Some(studio_id) = open else {
        return Ok(None);
    };
    if studio_pids(ctx).is_empty() {
        return Ok(None);
    }
    let m = studio_mcp(ctx).await?;
    let r = m.save(&studio_id).await;
    m.close().await;
    let r = r?;
    anyhow::ensure!(
        r.ok(),
        "Studio could not save the world ({}: {}): save it, then upload again",
        r.status,
        r.message.as_deref().unwrap_or("")
    );
    Ok(Some(r.status))
}

/// `roblox-studio:` link to edit a cloud place (format from Roblox's launcher; TO VERIFY under TuxBlox).
pub fn cloud_link(universe_id: i64, place_id: i64) -> String {
    format!("roblox-studio:1+task:EditPlace+universeId:{universe_id}+placeId:{place_id}")
}

/// Opens the game's world, a scratch copy of it, or the cloud place in Studio, closing what was open
/// (after saving it), and returns the `studio_id` to pass to Studio MCP tools.
/// The caller must hold the `studio` lock.
pub async fn studio_switch(
    ctx: &Mutex<Ctx>,
    game_key: &str,
    target: Target,
    caller: ProcId,
) -> anyhow::Result<Switched> {
    let r = studio_switch_inner(ctx, game_key, target, caller).await;
    if let Err(e) = &r {
        if let Ok(c) = lock_ctx(ctx) {
            let game_id = games::get(&c.db, game_key).ok().map(|g| g.id);
            let _ = journal::log(
                &c.db,
                "system",
                game_id,
                "studio.switch_failed",
                &serde_json::json!({ "target": target, "error": format!("{e:#}") }),
            );
        }
    }
    r
}

async fn studio_switch_inner(
    ctx: &Mutex<Ctx>,
    game_key: &str,
    target: Target,
    caller: ProcId,
) -> anyhow::Result<Switched> {
    let (g, file, timeout, theirs) = {
        let c = lock_ctx(ctx)?;
        if locks::held(&c.db, Resource::Studio, caller)?.is_none() {
            let others = locks::holders(&c.db, Resource::Studio)?;
            if others.is_empty() {
                bail!("take the studio lock first (lock_acquire studio)");
            }
            bail!(
                "the studio lock is held by {} — take yours with lock_acquire studio (it waits for a free place)",
                locks::labels(&others)
            );
        }
        let g = games::get(&c.db, game_key)?;
        // Several may hold Studio, each with its own place: never take another holder's, and never open
        // a second Studio on the same world (their saves would overwrite each other) or cloud place.
        let theirs = locks::others_sessions(&c.db, Some(caller), util::now())?;
        if target != Target::Scratch {
            let kind = if target == Target::World {
                "world"
            } else {
                "cloud"
            };
            if let Some((l, _)) = theirs
                .iter()
                .find(|(_, s)| s.game_id == Some(g.id) && s.kind == kind)
            {
                bail!(
                    "{} has the {kind} of {} open in its own Studio (it holds a studio lock too): two Studios \
                     on one {kind} would overwrite each other's work. Open a scratch copy (target scratch), or \
                     wait until it releases its lock.",
                    l.holder_label,
                    g.name
                );
            }
        }
        let now = util::now();
        let file = match target {
            Target::World => {
                let w = games::world_file(&c.config, &g).context("the game has no world file")?;
                anyhow::ensure!(
                    w.is_file(),
                    "no world file at {} — save the place there from Studio, or set it with `rovibe game edit --world`",
                    w.display()
                );
                Some(w)
            }
            Target::Scratch => {
                worlds::clean_scratch(&c.config, &g, now, 86400);
                Some(worlds::make_scratch(&c.config, &g, now)?)
            }
            Target::Cloud => {
                anyhow::ensure!(
                    g.universe_id.is_some() && g.place_id.is_some(),
                    "the game needs its universe and place ids for --cloud (rovibe game edit)"
                );
                None
            }
        };
        let theirs: std::collections::HashSet<String> =
            theirs.into_iter().map(|(_, s)| s.studio_id).collect();
        (
            g,
            file,
            Duration::from_secs(c.config.studio.open_timeout_s),
            theirs,
        )
    };

    let m = studio_mcp(ctx).await?;
    let running = !studio_pids(ctx).is_empty();
    let all_open = list_settled(&m, running).await?;
    // Places of the other holders are theirs: not reused, saved or closed from here.
    let shared = !theirs.is_empty();
    let open: Vec<StudioInstance> = all_open
        .iter()
        .filter(|s| !theirs.contains(&s.id))
        .cloned()
        .collect();
    // Studio (under TuxBlox) reports only the file name of a local place, and every game's world is
    // `world.rbxl`: a name match is the wanted file only if RoVibe itself opened that file in that Studio
    // instance (its last `studio_session`). Otherwise another game's world could be taken for this one.
    let opened_by_us: std::collections::HashMap<String, Option<String>> = {
        let c = lock_ctx(ctx)?;
        open.iter()
            .map(|s| (s.id.clone(), recorded_file(&c.db, &s.id)))
            .collect()
    };
    let wanted_path = file.as_ref().map(|f| f.to_string_lossy().to_string());
    let reusable = |s: &StudioInstance| match &file {
        Some(f) => {
            s.same_path(f)
                || (s.has_file(f)
                    && opened_by_us
                        .get(&s.id)
                        .is_some_and(|r| r.is_some() && *r == wanted_path))
        }
        None => s.place_id.is_some() && s.place_id == g.place_id,
    };
    // Already open: reuse it.
    if all_open.is_empty() && running {
        m.close().await;
        bail!(
            "Studio is running but reports no open place (start page, a dialog, or still loading). \
             Nothing was closed; ask the user to close Studio or finish what it shows."
        );
    }
    if let Some(s) = open.iter().find(|s| reusable(s)) {
        let s = s.clone();
        m.close().await;
        record_session(ctx, &g, target, file.as_deref(), &s.id, caller)?;
        return Ok(Switched {
            studio_id: s.id,
            name: s.name,
            kind: target,
            file,
            reused: true,
            warning: (target == Target::Cloud).then(|| CLOUD_WARNING.to_string()),
        });
    }
    // Save and close what is open. Refuse to close Studio if a save needs the user.
    // While others hold Studio, only the caller's own place is saved and Studio stays open for them:
    // the new place opens in another Studio window.
    let mine = if shared {
        let c = lock_ctx(ctx)?;
        locks::open_session(&c.db, Some(caller))?
            .map(|s| s.studio_id)
            .filter(|id| !theirs.contains(id))
    } else {
        None
    };
    let mut saves = Vec::new();
    if !open.is_empty() && (!shared || mine.is_some()) {
        saves = save_all(ctx, &m, running, mine.as_deref()).await?;
        if let Some(bad) = saves.iter().find(|s| !s.ok) {
            m.close().await;
            bail!(
                "Studio could not save « {} » ({}: {}). Nothing was closed; ask the user to save it.",
                bad.name,
                bad.status,
                bad.message.as_deref().unwrap_or("")
            );
        }
    }
    m.close().await;
    end_session_with(ctx, Some(caller), "switched", Some(saves))
        .await
        .ok();
    if !shared {
        close_studio(ctx).await;
    }
    // The world gets the current code before Studio opens it (a test there then runs it).
    let mut warning = (target == Target::Cloud).then(|| CLOUD_WARNING.to_string());
    if target == Target::World {
        if let Some(w) = pull_cloud(ctx, &g).await {
            warning = Some(w);
        }
        if let Some(w) = inject_code(ctx, &g).await {
            warning = Some(match warning {
                Some(p) => format!("{p}\n{w}"),
                None => w,
            });
        }
    }
    // After launching: the new instance. If an earlier Studio survived the close, its places are not
    // taken for this file unless RoVibe knows it opened this file there.
    let old_gone = studio_pids(ctx).is_empty();
    let launched = |s: &StudioInstance| match &file {
        _ if theirs.contains(&s.id) => false,
        Some(f) => {
            s.same_path(f)
                || (s.has_file(f)
                    && (old_gone
                        || opened_by_us
                            .get(&s.id)
                            .is_none_or(|r| r.is_some() && *r == wanted_path)))
        }
        None => s.place_id.is_some() && s.place_id == g.place_id,
    };

    // Launch the target, detached from this process.
    let argv = {
        let c = lock_ctx(ctx)?;
        match &file {
            Some(f) => c.config.studio.open_args(&f.to_string_lossy(), false),
            None => c.config.studio.open_args(
                &cloud_link(g.universe_id.unwrap(), g.place_id.unwrap()),
                true,
            ),
        }
    };
    let mut cmd = std::process::Command::new(argv.first().context("empty [studio] launcher")?);
    cmd.args(&argv[1..]);
    let launcher_pid = spawn_detached(cmd)?;
    if let (Some(id), Ok(c)) = (launcher_pid.and_then(ProcId::of), lock_ctx(ctx)) {
        let _ = c.db.execute(
            "INSERT INTO launcher (pid, starttime, started_at) VALUES (?1, ?2, ?3)",
            rusqlite::params![id.pid, id.starttime as i64, util::now()],
        );
    }

    // Wait for Studio to show the expected place.
    let started = Instant::now();
    let mut pause = Duration::from_secs(2);
    loop {
        tokio::time::sleep(pause).await;
        if let Ok(m) = studio_mcp(ctx).await {
            let list = m.list().await.unwrap_or_default();
            m.close().await;
            if let Some(s) = list.iter().find(|s| launched(s)) {
                record_session(ctx, &g, target, file.as_deref(), &s.id, caller)?;
                return Ok(Switched {
                    studio_id: s.id.clone(),
                    name: s.name.clone(),
                    kind: target,
                    file,
                    reused: false,
                    warning,
                });
            }
        }
        if started.elapsed() >= timeout {
            // Do not leave the launcher (or an error dialog of it) behind.
            if let Some(pid) = launcher_pid {
                let tree = procs::tree(pid);
                tokio::task::spawn_blocking(move || {
                    procs::terminate(&tree, Duration::from_secs(3))
                })
                .await
                .ok();
            }
            bail!(
                "Studio did not show {} within {} s — the launcher may have shown an error (file outside \
                 the folders it can read?), or Studio stayed on its start page",
                file.as_ref()
                    .map(|f| f.display().to_string())
                    .unwrap_or_else(|| format!("place {}", g.place_id.unwrap_or(0))),
                timeout.as_secs()
            );
        }
        pause = (pause + Duration::from_secs(1)).min(Duration::from_secs(5));
    }
}

/// Brings work found only in the place on Roblox into the world and code folder before Studio opens the
/// world (`[sync] merge`, [`rovibe_core::cloud_merge`]), so every agent starts from all of the game.
/// Studio must not have the world open. Returns a note for the agent when something was brought in or
/// is left; failures are journaled (the check before each upload still guards).
async fn pull_cloud(ctx: &Mutex<Ctx>, g: &games::Game) -> Option<String> {
    let (cfg, paths) = {
        let c = lock_ctx(ctx).ok()?;
        if !c.config.sync.check
            || !c.config.sync.merge
            || g.place_id.is_none()
            || rovibe_core::cloud_merge::world_open_in_studio(&c.db, g.id)
        {
            return None;
        }
        (c.config.clone(), c.paths.clone())
    };
    let g2 = g.clone();
    let r = tokio::task::spawn_blocking(move || {
        let conn = rovibe_core::db::open(&paths.db_file())?;
        rovibe_core::cloud_merge::pull(&paths, &cfg, &conn, &g2)
    })
    .await
    .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
    match r {
        Ok(Some(p)) if !p.merged.is_empty() || !p.remaining.is_empty() => Some(format!(
            "Work found only in the place on Roblox (v{}) was brought into the world and code folder: {}.{}",
            p.cloud_version,
            p.summary,
            if p.remaining.is_empty() {
                String::new()
            } else {
                format!(
                    " {} could not be placed and still block uploads (cloud_check).",
                    p.remaining.len()
                )
            }
        )),
        Ok(_) => None,
        Err(e) => {
            let msg = format!("{e:#}");
            // A key without the permissions fails the same way every time: the Publish window says it.
            if !msg.contains("lacks the") {
                if let Ok(c) = lock_ctx(ctx) {
                    let _ = journal::log(
                        &c.db,
                        "system",
                        Some(g.id),
                        "cloud.merge_failed",
                        &serde_json::json!({ "error": msg }),
                    );
                }
            }
            None
        }
    }
}

/// Puts the code folder's scripts into the world (`[sync] inject_code`); journaled. Returns a note for
/// the agent when it could not.
async fn inject_code(ctx: &Mutex<Ctx>, g: &games::Game) -> Option<String> {
    let (cfg, paths) = {
        let c = lock_ctx(ctx).ok()?;
        if !c.config.sync.inject_code {
            return None;
        }
        (c.config.clone(), c.paths.clone())
    };
    let g2 = g.clone();
    let r = tokio::task::spawn_blocking(move || {
        let conn = rovibe_core::db::open(&paths.db_file())?;
        rovibe_core::place_build::inject_code(&conn, &cfg, &g2)
    })
    .await
    .unwrap_or_else(|e| Err(anyhow::anyhow!("{e}")));
    let c = lock_ctx(ctx).ok()?;
    match r {
        Ok(None) => None,
        Ok(Some(i)) => {
            let _ = journal::log(
                &c.db,
                "system",
                Some(g.id),
                "world.code_injected",
                &serde_json::to_value(&i).unwrap_or_default(),
            );
            None
        }
        Err(e) => {
            let _ = journal::log(
                &c.db,
                "system",
                Some(g.id),
                "world.code_inject_failed",
                &serde_json::json!({ "error": format!("{e:#}") }),
            );
            Some(format!(
                "The code folder's scripts could not be put into the world ({e:#}): a test in this world may \
                 run older scripts than the code folder."
            ))
        }
    }
}

/// What RoVibe last opened in the Studio instance `studio_id` (`world`, `scratch`, `cloud`; None: not
/// opened by RoVibe).
fn recorded_kind(db: &rusqlite::Connection, studio_id: &str) -> Option<String> {
    db.query_row(
        "SELECT kind FROM studio_session WHERE studio_id = ?1 ORDER BY id DESC LIMIT 1",
        [studio_id],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

/// The file RoVibe last opened in the Studio instance `studio_id` (None: not opened by RoVibe, or a
/// cloud place).
fn recorded_file(db: &rusqlite::Connection, studio_id: &str) -> Option<String> {
    db.query_row(
        "SELECT file_path FROM studio_session WHERE studio_id = ?1 ORDER BY id DESC LIMIT 1",
        [studio_id],
        |r| r.get::<_, Option<String>>(0),
    )
    .ok()
    .flatten()
}

fn record_session(
    ctx: &Mutex<Ctx>,
    g: &games::Game,
    target: Target,
    file: Option<&Path>,
    studio_id: &str,
    owner: ProcId,
) -> anyhow::Result<()> {
    let c = lock_ctx(ctx)?;
    let now = util::now();
    let kind = match target {
        Target::World => "world",
        Target::Scratch => "scratch",
        Target::Cloud => "cloud",
    };
    // A reused instance keeps its open session if it is the same one.
    let same: Option<i64> = c
        .db
        .query_row(
            "SELECT id FROM studio_session WHERE closed_at IS NULL AND game_id = ?1 AND kind = ?2 AND studio_id = ?3",
            rusqlite::params![g.id, kind, studio_id],
            |r| r.get(0),
        )
        .ok();
    let lock = locks::held(&c.db, Resource::Studio, owner).ok().flatten();
    let holder = lock.as_ref().map(|l| l.holder_label.clone());
    if let Some(id) = same {
        // Reused: it is the caller's now.
        c.db.execute(
            "UPDATE studio_session SET owner_pid = ?2, owner_starttime = ?3, holder = COALESCE(?4, holder) WHERE id = ?1",
            rusqlite::params![id, owner.pid, owner.starttime as i64, holder],
        )?;
        return Ok(());
    }
    // The caller's earlier session ends here, as does any other on this place, and those of owners who
    // no longer hold a studio lock (or from before owners were recorded). Other holders' stay open.
    c.db.execute(
        "UPDATE studio_session SET closed_at = ?1, outcome = 'replaced' WHERE closed_at IS NULL AND (
           studio_id = ?2 OR owner_pid IS NULL OR (owner_pid = ?3 AND owner_starttime = ?4)
           OR NOT EXISTS (SELECT 1 FROM lock l WHERE l.resource = 'studio' AND l.owner_pid = studio_session.owner_pid
                          AND l.owner_starttime = studio_session.owner_starttime))",
        rusqlite::params![now, studio_id, owner.pid, owner.starttime as i64],
    )?;
    // A cloud session leaves the place on Roblox as it was unless something changes it there: RoVibe
    // never saves it, and refuses the changing tools of agents whose Studio calls it sees (Claude Code
    // hooks, agents::studio_denial). Anyone else's session may have changed it.
    let watched = lock
        .as_ref()
        .and_then(|l| l.holder_agent)
        .and_then(|id| rovibe_core::agents::get(&c.db, id).ok())
        .is_some_and(|a| rovibe_core::agents::has_hooks(&a.backend));
    let changed = kind != "cloud" || !watched;
    c.db.execute(
        "INSERT INTO studio_session (game_id, kind, file_path, studio_id, opened_at, holder, changed, owner_pid, owner_starttime)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        rusqlite::params![g.id, kind, file.map(|f| f.to_string_lossy().to_string()), studio_id, now, holder, changed,
                          owner.pid, owner.starttime as i64],
    )?;
    journal::log(
        &c.db,
        "system",
        Some(g.id),
        "studio.switch",
        &serde_json::json!({ "kind": kind, "file": file, "studio_id": studio_id }),
    )?;
    Ok(())
}

/// Starts a program in its own session so it outlives this process and its terminal. Returns its pid.
fn spawn_detached(mut cmd: std::process::Command) -> anyhow::Result<Option<u32>> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // SAFETY: setsid(2) is async-signal-safe and touches no Rust state.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("starting {:?}", cmd.get_program()))?;
    let pid = child.id();
    // Reap the launcher when it exits so it does not linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(Some(pid))
}

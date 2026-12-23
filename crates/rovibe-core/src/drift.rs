//! The cloud place must never hold work the world file does not have.
//!
//! RoVibe builds every upload (`publish_saved`, the window's Publish) from the game's world file plus
//! its code folder ([`crate::place_build`]): whatever exists only in the place on Roblox (built in a
//! Studio session opened on the cloud place, or saved there by hand) is erased by the next upload.
//! Before each upload, [`check`] looks for such work:
//!
//! 1. **Versions RoVibe did not make.** Every upload RoVibe makes is in its journal with its version
//!    number. Roblox lists the place's versions (Assets API, `asset:read`); any version after the last
//!    one RoVibe sent was saved from somewhere else, most often a Studio session on the cloud place.
//! 2. **What those versions hold.** When the key can download versions (`legacy-asset:manage`), the
//!    last version RoVibe sent (the base), the newest cloud version and the place about to be sent are
//!    compared ([`lost`]): instances added in the cloud since the base, scripts and properties changed
//!    there, that the place to send does not have. Work the world has since received is not reported.
//! 3. **Without a key that can read versions**, the Studio sessions RoVibe opened on the cloud place
//!    since its last upload stand in for them.
//!
//! The upload is refused when work would be lost, unless the user explicitly overwrites it (window,
//! `--overwrite-cloud`) or accepts the cloud as it is (`rovibe cloud accept`). Agents cannot override.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use rbx_dom_weak::WeakDom;
use rbx_dom_weak::types::{Ref, Variant};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::games::Game;
use crate::place_import::{SCRIPT_CLASSES, read_place};

/// Journal actions of an upload RoVibe made (their `version` is the version Roblox gave it).
pub const UPLOAD_ACTIONS: [&str; 2] = ["place.saved", "place.published"];
/// Journal action: the user accepted the cloud place as it is (its version no longer counts as foreign).
pub const ACCEPT_ACTION: &str = "cloud.accepted";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LostKind {
    /// Instances (with their descendants) added in the cloud.
    Added,
    /// A script whose source was changed in the cloud.
    Script,
    /// Properties of an instance changed in the cloud (moved, resized, recoloured…).
    Changed,
    /// The terrain was edited in the cloud.
    Terrain,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lost {
    /// `Workspace/BoatSkins`.
    pub path: String,
    pub class: String,
    pub kind: LostKind,
    /// Instances lost there, descendants included (1 for a change).
    pub instances: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloudSession {
    pub opened_at: i64,
    pub closed_at: Option<i64>,
    /// Who held the studio lock when it was opened.
    pub holder: Option<String>,
    /// It may have changed the place on Roblox: saved there, or opened by someone whose Studio calls
    /// RoVibe does not see. A session of a Claude Code agent that was not saved changed nothing (RoVibe
    /// never saves the cloud place, and refuses the agent's changing tools there).
    #[serde(default = "yes")]
    pub changed: bool,
}

fn yes() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CloudVersion {
    pub number: i64,
    pub created: Option<String>,
    /// Roblox user id of who saved it, when Roblox says.
    pub creator: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub game: String,
    pub place_id: Option<i64>,
    /// The last version RoVibe uploaded (journal), and when.
    pub rovibe_version: Option<i64>,
    pub rovibe_at: Option<i64>,
    /// A version the user accepted as it is (`rovibe cloud accept`), if later.
    pub accepted_version: Option<i64>,
    /// The newest version on Roblox (None: could not be read).
    pub cloud_version: Option<i64>,
    /// Versions after the base that RoVibe did not make.
    pub foreign: Vec<CloudVersion>,
    /// Studio sessions RoVibe opened on the cloud place since its last upload.
    pub cloud_sessions: Vec<CloudSession>,
    /// What the upload would erase (None: not compared).
    pub lost: Option<Vec<Lost>>,
    /// What could not be checked, and why.
    pub notes: Vec<String>,
    /// The upload must not go ahead without an explicit override.
    pub blocked: bool,
    /// One line for people.
    pub summary: String,
    /// The name of the key used (`[sync] key`).
    #[serde(default)]
    pub key: String,
}

impl Check {
    /// The base: the last version RoVibe sent or the user accepted.
    pub fn base_version(&self) -> Option<i64> {
        match (self.rovibe_version, self.accepted_version) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// What to add to the key when it cannot read or download the place's versions: with those
    /// permissions RoVibe checks the place's contents and brings cloud work into the world itself
    /// ([`crate::cloud_merge`]) instead of going by Studio sessions.
    pub fn key_hint(&self) -> Option<String> {
        let key_name = if self.key.is_empty() {
            "agent-save"
        } else {
            self.key.as_str()
        };
        let missing_read = self.notes.iter().any(|n| {
            n.contains("lacks the asset (read)")
                || n.starts_with("no key to read the place's versions")
        });
        let missing_dl = self
            .notes
            .iter()
            .any(|n| n.contains("lacks the legacy-asset (manage)"));
        let perms = match (missing_read, missing_dl) {
            (true, _) => {
                "Assets › Read and Legacy Assets › Manage (asset:read, legacy-asset:manage)"
            }
            (false, true) => "Legacy Assets › Manage (legacy-asset:manage)",
            _ => return None,
        };
        Some(format!(
            "For an exact check, and so RoVibe can bring work it finds on Roblox into the world itself, add \
             {perms} to the « {key_name} » key: create.roblox.com › Open Cloud › API Keys › edit the key, \
             same experience. Nothing else to do afterwards."
        ))
    }

    /// The refusal, for an error message: what would be lost and what to do.
    pub fn refusal(&self) -> String {
        let mut s = format!(
            "Refused: the place on Roblox has work the world file does not have. {}",
            self.summary
        );
        if let Some(lost) = self.lost.as_ref().filter(|l| !l.is_empty()) {
            s.push_str("\nOnly in the cloud:");
            for l in lost.iter().take(25) {
                s.push_str(&format!("\n  - {}", describe(l)));
            }
            if lost.len() > 25 {
                s.push_str(&format!("\n  - … and {} more", lost.len() - 25));
            }
        }
        for n in &self.notes {
            s.push_str(&format!("\n({n})"));
        }
        match self.key_hint() {
            Some(h) => s.push_str(&format!("\n{h}")),
            None if self.lost.is_some() => s.push_str(
                "\nRoVibe brings that work into the world by itself when it next opens the world in Studio \
                 (studio_switch, after the world is closed), or with `rovibe cloud merge --game <game>`.",
            ),
            None => {}
        }
        s.push_str(
            "\nThe world file (worlds/world.rbxl) is the game's only source: redo that work in the world \
             (Studio on the world; upload assets from a cloud session if needed, then insert them in the world), \
             then upload again. Only the user can overwrite the cloud anyway (RoVibe's Publish window, or \
             `--overwrite-cloud`), or accept it as it is (`rovibe cloud accept <game>`).",
        );
        s
    }
}

pub fn describe(l: &Lost) -> String {
    match l.kind {
        LostKind::Added if l.instances > 1 => format!(
            "{} ({}, {} instances) added in the cloud",
            l.path, l.class, l.instances
        ),
        LostKind::Added => format!("{} ({}) added in the cloud", l.path, l.class),
        LostKind::Script => format!("{} ({}): script edited in the cloud", l.path, l.class),
        LostKind::Changed if l.instances > 1 => format!(
            "{} ({}) and {} instances in it changed in the cloud",
            l.path,
            l.class,
            l.instances - 1
        ),
        LostKind::Changed => format!("{} ({}) changed in the cloud", l.path, l.class),
        LostKind::Terrain => "terrain edited in the cloud".into(),
    }
}

// ------------------------------------------------------------------------------------ the check

/// Inputs of [`check`] that do not come from the database.
pub struct Probe<'a> {
    /// Open Cloud key used to list (`asset:read`) and download (`legacy-asset:manage`) versions.
    pub key: Option<&'a str>,
    /// The place about to be sent (the world with its code merged in).
    pub to_send: Option<&'a Path>,
    /// Where downloaded versions are kept.
    pub cache_dir: PathBuf,
}

/// The last version RoVibe uploaded for the game, and when (journal).
pub fn rovibe_version(conn: &Connection, game_id: i64) -> anyhow::Result<Option<(i64, i64)>> {
    let mut st = conn.prepare(
        "SELECT at, detail FROM journal WHERE game_id = ?1 AND action IN ('place.saved', 'place.published')
         ORDER BY id DESC LIMIT 20",
    )?;
    let rows = st.query_map([game_id], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
    })?;
    for row in rows {
        let (at, detail) = row?;
        let v: Value = detail
            .and_then(|d| serde_json::from_str(&d).ok())
            .unwrap_or(Value::Null);
        if let Some(n) = version_of(&v["version"]) {
            return Ok(Some((n, at)));
        }
    }
    Ok(None)
}

/// The last version the user accepted as it is, or that RoVibe merged into the world entirely
/// ([`crate::cloud_merge`]), and when.
pub fn accepted_version(conn: &Connection, game_id: i64) -> anyhow::Result<Option<(i64, i64)>> {
    let mut st = conn.prepare(
        "SELECT at, detail FROM journal WHERE game_id = ?1 AND action IN (?2, ?3) ORDER BY id DESC LIMIT 20",
    )?;
    let rows = st.query_map(
        rusqlite::params![game_id, ACCEPT_ACTION, crate::cloud_merge::MERGED_ACTION],
        |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
    )?;
    for row in rows {
        let (at, detail) = row?;
        let v: Value = detail
            .and_then(|d| serde_json::from_str(&d).ok())
            .unwrap_or(Value::Null);
        if let Some(n) = version_of(&v["version"]) {
            return Ok(Some((n, at)));
        }
    }
    Ok(None)
}

fn version_of(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Studio sessions RoVibe opened on the game's cloud place that were still open at or after `since`.
pub fn cloud_sessions(
    conn: &Connection,
    game_id: i64,
    since: i64,
) -> anyhow::Result<Vec<CloudSession>> {
    let mut st = conn.prepare(
        "SELECT opened_at, closed_at, holder, changed FROM studio_session
         WHERE game_id = ?1 AND kind = 'cloud' AND (closed_at IS NULL OR closed_at >= ?2) ORDER BY id",
    )?;
    let rows = st.query_map(rusqlite::params![game_id, since], |r| {
        Ok(CloudSession {
            opened_at: r.get(0)?,
            closed_at: r.get(1)?,
            holder: r.get(2)?,
            changed: r.get::<_, i64>(3)? != 0,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Looks for work in the cloud place that an upload of `probe.to_send` would erase.
pub fn check(conn: &Connection, g: &Game, probe: &Probe) -> anyhow::Result<Check> {
    let mut c = Check {
        game: g.slug.clone(),
        place_id: g.place_id,
        ..Default::default()
    };
    let rv = rovibe_version(conn, g.id)?;
    let acc = accepted_version(conn, g.id)?;
    c.rovibe_version = rv.map(|r| r.0);
    c.rovibe_at = rv.map(|r| r.1);
    c.accepted_version = acc.map(|a| a.0);
    let since = rv.map(|r| r.1).max(acc.map(|a| a.1)).unwrap_or(0);
    c.cloud_sessions = cloud_sessions(conn, g.id, since)?;
    // Open on the cloud place now, and able to change it.
    let open_now = c
        .cloud_sessions
        .iter()
        .any(|s| s.closed_at.is_none() && s.changed);

    // What Roblox says.
    let mut listed: Option<Vec<CloudVersion>> = None;
    match (g.place_id, probe.key) {
        (None, _) => c.notes.push("the game has no place id".into()),
        (Some(_), None) => c.notes.push(
            "no key to read the place's versions: add the asset (read) permission to the agent-save key".into(),
        ),
        (Some(place), Some(key)) => match list_versions(key, place) {
            Ok(v) => listed = Some(v),
            Err(e) => c.notes.push(format!("versions not read: {e:#}")),
        },
    }
    if let Some(list) = &listed {
        c.cloud_version = list.iter().map(|v| v.number).max();
    }
    let base = c.base_version();

    match (c.cloud_version, base) {
        (Some(latest), Some(base)) if latest <= base => {
            c.lost = Some(vec![]);
            c.blocked = open_now;
            c.summary = if open_now {
                "a Studio session is open on the cloud place: release it (lock_release) first"
                    .into()
            } else {
                format!("in step: the newest version on Roblox (v{latest}) is RoVibe's own")
            };
        }
        (Some(latest), Some(base)) => {
            let list = listed.unwrap_or_default();
            c.foreign = (base + 1..=latest)
                .map(|n| {
                    list.iter()
                        .find(|v| v.number == n)
                        .cloned()
                        .unwrap_or(CloudVersion {
                            number: n,
                            created: None,
                            creator: None,
                        })
                })
                .collect();
            let n = c.foreign.len();
            let versions = if n == 1 {
                format!("v{latest} was")
            } else {
                format!("{n} versions (v{}–v{latest}) were", base + 1)
            };
            let compared = match (probe.key, probe.to_send, g.place_id) {
                (Some(key), Some(to_send), Some(place)) => {
                    compare(key, place, base, latest, to_send, &probe.cache_dir)
                }
                _ => Err(anyhow::anyhow!("nothing to compare with")),
            };
            match compared {
                Ok(lost) => {
                    c.blocked = !lost.is_empty() || open_now;
                    c.summary = if lost.is_empty() {
                        format!(
                            "{versions} saved on Roblox since RoVibe's v{base}, but the place to send has all of their work"
                        )
                    } else {
                        format!(
                            "{versions} saved on Roblox since RoVibe's v{base} (Studio on the cloud place), and {} of their changes are not in the world file",
                            lost.len()
                        )
                    };
                    if open_now && lost.is_empty() {
                        c.summary.push_str(
                            "; a Studio session is still open on the cloud place: release it first",
                        );
                    }
                    c.lost = Some(lost);
                }
                Err(e) => {
                    c.blocked = true;
                    c.notes.push(format!("contents not compared: {e:#}"));
                    c.summary = format!(
                        "{versions} saved on Roblox since RoVibe's v{base}, not by RoVibe: their work would be erased"
                    );
                }
            }
        }
        _ => {
            // No version numbers to go by: Studio sessions on the cloud place since the last upload
            // that may have changed it.
            let changing: Vec<&CloudSession> =
                c.cloud_sessions.iter().filter(|s| s.changed).collect();
            let n = changing.len();
            let harmless = c.cloud_sessions.len() - n;
            c.blocked = n > 0;
            c.summary = if n == 0 && harmless == 0 {
                "no Studio session was opened on the cloud place since RoVibe's last upload".into()
            } else if n == 0 {
                format!(
                    "in step: {harmless} Studio session{} on the cloud place since RoVibe's last upload, \
                     for uploads or tests only (not saved, no changes allowed there)",
                    if harmless > 1 { "s" } else { "" }
                )
            } else {
                let who: Vec<String> = changing
                    .iter()
                    .filter_map(|s| s.holder.clone())
                    .collect::<std::collections::BTreeSet<_>>()
                    .into_iter()
                    .collect();
                format!(
                    "{n} Studio session{} opened on the cloud place since RoVibe's last upload{}: what was built there would be erased",
                    if n > 1 { "s were" } else { " was" },
                    if who.is_empty() {
                        String::new()
                    } else {
                        format!(" (by {})", who.join(", "))
                    }
                )
            };
            if base.is_none() && c.cloud_version.is_some() {
                c.notes.push(
                    "RoVibe has not uploaded this game yet: it has no version of its own to compare with"
                        .into(),
                );
            }
        }
    }
    Ok(c)
}

/// The check before uploading `to_send` for `g` (None when `[sync] check` is off).
pub fn run(
    paths: &crate::Paths,
    cfg: &crate::Config,
    g: &Game,
    to_send: &Path,
) -> anyhow::Result<Option<Check>> {
    if !cfg.sync.check {
        return Ok(None);
    }
    let conn = crate::db::open(&paths.db_file())?;
    let key = crate::secrets::get(paths, &cfg.sync.key)
        .ok()
        .flatten()
        .map(|k| k.0);
    let probe = Probe {
        key: key.as_deref(),
        to_send: Some(to_send),
        cache_dir: paths.state_dir.join("cloud").join(&g.slug),
    };
    let mut c = check(&conn, g, &probe)?;
    c.key = cfg.sync.key.clone();
    Ok(Some(c))
}

/// Who else is at work on the game: its agents in the `working` state (other than `except`) and the
/// holder of the studio lock when it is on this game. An upload sends the whole code folder and world,
/// their unfinished work included.
/// `except_holder`: the label of the caller, when it holds the studio lock itself.
pub fn busy(
    conn: &Connection,
    game_id: i64,
    except: Option<i64>,
    except_holder: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    let mut st = conn.prepare(
        "SELECT name FROM agent WHERE game_id = ?1 AND state = 'working' AND ended_at IS NULL
         AND archived_at IS NULL AND id IS NOT ?2 ORDER BY id",
    )?;
    let mut out: Vec<String> = st
        .query_map(rusqlite::params![game_id, except], |r| {
            Ok(format!("{} (working)", r.get::<_, String>(0)?))
        })?
        .collect::<Result<_, _>>()?;
    let sessions = crate::locks::open_sessions(conn)?;
    for l in crate::locks::holders(conn, crate::locks::Resource::Studio)? {
        // Its lock names the game, or its Studio has the game open.
        let on_game = l.game_id == Some(game_id)
            || sessions
                .iter()
                .any(|s| s.owner == Some(l.owner()) && s.game_id == Some(game_id));
        if on_game
            && l.deadline() > crate::util::now()
            && (except.is_none() || l.holder_agent != except)
            && Some(l.holder_label.as_str()) != except_holder
        {
            out.push(format!(
                "{} (in Studio, holds the studio lock)",
                l.holder_label
            ));
        }
    }
    Ok(out)
}

// ------------------------------------------------------------------------------------ Roblox

fn agent(timeout_s: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(timeout_s)))
        .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn refused(status: u16, text: &str, permission: &str) -> anyhow::Error {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let msg = v["message"]
        .as_str()
        .or_else(|| v["errors"][0]["message"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| text.chars().take(160).collect());
    match status {
        401 | 403 => anyhow::anyhow!(
            "the key lacks the {permission} permission for this experience (HTTP {status}: {msg})"
        ),
        _ => anyhow::anyhow!("HTTP {status}: {msg}"),
    }
}

/// The place's newest versions (Assets API: a place id is its asset id).
pub fn list_versions(key: &str, place_id: i64) -> anyhow::Result<Vec<CloudVersion>> {
    let url = format!(
        "{}/assets/v1/assets/{place_id}/versions?maxPageSize=50",
        crate::stats::api_base()
    );
    let mut r = agent(20)
        .get(&url)
        .header("x-api-key", key)
        .call()
        .context("cannot reach Roblox")?;
    let status = r.status().as_u16();
    let text = r.body_mut().read_to_string().unwrap_or_default();
    if status >= 400 {
        return Err(refused(status, &text, "asset (read)"));
    }
    let v: Value = serde_json::from_str(&text).context("unexpected answer listing versions")?;
    let list = v["assetVersions"]
        .as_array()
        .context("unexpected answer listing versions")?;
    Ok(list
        .iter()
        .filter_map(|x| {
            let n = x["path"].as_str()?.rsplit('/').next()?.parse().ok()?;
            Some(CloudVersion {
                number: n,
                created: x["createTime"].as_str().map(str::to_string),
                creator: x["creationContext"]["creator"]["userId"]
                    .as_str()
                    .and_then(|s| s.parse().ok())
                    .or_else(|| x["creationContext"]["creator"]["userId"].as_i64()),
            })
        })
        .collect())
}

/// A version of the place as a file (kept in `cache_dir`: versions never change).
pub fn download_version(
    key: &str,
    place_id: i64,
    version: i64,
    cache_dir: &Path,
) -> anyhow::Result<PathBuf> {
    let out = cache_dir.join(format!("{place_id}-v{version}.rbxl"));
    if out.is_file() {
        return Ok(out);
    }
    std::fs::create_dir_all(cache_dir)?;
    let url = format!(
        "{}/asset-delivery-api/v1/assetId/{place_id}/version/{version}",
        crate::stats::api_base()
    );
    let a = agent(120);
    let mut r = a
        .get(&url)
        .header("x-api-key", key)
        .call()
        .context("cannot reach Roblox")?;
    let status = r.status().as_u16();
    let text = r.body_mut().read_to_string().unwrap_or_default();
    if status >= 400 {
        return Err(refused(status, &text, "legacy-asset (manage)"));
    }
    let v: Value = serde_json::from_str(&text).context("unexpected answer downloading")?;
    let location = v["location"]
        .as_str()
        .context("Roblox gave no download location")?;
    let mut r = a.get(location).call().context("cannot download")?;
    anyhow::ensure!(
        r.status().as_u16() < 400,
        "download of v{version} failed: HTTP {}",
        r.status()
    );
    let bytes = r
        .body_mut()
        .with_config()
        .limit(200 * 1024 * 1024)
        .read_to_vec()?;
    let bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
        use std::io::Read;
        let mut d = flate2::read::GzDecoder::new(&bytes[..]);
        let mut o = Vec::new();
        d.read_to_end(&mut o)
            .context("cannot unpack the download")?;
        o
    } else {
        bytes
    };
    anyhow::ensure!(
        bytes.starts_with(b"<roblox"),
        "v{version} did not download as a place file"
    );
    let tmp = out.with_extension("partial");
    std::fs::write(&tmp, &bytes)?;
    std::fs::rename(&tmp, &out)?;
    prune(cache_dir, 6);
    Ok(out)
}

/// Keeps the `keep` most recent downloads.
fn prune(dir: &Path, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "rbxl"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    files.sort();
    let n = files.len();
    for (_, p) in files.into_iter().take(n.saturating_sub(keep)) {
        let _ = std::fs::remove_file(p);
    }
}

fn compare(
    key: &str,
    place: i64,
    base: i64,
    latest: i64,
    to_send: &Path,
    cache: &Path,
) -> anyhow::Result<Vec<Lost>> {
    let base_f = download_version(key, place, base, cache)?;
    let cloud_f = download_version(key, place, latest, cache)?;
    let (b, c, w) = (
        read_place(&base_f)?,
        read_place(&cloud_f)?,
        read_place(to_send)?,
    );
    Ok(lost(&b, &c, &w))
}

// ------------------------------------------------------------------------------------ the diff

/// Instances by path (`Workspace/Boats/Boat<Model>`): how many, and the instance when the path is unique.
pub(crate) struct Index {
    pub(crate) count: HashMap<String, usize>,
    pub(crate) unique: HashMap<String, Ref>,
    pub(crate) class: HashMap<String, String>,
    /// Every instance at each path.
    pub(crate) all: HashMap<String, Vec<Ref>>,
}

pub(crate) fn is_script_class(c: &str) -> bool {
    SCRIPT_CLASSES.contains(&c)
}

/// Services whose contents are not part of the game (Studio and player state).
pub(crate) const SKIP_SERVICES: [&str; 6] = [
    "Players",
    "CoreGui",
    "Selection",
    "PluginGuiService",
    "TestService",
    "VersionControlService",
];

pub(crate) fn index(dom: &WeakDom) -> Index {
    let mut ix = Index {
        count: HashMap::new(),
        unique: HashMap::new(),
        class: HashMap::new(),
        all: HashMap::new(),
    };
    let mut stack: Vec<(Ref, String)> = dom
        .root()
        .children()
        .iter()
        .map(|r| (*r, String::new()))
        .collect();
    while let Some((r, parent)) = stack.pop() {
        let Some(i) = dom.get_by_ref(r) else { continue };
        if parent.is_empty() && SKIP_SERVICES.contains(&i.class.as_str()) {
            continue;
        }
        // Scripts may change class between code and place (Script/LocalScript…): one key for all.
        let class = if is_script_class(&i.class) {
            "Script*"
        } else {
            i.class.as_str()
        };
        let key = if parent.is_empty() {
            format!("{}<{class}>", i.name)
        } else {
            format!("{parent}/{}<{class}>", i.name)
        };
        ix.all.entry(key.clone()).or_default().push(r);
        let n = ix.count.entry(key.clone()).or_insert(0);
        *n += 1;
        if *n == 1 {
            ix.unique.insert(key.clone(), r);
            ix.class.insert(key.clone(), i.class.to_string());
        } else {
            ix.unique.remove(&key);
        }
        for c in i.children() {
            stack.push((*c, key.clone()));
        }
    }
    ix
}

/// Properties that differ between saves without anyone changing anything.
pub(crate) const VOLATILE: [&str; 9] = [
    "UniqueId",
    "HistoryId",
    "SourceAssetId",
    "ScriptGuid",
    "Capabilities",
    "DefinesCapabilities",
    "Tags",
    "RulesSchemaVersion",
    "AttributesSerialize",
];

/// A value as text, numbers rounded: Studio and RoVibe's writer do not encode floats alike
/// (`1.62844e-7` / `1.6284399e-7`).
pub(crate) fn canon(v: &Variant) -> String {
    fn r(x: f32) -> i64 {
        (x as f64 * 1000.0).round() as i64
    }
    fn v3(v: &rbx_dom_weak::types::Vector3) -> String {
        format!("{},{},{}", r(v.x), r(v.y), r(v.z))
    }
    match v {
        Variant::Float32(x) => r(*x).to_string(),
        Variant::Float64(x) => r(*x as f32).to_string(),
        Variant::Vector3(x) => v3(x),
        Variant::CFrame(c) => format!(
            "{}|{}|{}|{}",
            v3(&c.position),
            v3(&c.orientation.x),
            v3(&c.orientation.y),
            v3(&c.orientation.z)
        ),
        Variant::Vector2(x) => format!("{},{}", r(x.x), r(x.y)),
        Variant::Color3(c) => format!("{},{},{}", r(c.r), r(c.g), r(c.b)),
        other => format!("{other:?}"),
    }
}

/// `a` and `b` differ, over the properties both have (a property one writer does not write is no change).
pub(crate) fn differs(a: &rbx_dom_weak::Instance, b: &rbx_dom_weak::Instance) -> bool {
    if is_script_class(&a.class) {
        let src = rbx_dom_weak::ustr("Source");
        return match (a.properties.get(&src), b.properties.get(&src)) {
            (Some(x), Some(y)) => x != y,
            _ => false,
        };
    }
    a.properties.iter().any(|(k, va)| {
        if VOLATILE.contains(&k.as_str()) || matches!(va, Variant::Ref(_) | Variant::UniqueId(_)) {
            return false;
        }
        b.properties
            .get(k)
            .is_some_and(|vb| va != vb && canon(va) != canon(vb))
    })
}

pub(crate) fn parent_key(key: &str) -> Option<&str> {
    // The separator is the last '/' outside the class brackets; names may hold '/' only rarely and
    // a wrong split only changes how the report groups.
    let cut = key.rfind(">/").map(|i| i + 1)?;
    Some(&key[..cut])
}

pub(crate) fn display_path(key: &str) -> String {
    key.split(">/")
        .map(|seg| seg.rsplit_once('<').map(|(n, _)| n).unwrap_or(seg))
        .collect::<Vec<_>>()
        .join("/")
}

/// What `cloud` has that `base` did not (work done in the cloud) and `to_send` does not have either:
/// what an upload of `to_send` would erase. Grouped at the highest instance lost.
pub fn lost(base: &WeakDom, cloud: &WeakDom, to_send: &WeakDom) -> Vec<Lost> {
    let (b, c, w) = (index(base), index(cloud), index(to_send));
    let get = |ix: &Index, k: &str| ix.count.get(k).copied().unwrap_or(0);
    // Added in the cloud and missing from the place to send.
    let mut missing: BTreeMap<&str, usize> = BTreeMap::new();
    for (k, &cn) in &c.count {
        let (bn, wn) = (get(&b, k), get(&w, k));
        if cn > bn && cn > wn {
            missing.insert(k.as_str(), (cn - bn).min(cn - wn));
        }
    }
    let mut out = vec![];
    for (k, &n) in &missing {
        // Reported under its highest lost ancestor.
        let mut p = parent_key(k);
        let mut covered = false;
        while let Some(pk) = p {
            if missing.contains_key(pk) {
                covered = true;
                break;
            }
            p = parent_key(pk);
        }
        // A service Studio adds by itself (empty, at the top) is no work.
        if covered
            || (parent_key(k).is_none()
                && n == 1
                && !missing.keys().any(|x| x.starts_with(&format!("{k}/"))))
        {
            continue;
        }
        let prefix = format!("{k}/");
        let below: usize = missing
            .range::<str, _>((std::ops::Bound::Excluded(*k), std::ops::Bound::Unbounded))
            .take_while(|(kk, _)| kk.starts_with(&prefix))
            .map(|(_, n)| n)
            .sum();
        out.push(Lost {
            path: display_path(k),
            class: c.class.get(*k).cloned().unwrap_or_default(),
            kind: LostKind::Added,
            instances: n + below,
        });
    }
    // Changed in the cloud (paths unique in all three) and not the same in the place to send.
    let mut changed = vec![];
    for (k, cr) in &c.unique {
        let (Some(br), Some(wr)) = (b.unique.get(k), w.unique.get(k)) else {
            continue;
        };
        let (Some(ci), Some(bi), Some(wi)) = (
            cloud.get_by_ref(*cr),
            base.get_by_ref(*br),
            to_send.get_by_ref(*wr),
        ) else {
            continue;
        };
        if differs(ci, bi) && differs(ci, wi) {
            let class = c.class.get(k).cloned().unwrap_or_default();
            let kind = if is_script_class(&class) {
                LostKind::Script
            } else if class == "Terrain" {
                LostKind::Terrain
            } else {
                LostKind::Changed
            };
            changed.push(Lost {
                path: display_path(k),
                class,
                kind,
                instances: 1,
            });
        }
    }
    // One line per changed group: a change under a reported instance counts towards it.
    changed.sort_by(|a, b| a.path.cmp(&b.path));
    let mut grouped: Vec<Lost> = vec![];
    for l in changed {
        let under = |top: &Lost| l.path.starts_with(&format!("{}/", top.path));
        if let Some(top) = out.iter_mut().find(|t| under(t)) {
            if top.kind != LostKind::Added {
                top.instances += 1;
            }
            continue;
        }
        if let Some(top) = grouped.iter_mut().find(|t| under(t)) {
            top.instances += 1;
            continue;
        }
        grouped.push(l);
    }
    out.extend(grouped);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;

    fn place(build: impl FnOnce(&mut WeakDom, Ref)) -> WeakDom {
        let mut d = WeakDom::new(InstanceBuilder::new("DataModel"));
        let r = d.root_ref();
        build(&mut d, r);
        d
    }

    fn base(d: &mut WeakDom, r: Ref) {
        d.insert(
            r,
            InstanceBuilder::new("Workspace")
                .with_name("Workspace")
                .with_child(
                    InstanceBuilder::new("Part")
                        .with_name("Floor")
                        .with_property("Transparency", 0.0f32),
                )
                .with_child(InstanceBuilder::new("Model").with_name("Inn")),
        );
        d.insert(
            r,
            InstanceBuilder::new("ServerScriptService")
                .with_name("ServerScriptService")
                .with_child(
                    InstanceBuilder::new("Script")
                        .with_name("Main")
                        .with_property("Source", "print(1)"),
                ),
        );
    }

    #[test]
    fn cloud_work_missing_from_the_world_is_lost() {
        let b = place(base);
        // In the cloud: a folder of 3 parts, the floor made transparent, a script edited.
        let mut c = place(base);
        let ws = c.root().children()[0];
        c.insert(
            ws,
            InstanceBuilder::new("Folder")
                .with_name("BoatSkins")
                .with_children(
                    (0..3).map(|i| InstanceBuilder::new("Part").with_name(format!("Hull{i}"))),
                ),
        );
        let floor = c.get_by_ref(ws).unwrap().children()[0];
        c.get_by_ref_mut(floor)
            .unwrap()
            .properties
            .insert("Transparency".into(), Variant::Float32(0.5));
        let sss = c.root().children()[1];
        let main = c.get_by_ref(sss).unwrap().children()[0];
        c.get_by_ref_mut(main)
            .unwrap()
            .properties
            .insert("Source".into(), Variant::String("print(2)".into()));
        // The world meanwhile got its own model (not reported) and nothing of the cloud.
        let mut w = place(base);
        let wws = w.root().children()[0];
        w.insert(wws, InstanceBuilder::new("Model").with_name("NewDock"));

        let l = lost(&b, &c, &w);
        assert_eq!(l.len(), 3, "{l:#?}");
        assert_eq!(l[0].path, "Workspace/BoatSkins");
        assert_eq!(l[0].kind, LostKind::Added);
        assert_eq!(l[0].instances, 4);
        assert!(
            l.iter()
                .any(|x| x.path == "Workspace/Floor" && x.kind == LostKind::Changed)
        );
        assert!(
            l.iter()
                .any(|x| x.path == "ServerScriptService/Main" && x.kind == LostKind::Script)
        );

        // Once the world has the same work, nothing is lost.
        let l = lost(&b, &c, &c);
        assert!(l.is_empty(), "{l:#?}");
        // Work deleted in the world since the base is not cloud work.
        let l = lost(&c, &c, &b);
        assert!(l.is_empty(), "{l:#?}");
    }

    fn game(conn: &Connection) -> Game {
        conn.execute(
            "INSERT INTO game (slug, name, environment, folder_name, place_id, created_at, updated_at)
             VALUES ('boat', 'Boat', 'main', 'Boat', 77, 0, 0)",
            [],
        )
        .unwrap();
        Game {
            id: conn.last_insert_rowid(),
            slug: "boat".into(),
            name: "Boat".into(),
            environment: "main".into(),
            folder_name: "Boat".into(),
            folder_overrides: Default::default(),
            repo_path: None,
            universe_id: None,
            place_id: Some(77),
            world_path: None,
            notes: None,
            language: None,
            color: None,
            created_at: 0,
            updated_at: 0,
            archived_at: None,
            owner: None,
        }
    }

    #[test]
    fn without_versions_cloud_sessions_since_the_last_upload_block() {
        let conn = crate::db::open_in_memory().unwrap();
        let g = game(&conn);
        let probe = Probe {
            key: None,
            to_send: None,
            cache_dir: std::env::temp_dir(),
        };
        // Never uploaded, no cloud session: nothing to lose.
        let c = check(&conn, &g, &probe).unwrap();
        assert!(!c.blocked, "{c:?}");
        // An upload (v12, at t=100), then a Studio session on the cloud place.
        conn.execute(
            "INSERT INTO journal (at, actor, game_id, action, detail) VALUES (100, 'user', ?1, 'place.published', '{\"version\":12}')",
            [g.id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO studio_session (game_id, kind, studio_id, opened_at, closed_at, holder) VALUES (?1, 'cloud', 's', 50, 90, 'agent:boat-1')",
            [g.id],
        )
        .unwrap();
        let c = check(&conn, &g, &probe).unwrap();
        assert_eq!(c.rovibe_version, Some(12));
        assert!(!c.blocked, "a session before the upload: {c:?}");
        conn.execute(
            "INSERT INTO studio_session (game_id, kind, studio_id, opened_at, closed_at, holder) VALUES (?1, 'cloud', 's', 150, 200, 'agent:boat-2')",
            [g.id],
        )
        .unwrap();
        let c = check(&conn, &g, &probe).unwrap();
        assert!(c.blocked, "{c:?}");
        assert!(c.summary.contains("agent:boat-2"), "{}", c.summary);
        assert!(c.refusal().contains("world file"));
        // The user accepts the cloud as it is (v15): sessions before that no longer count.
        conn.execute(
            "INSERT INTO journal (at, actor, game_id, action, detail) VALUES (300, 'user', ?1, 'cloud.accepted', '{\"version\":15}')",
            [g.id],
        )
        .unwrap();
        let c = check(&conn, &g, &probe).unwrap();
        assert!(!c.blocked, "{c:?}");
        assert_eq!(c.base_version(), Some(15));
        // Sessions of agents RoVibe watches, not saved: uploads and tests only, they change nothing.
        for (open, close) in [(310, Some(320)), (330, None)] {
            conn.execute(
                "INSERT INTO studio_session (game_id, kind, studio_id, opened_at, closed_at, holder, changed)
                 VALUES (?1, 'cloud', 's', ?2, ?3, 'agent:boat-3', 0)",
                rusqlite::params![g.id, open, close],
            )
            .unwrap();
        }
        let c = check(&conn, &g, &probe).unwrap();
        assert!(!c.blocked, "{c:?}");
        assert!(
            c.summary.starts_with("in step: 2 Studio sessions"),
            "{}",
            c.summary
        );
        // Without the key's permission, the window and refusals say what to add to it.
        assert!(c.key_hint().unwrap().contains("Legacy Assets"), "{c:?}");
        // One of them saved the place: it counts again.
        conn.execute(
            "UPDATE studio_session SET changed = 1 WHERE opened_at = 330",
            [],
        )
        .unwrap();
        let c = check(&conn, &g, &probe).unwrap();
        assert!(c.blocked && c.summary.contains("agent:boat-3"), "{c:?}");
    }

    #[test]
    fn a_complete_merge_moves_the_base_a_partial_one_does_not() {
        let conn = crate::db::open_in_memory().unwrap();
        let g = game(&conn);
        let log = |at: i64, action: &str, detail: &str| {
            conn.execute(
                "INSERT INTO journal (at, actor, game_id, action, detail) VALUES (?1, 'system', ?2, ?3, ?4)",
                rusqlite::params![at, g.id, action, detail],
            )
            .unwrap();
        };
        log(100, "place.saved", r#"{"version":12}"#);
        log(200, "cloud.merged", r#"{"version":14}"#);
        log(
            300,
            "cloud.merged",
            r#"{"cloud_version":16,"remaining":[1]}"#,
        );
        assert_eq!(accepted_version(&conn, g.id).unwrap(), Some((14, 200)));
    }

    #[test]
    fn report_paths() {
        assert_eq!(
            display_path("Workspace<Workspace>/BoatSkins<Folder>/Hull<Part>"),
            "Workspace/BoatSkins/Hull"
        );
        assert_eq!(
            parent_key("Workspace<Workspace>/BoatSkins<Folder>"),
            Some("Workspace<Workspace>")
        );
        assert_eq!(parent_key("Workspace<Workspace>"), None);
    }
}

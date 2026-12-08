//! The Roblox account RoVibe works for: name, display name and avatar headshot, shown in the window.
//!
//! The account is `[roblox] account` (a username or a user id). Left empty, it is the user who owns
//! the first configured API key (`authorizedUserId` from `POST /api-keys/v1/introspect`). Only public
//! endpoints are used for the profile (users.roblox.com, thumbnails.roblox.com): no cookie, no key.
//! The answer and the headshot are cached in `<state>/account/` and refreshed after [`MAX_AGE_S`].

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Config;
use crate::paths::Paths;
use crate::secrets;

/// The cached profile is fetched again after this long (avatars change).
pub const MAX_AGE_S: u64 = 12 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Account {
    pub id: i64,
    /// Username (`@name`).
    pub name: String,
    pub display_name: String,
    /// The headshot PNG, once Roblox has rendered it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headshot: Option<PathBuf>,
    /// Where the account came from: `config` or `key:<name>`.
    pub source: String,
    /// Unix seconds of the last successful fetch.
    pub fetched_at: u64,
}

impl Account {
    pub fn profile_url(&self) -> String {
        format!("https://www.roblox.com/users/{}/profile", self.id)
    }
}

#[derive(Serialize, Deserialize)]
struct Cache {
    /// What the account was looked up from (`config:<value>` or `key:<name>`), to notice changes.
    query: String,
    account: Account,
}

fn dir(paths: &Paths) -> PathBuf {
    paths.state_dir.join("account")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// `https://<sub>.roblox.com`, or `$ROVIBE_ROBLOX_WEB/<sub>` (tests).
fn host(sub: &str) -> String {
    match std::env::var("ROVIBE_ROBLOX_WEB")
        .ok()
        .filter(|s| !s.is_empty())
    {
        Some(base) => format!("{}/{sub}", base.trim_end_matches('/')),
        None => format!("https://{sub}.roblox.com"),
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn json_of(
    r: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    what: &str,
) -> anyhow::Result<Value> {
    let mut r = r.with_context(|| format!("{what}: no answer from Roblox"))?;
    let status = r.status().as_u16();
    let text = r.body_mut().read_to_string().unwrap_or_default();
    if !(200..300).contains(&status) {
        bail!(
            "{what}: Roblox answered {status} {}",
            text.chars().take(160).collect::<String>()
        );
    }
    serde_json::from_str(&text).with_context(|| format!("{what}: unreadable answer"))
}

/// Looks up a username or a user id: `(id, name, display name)`.
pub fn lookup(query: &str) -> anyhow::Result<(i64, String, String)> {
    let q = query.trim().trim_start_matches('@');
    if q.is_empty() {
        bail!("no Roblox account given");
    }
    let a = agent();
    let v = if let Ok(id) = q.parse::<i64>() {
        json_of(
            a.get(&format!("{}/v1/users/{id}", host("users"))).call(),
            "user lookup",
        )?
    } else {
        let v = json_of(
            a.post(&format!("{}/v1/usernames/users", host("users")))
                .header("Content-Type", "application/json")
                .send_json(json!({ "usernames": [q], "excludeBannedUsers": false })),
            "username lookup",
        )?;
        let first = v["data"][0].clone();
        if first.is_null() {
            bail!("no Roblox user is named « {q} »");
        }
        first
    };
    let id = v["id"].as_i64().context("Roblox gave no user id")?;
    let name = v["name"].as_str().unwrap_or_default().to_string();
    let display = v["displayName"].as_str().unwrap_or(&name).to_string();
    Ok((id, name, display))
}

/// The user who owns the first configured API key, and that key's name.
fn from_keys(paths: &Paths) -> Option<(i64, String)> {
    for (name, _) in secrets::KEYS {
        let Ok(Some((key, _))) = secrets::get(paths, name) else {
            continue;
        };
        let owner = crate::stats::Client::new(&key)
            .introspect()
            .ok()
            .and_then(|v| v["authorizedUserId"].as_i64());
        if let Some(id) = owner {
            return Some((id, name.to_string()));
        }
    }
    None
}

/// Downloads the square headshot (150×150 PNG) into `dir`; `None` while Roblox is still rendering it.
fn fetch_headshot(id: i64, dir: &Path) -> anyhow::Result<Option<PathBuf>> {
    let a = agent();
    let v = json_of(
        a.get(&format!(
            "{}/v1/users/avatar-headshot?userIds={id}&size=150x150&format=Png&isCircular=false",
            host("thumbnails")
        ))
        .call(),
        "avatar headshot",
    )?;
    let item = &v["data"][0];
    let (Some("Completed"), Some(url)) = (item["state"].as_str(), item["imageUrl"].as_str()) else {
        return Ok(None);
    };
    let mut r = a.get(url).call().context("downloading the headshot")?;
    if r.status().as_u16() != 200 {
        bail!("downloading the headshot: {}", r.status());
    }
    let bytes = r
        .body_mut()
        .with_config()
        .limit(4 << 20)
        .read_to_vec()
        .context("downloading the headshot")?;
    if !bytes.starts_with(b"\x89PNG") {
        bail!("the headshot is not a PNG");
    }
    let path = dir.join(format!("headshot-{id}.png"));
    crate::util::write_atomic(&path, &bytes)?;
    Ok(Some(path))
}

fn read_cache(paths: &Paths) -> Option<Cache> {
    let text = std::fs::read_to_string(dir(paths).join("account.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// The cached account, without any network call (`None` when the setting changed since).
pub fn cached(paths: &Paths, cfg: &Config) -> Option<Account> {
    let c = read_cache(paths)?;
    let setting = cfg.roblox.account.trim();
    let ok = if setting.is_empty() {
        c.query.starts_with("key:")
    } else {
        c.query == format!("config:{setting}")
    };
    ok.then_some(c.account)
}

/// The account, from the cache when it is fresh, else from Roblox (a stale cache is kept when Roblox
/// cannot be reached). `None`: no account set and no API key to find one with.
pub fn current(paths: &Paths, cfg: &Config, refresh: bool) -> anyhow::Result<Option<Account>> {
    let old = cached(paths, cfg);
    let fresh = old.as_ref().is_some_and(|a| {
        now().saturating_sub(a.fetched_at) < MAX_AGE_S
            && a.headshot.as_ref().is_some_and(|p| p.exists())
    });
    if fresh && !refresh {
        return Ok(old);
    }
    match fetch(paths, cfg) {
        Ok(a) => Ok(a),
        Err(e) => match old {
            Some(a) => Ok(Some(a)),
            None => Err(e),
        },
    }
}

fn fetch(paths: &Paths, cfg: &Config) -> anyhow::Result<Option<Account>> {
    let setting = cfg.roblox.account.trim().to_string();
    let (query, source, (id, name, display_name)) = if setting.is_empty() {
        let Some((id, key)) = from_keys(paths) else {
            return Ok(None);
        };
        (
            format!("key:{key}"),
            format!("key:{key}"),
            lookup(&id.to_string())?,
        )
    } else {
        (
            format!("config:{setting}"),
            "config".to_string(),
            lookup(&setting)?,
        )
    };
    let d = dir(paths);
    std::fs::create_dir_all(&d)?;
    // A headshot Roblox is still rendering is not an error: the next refresh gets it.
    let headshot = fetch_headshot(id, &d).unwrap_or(None).or_else(|| {
        let p = d.join(format!("headshot-{id}.png"));
        p.exists().then_some(p)
    });
    let account = Account {
        id,
        name,
        display_name,
        headshot,
        source,
        fetched_at: now(),
    };
    let text = serde_json::to_string_pretty(&Cache {
        query,
        account: account.clone(),
    })?;
    crate::util::write_atomic(&d.join("account.json"), text.as_bytes())?;
    Ok(Some(account))
}

/// Sets `[roblox] account` after checking it exists on Roblox (empty: back to the API key's owner).
pub fn set(paths: &Paths, cfg: &mut Config, value: &str) -> anyhow::Result<Option<Account>> {
    let v = value.trim().trim_start_matches('@').to_string();
    if !v.is_empty() {
        lookup(&v)?;
    }
    cfg.roblox.account = v;
    cfg.save(&paths.config_file())?;
    current(paths, cfg, true)
}

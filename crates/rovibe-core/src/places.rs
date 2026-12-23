//! Uploading a place file to Roblox as a new version (plan §8).
//!
//! Roblox's Assets API (`PATCH /assets/v1/assets/{placeId}`, multipart) creates a version that is either
//! *Saved* (players never see it, permission `universe-places:write`) or *Published* (players get it,
//! permission `universe:publish`). Which one is a type parameter: this crate only defines [`Saved`].
//! The live kind is defined in the window's crate, which the `rovibe` binary (CLI, MCP server, gateway)
//! does not depend on, so no code path of `rovibe` can publish to players (tests: `no_agent_publish`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Serialize;
use serde_json::Value;

use crate::config::Config;
use crate::games::{self, Game};

/// What kind of version an upload creates.
pub trait VersionKind {
    /// Sent as `published` in the upload request.
    const PUBLISHED: bool;
    /// For messages and the journal.
    const LABEL: &'static str;
    /// The key (see [`crate::secrets`]) used by default for this kind.
    const KEY: &'static str;
}

/// A version players do not see (`published: false`). The only kind this crate can create.
pub struct Saved;

impl VersionKind for Saved {
    const PUBLISHED: bool = false;
    const LABEL: &'static str = "saved";
    const KEY: &'static str = "agent-save";
}

#[derive(Debug, Clone, Serialize)]
pub struct Uploaded {
    pub game: String,
    pub place_id: i64,
    pub file: PathBuf,
    pub size_bytes: u64,
    /// Scripts in the uploaded place.
    pub scripts: usize,
    /// The Rojo project merged into the world before sending (see [`crate::place_build`]).
    pub code: Option<PathBuf>,
    /// The world file, when `file` is the world with its code merged in.
    pub world: PathBuf,
    /// The merged place was reused (neither the world nor the code changed since the last upload).
    pub reused: bool,
    /// The new version number (`revisionId`), when Roblox gives it.
    pub version: Option<String>,
    pub published: bool,
    /// What the check for work only in the cloud found ([`crate::drift`]); None when it is off.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud: Option<crate::drift::Check>,
    /// The user chose to erase work found only in the cloud.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub overwrote_cloud: bool,
    /// When the world file was last changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world_modified_at: Option<i64>,
}

/// Choices of whoever uploads.
#[derive(Debug, Clone, Copy, Default)]
pub struct UploadOpts {
    /// Send even if the cloud place has work the world does not have (the user only: agents never set it).
    pub overwrite_cloud: bool,
}

/// When a file was last changed (seconds since the epoch).
pub fn modified_at(f: &Path) -> Option<i64> {
    std::fs::metadata(f)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

/// The file to upload: `file`, or the game's world file. Checks the extension and the size limits.
pub fn place_file(cfg: &Config, g: &Game, file: Option<&Path>) -> anyhow::Result<(PathBuf, u64)> {
    let f = match file {
        Some(f) => f.to_path_buf(),
        None => games::world_file(cfg, g).with_context(|| {
            format!(
                "« {} » has no world file: give --file, or set one with rovibe game edit {} --world <file>",
                g.name, g.slug
            )
        })?,
    };
    let ext = f
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if ext != "rbxl" && ext != "rbxlx" {
        bail!("{} is not a place file (.rbxl or .rbxlx)", f.display());
    }
    let size = std::fs::metadata(&f)
        .with_context(|| format!("no place file at {}", f.display()))?
        .len();
    if crate::worlds::size_verdict(cfg, size) == crate::worlds::SizeVerdict::TooBig {
        bail!(
            "{} is {:.0} MB, over the limit of {} MB (studio.world_max_mb)",
            f.display(),
            size as f64 / 1048576.0,
            cfg.studio.world_max_mb
        );
    }
    Ok((f, size))
}

/// The JSON of the multipart `request` part.
pub fn request_json<K: VersionKind>(place_id: i64) -> String {
    serde_json::json!({ "assetId": place_id, "assetType": "Place", "published": K::PUBLISHED })
        .to_string()
}

/// Uploads `file` (default: the world with the game's code merged in, [`crate::place_build::prepare`])
/// as a new version of the game's place, of kind `K`, with `key`. A place without scripts is refused, and
/// so is one that would erase work saved only in the cloud place ([`crate::drift`]) unless
/// `opts.overwrite_cloud`.
pub fn upload<K: VersionKind>(
    paths: &crate::Paths,
    cfg: &Config,
    g: &Game,
    file: Option<&Path>,
    key: &str,
    opts: UploadOpts,
) -> anyhow::Result<Uploaded> {
    let place_id = g.place_id.with_context(|| {
        format!(
            "« {} » has no place id: rovibe game edit {} --place <id>",
            g.name, g.slug
        )
    })?;
    let prepared = crate::place_build::prepare(paths, cfg, g, file)?;
    let file = prepared.file.clone();
    let world_file = prepared.world.clone();
    let cloud = crate::drift::run(paths, cfg, g, &file)?;
    if let Some(c) = cloud.as_ref().filter(|c| c.blocked) {
        if !opts.overwrite_cloud {
            bail!("{}", c.refusal());
        }
    }
    let mut body = std::fs::read(&file)?;
    let xml = file
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("rbxlx"));
    if xml {
        // Roblox has been seen rejecting XML places that end with a newline.
        while body.last().is_some_and(|b| b.is_ascii_whitespace()) {
            body.pop();
        }
    }
    let boundary = format!("rovibe-{:016x}", rand_u64());
    let mut form = Vec::with_capacity(body.len() + 512);
    form.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"request\"\r\nContent-Type: application/json\r\n\r\n{}\r\n",
            request_json::<K>(place_id)
        )
        .as_bytes(),
    );
    form.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"fileContent\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
            if xml { "place.rbxlx" } else { "place.rbxl" },
            if xml { "application/xml" } else { "application/octet-stream" }
        )
        .as_bytes(),
    );
    form.extend_from_slice(&body);
    form.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    let base = crate::stats::api_base();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(300)))
        .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let url = format!("{base}/assets/v1/assets/{place_id}");
    let r = agent
        .patch(&url)
        .header("x-api-key", key)
        .header(
            "Content-Type",
            &format!("multipart/form-data; boundary={boundary}"),
        )
        .send(&form[..])
        .context("cannot reach Roblox")?;
    let mut v = answer(r, K::LABEL)?;
    // A long upload is an operation to poll.
    let mut waited = 0.0;
    while v["done"] != true && v["response"].is_null() {
        let Some(path) = v["path"].as_str().filter(|p| p.starts_with("operations/")) else {
            break;
        };
        if waited > 120.0 {
            bail!("Roblox did not finish the upload in 2 minutes ({path})");
        }
        std::thread::sleep(Duration::from_secs(1));
        waited += 1.0;
        let r = agent
            .get(&format!("{base}/assets/v1/{path}"))
            .header("x-api-key", key)
            .call()
            .context("cannot reach Roblox")?;
        v = answer(r, K::LABEL)?;
    }
    if let Some(e) = v.get("error").filter(|e| e.is_object()) {
        bail!(
            "Roblox refused the {} version: {}",
            K::LABEL,
            e["message"].as_str().unwrap_or("unknown error")
        );
    }
    let res = &v["response"];
    let version = match &res["revisionId"] {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    };
    Ok(Uploaded {
        game: g.slug.clone(),
        place_id,
        file,
        size_bytes: prepared.size_bytes,
        scripts: prepared.scripts,
        code: prepared.code,
        world: prepared.world,
        reused: prepared.reused,
        version,
        published: res["isPublished"].as_bool().unwrap_or(K::PUBLISHED),
        overwrote_cloud: opts.overwrite_cloud && cloud.as_ref().is_some_and(|c| c.blocked),
        cloud,
        world_modified_at: modified_at(&world_file),
    })
}

/// Uploads a version players do not see, with the `agent-save` key.
pub fn publish_saved(
    paths: &crate::Paths,
    cfg: &Config,
    g: &Game,
    file: Option<&Path>,
    opts: UploadOpts,
) -> anyhow::Result<Uploaded> {
    let (key, _) = crate::secrets::get(paths, Saved::KEY)?.with_context(|| {
        "no `agent-save` key: create one on create.roblox.com › Open Cloud › API Keys with the \
         universe-places system (write) for this experience, then `rovibe stats key set agent-save` \
         or the window's menu › API keys…"
    })?;
    upload::<Saved>(paths, cfg, g, file, &key, opts)
}

/// The place id in a Roblox link (`https://www.roblox.com/games/123/Name`, `…/games/start?placeId=123`,
/// a Creator Dashboard link `…/experiences/<universe>/places/123/…`) or a bare number.
pub fn place_id_from(text: &str) -> Option<i64> {
    let t = text.trim();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        return t.parse().ok();
    }
    let digits_after = |marker: &str| -> Option<i64> {
        let i = t.find(marker)? + marker.len();
        let d: String = t[i..].chars().take_while(|c| c.is_ascii_digit()).collect();
        d.parse().ok()
    };
    digits_after("placeId=")
        .or_else(|| digits_after("/places/"))
        .or_else(|| digits_after("/games/"))
}

/// The universe (experience) id in a Creator Dashboard link (`…/experiences/<universe>/…`) or a
/// `universeId=` parameter.
pub fn universe_id_from(text: &str) -> Option<i64> {
    ["/experiences/", "universeId=", "universeid="]
        .iter()
        .find_map(|marker| {
            let i = text.find(marker)? + marker.len();
            let d: String = text[i..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            d.parse().ok()
        })
}

/// `https://<host>.roblox.com`, or the test server of `ROVIBE_ROBLOX_API` when set.
fn web_base(host: &str) -> String {
    match std::env::var("ROVIBE_ROBLOX_API") {
        Ok(v) if !v.is_empty() => v.trim_end_matches('/').to_string(),
        _ => format!("https://{host}.roblox.com"),
    }
}

fn public_get(url: &str) -> anyhow::Result<(u16, Value)> {
    public_get_within(url, Duration::from_secs(15))
}

fn public_get_within(url: &str, timeout: Duration) -> anyhow::Result<(u16, Value)> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut r = agent.get(url).call().context("cannot reach Roblox")?;
    let status = r.status().as_u16();
    let v: Value = serde_json::from_str(&r.body_mut().read_to_string().unwrap_or_default())
        .unwrap_or(Value::Null);
    Ok((status, v))
}

/// The universe a place belongs to (public endpoint, no key needed). `None` when no place has this
/// id (Roblox answers `{"universeId": null}`).
pub fn universe_of(place_id: i64) -> anyhow::Result<Option<i64>> {
    universe_of_within(place_id, Duration::from_secs(15))
}

pub fn universe_of_within(place_id: i64, timeout: Duration) -> anyhow::Result<Option<i64>> {
    let (status, v) = public_get_within(
        &format!(
            "{}/universes/v1/places/{place_id}/universe",
            crate::stats::api_base()
        ),
        timeout,
    )?;
    if status >= 400 && status != 404 && status != 400 {
        bail!("Roblox answered HTTP {status} for place {place_id}");
    }
    Ok(v["universeId"]
        .as_i64()
        .or_else(|| v["UniverseId"].as_i64()))
}

/// The start place of a universe (public endpoint, no key needed, private games too). `None` when no
/// universe has this id.
pub fn root_place_of(universe_id: i64) -> anyhow::Result<Option<i64>> {
    Ok(universe_info(universe_id)?["rootPlaceId"]
        .as_i64()
        .filter(|p| *p > 0))
}

/// What Roblox's public developer API says of an experience (`rootPlaceId`, `creatorType` User|Group,
/// `creatorTargetId`, `name`…); private experiences included. Null fields when it does not know it.
pub fn universe_info(universe_id: i64) -> anyhow::Result<Value> {
    universe_info_within(universe_id, Duration::from_secs(15))
}

pub fn universe_info_within(universe_id: i64, timeout: Duration) -> anyhow::Result<Value> {
    let (status, v) = public_get_within(
        &format!("{}/v1/universes/{universe_id}", web_base("develop")),
        timeout,
    )?;
    if status >= 500 || status == 429 {
        bail!("Roblox answered HTTP {status} for experience {universe_id}");
    }
    Ok(v)
}

/// What anyone sees of a public experience: players now, visits, favourites, likes and dislikes.
pub fn public_numbers(universe_id: i64) -> anyhow::Result<Value> {
    let base = web_base("games");
    let one = |path: &str| -> anyhow::Result<Value> {
        let (status, v) = public_get(&format!("{base}{path}?universeIds={universe_id}"))?;
        if status >= 400 {
            bail!("Roblox answered HTTP {status}");
        }
        Ok(v["data"][0].clone())
    };
    let g = one("/v1/games")?;
    if g.is_null() {
        bail!("not public: Roblox shows no numbers");
    }
    let votes = one("/v1/games/votes").unwrap_or(Value::Null);
    let (up, down) = (votes["upVotes"].as_i64(), votes["downVotes"].as_i64());
    Ok(serde_json::json!({
        "playing": g["playing"], "visits": g["visits"], "favorites": g["favoritedCount"],
        "genre": g["genre_l1"], "max_players": g["maxPlayers"], "likes": up, "dislikes": down,
        "liked_percent": match (up, down) {
            (Some(u), Some(d)) if u + d > 0 => Some(100 * u / (u + d)),
            _ => None,
        },
    }))
}

/// Place and universe ids from what the user pasted: a game page link, a Creator Hub link (an
/// experience or one of its places), a place id or a universe (experience) id. What the text does not
/// hold is looked up on Roblox.
pub fn resolve_link(text: &str) -> anyhow::Result<(i64, i64)> {
    let t = text.trim();
    let bare = !t.is_empty() && t.chars().all(|c| c.is_ascii_digit());
    match (place_id_from(t), universe_id_from(t)) {
        (Some(p), Some(u)) => Ok((p, u)),
        (None, Some(u)) => {
            let p = root_place_of(u)?.with_context(|| format!("Roblox knows no experience {u}"))?;
            Ok((p, u))
        }
        (Some(n), None) => {
            if let Some(u) = universe_of(n)? {
                return Ok((n, u));
            }
            // A bare number that is no place: maybe the experience (universe) id.
            if bare {
                if let Some(p) = root_place_of(n)? {
                    return Ok((p, n));
                }
                bail!("Roblox knows no place or experience {n}");
            }
            bail!("Roblox knows no place {n}")
        }
        (None, None) => bail!("no place or experience id in « {t} »"),
    }
}

fn answer(mut r: ureq::http::Response<ureq::Body>, label: &str) -> anyhow::Result<Value> {
    let status = r.status().as_u16();
    let text = r.body_mut().read_to_string().unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status >= 400 {
        let msg = v["message"]
            .as_str()
            .or_else(|| v["error"]["message"].as_str())
            .or_else(|| v["errors"][0]["message"].as_str())
            .map(str::to_string)
            .unwrap_or_else(|| text.chars().take(200).collect());
        match status {
            401 | 403 => bail!(
                "Roblox refused the key ({status}): {msg}. A {label} version needs a key created from your own \
                 account (group keys cannot) with {} for this experience",
                if label == "saved" {
                    "the universe-places system, write operation"
                } else {
                    "the universe system, publish operation, and the universe-places system, write operation"
                }
            ),
            _ => bail!("HTTP {status}: {msg}"),
        }
    }
    Ok(v)
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    h.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_give_place_ids() {
        assert_eq!(place_id_from(" 7654321098 "), Some(7654321098));
        assert_eq!(
            place_id_from("https://www.roblox.com/games/920587237/My-Game"),
            Some(920587237)
        );
        assert_eq!(
            place_id_from("https://www.roblox.com/games/start?placeId=1818&launchData=x"),
            Some(1818)
        );
        let dash = "https://create.roblox.com/dashboard/creations/experiences/1234567890/places/7654321098/configure";
        assert_eq!(place_id_from(dash), Some(7654321098));
        assert_eq!(universe_id_from(dash), Some(1234567890));
        assert_eq!(place_id_from("my game"), None);
        let hub = "https://create.roblox.com/dashboard/creations/experiences/1234567890/overview";
        assert_eq!(place_id_from(hub), None);
        assert_eq!(universe_id_from(hub), Some(1234567890));
        assert_eq!(universe_id_from("x?universeId=42&y"), Some(42));
    }

    /// A tiny fake Roblox: answers each request with the body chosen from the path.
    fn fake_roblox(answer: fn(&str) -> &'static str) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Write};
            for s in l.incoming().flatten() {
                let mut line = String::new();
                let mut r = BufReader::new(&s);
                r.read_line(&mut line).unwrap();
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap() == 0 || h == "\r\n" {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                let body = answer(&path);
                let mut s = &s;
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn ids_or_links_resolve_both_ids() {
        let base = fake_roblox(|path| match path {
            "/universes/v1/places/7654321098/universe" => r#"{"universeId":1234567890}"#,
            "/universes/v1/places/1234567890/universe" => r#"{"universeId":null}"#,
            "/v1/universes/1234567890" => r#"{"id":1234567890,"rootPlaceId":7654321098}"#,
            "/universes/v1/places/5/universe" => r#"{"universeId":null}"#,
            _ => r#"{"errors":[{"code":0,"message":"NotFound"}]}"#,
        });
        // SAFETY: the only test of this crate that reads ROVIBE_ROBLOX_API.
        unsafe { std::env::set_var("ROVIBE_ROBLOX_API", &base) };
        let both = Some((7654321098, 1234567890));
        assert_eq!(resolve_link("7654321098").ok(), both); // place id
        assert_eq!(resolve_link("1234567890").ok(), both); // universe id
        assert_eq!(
            resolve_link("https://www.roblox.com/games/7654321098/My-Game").ok(),
            both
        );
        assert_eq!(
            resolve_link(
                "https://create.roblox.com/dashboard/creations/experiences/1234567890/overview"
            )
            .ok(),
            both
        );
        assert!(resolve_link("5").is_err());
        unsafe { std::env::remove_var("ROVIBE_ROBLOX_API") };
    }

    #[test]
    fn saved_request_is_never_published() {
        let j: Value = serde_json::from_str(&request_json::<Saved>(42)).unwrap();
        assert_eq!(j["published"], false);
        assert_eq!(j["assetType"], "Place");
        assert_eq!(j["assetId"], 42);
    }
}

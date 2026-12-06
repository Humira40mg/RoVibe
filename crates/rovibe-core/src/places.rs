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
    /// The new version number (`revisionId`), when Roblox gives it.
    pub version: Option<String>,
    pub published: bool,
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

/// Uploads `file` as a new version of the game's place, of kind `K`, with `key`.
pub fn upload<K: VersionKind>(
    cfg: &Config,
    g: &Game,
    file: Option<&Path>,
    key: &str,
) -> anyhow::Result<Uploaded> {
    let place_id = g.place_id.with_context(|| {
        format!(
            "« {} » has no place id: rovibe game edit {} --place <id>",
            g.name, g.slug
        )
    })?;
    let (file, size) = place_file(cfg, g, file)?;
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
        size_bytes: size,
        version,
        published: res["isPublished"].as_bool().unwrap_or(K::PUBLISHED),
    })
}

/// Uploads a version players do not see, with the `agent-save` key.
pub fn publish_saved(
    paths: &crate::Paths,
    cfg: &Config,
    g: &Game,
    file: Option<&Path>,
) -> anyhow::Result<Uploaded> {
    let (key, _) = crate::secrets::get(paths, Saved::KEY)?.with_context(|| {
        "no `agent-save` key: create one on create.roblox.com › Open Cloud › API Keys with the \
         universe-places system (write) for this experience, then `rovibe stats key set agent-save` \
         or the window's menu › API keys…"
    })?;
    upload::<Saved>(cfg, g, file, &key)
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
    fn saved_request_is_never_published() {
        let j: Value = serde_json::from_str(&request_json::<Saved>(42)).unwrap();
        assert_eq!(j["published"], false);
        assert_eq!(j["assetType"], "Place");
        assert_eq!(j["assetId"], 42);
    }
}

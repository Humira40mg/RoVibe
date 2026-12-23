//! Open Cloud actions agents may ask for with the optional `agent-cloud` key: run Luau in the cloud on a place
//! (tests), the experience's game events, and its icon and detail-page thumbnails. Every call here changes or
//! reads the experience on Roblox, so the matching MCP tools need the `cloud` right, or the user's yes each time.
//! Nothing here publishes a place (plan §8). The rest of Open Cloud is in [`crate::cloudapi`].
//!
//! Endpoints (create.roblox.com/docs/cloud):
//! - Luau Execution: `POST /cloud/v2/universes/{u}/places/{p}[/versions/{v}]/luau-execution-session-tasks`,
//!   poll the task's path, then its `/logs` (`universe.place.luau-execution-session:write`).
//! - Game events: `/virtual-events/v3/universes/{u}/game-events`, `/virtual-events/v3/game-events/{id}`
//!   (`universe.event:read`, `universe.event:write`).
//! - Icon and thumbnails: `POST /assets/v1/assets` (image upload), `GET|PATCH /assets/v1/assets/{placeId}` with
//!   `readMask`/`updateMask` `previews` or `icon` (`asset:read`, `asset:write`).

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::Paths;
use crate::games::Game;

/// The key name in [`crate::secrets`].
pub const KEY: &str = "agent-cloud";

/// The `agent-cloud` key, or how to get one.
pub fn key(paths: &Paths) -> anyhow::Result<String> {
    match crate::secrets::get(paths, KEY)? {
        Some((k, _)) => Ok(k),
        None => bail!(
            "no `{KEY}` key: the user makes one from RoVibe's window (menu › API keys… › Cloud actions for agents › \
             Create on Roblox: the permissions are ticked for them) and pastes it there, or uses \
             `rovibe cloud key` then `rovibe stats key set {KEY}`"
        ),
    }
}

/// The experience and place of a game (the experience is looked up when only the place is known).
pub fn ids(g: &Game) -> anyhow::Result<(i64, i64)> {
    let place = g.place_id.with_context(|| {
        format!(
            "« {} » has no place id: rovibe game edit {} --link <its Roblox link>",
            g.name, g.slug
        )
    })?;
    let universe = match g.universe_id {
        Some(u) => u,
        None => crate::places::universe_of(place)?
            .with_context(|| format!("Roblox does not know place {place}"))?,
    };
    Ok((universe, place))
}

pub struct Api {
    base: String,
    key: String,
    agent: ureq::Agent,
}

fn boundary() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    format!("rovibe-{:016x}", h.finish())
}

/// A file sent in a form.
pub struct FilePart {
    pub field: String,
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

/// What a request carries.
pub enum Body {
    Json(Value),
    /// Fields (objects and lists as JSON parts, the rest as text), then files.
    Form(serde_json::Map<String, Value>, Vec<FilePart>),
}

/// A multipart body and its content type.
fn multipart(fields: &serde_json::Map<String, Value>, files: &[FilePart]) -> (String, Vec<u8>) {
    let b = boundary();
    let mut out: Vec<u8> = vec![];
    for (k, v) in fields {
        let (kind, text) = match v {
            Value::Null => continue,
            Value::String(s) => ("", s.clone()),
            Value::Object(_) | Value::Array(_) => {
                ("Content-Type: application/json\r\n", v.to_string())
            }
            _ => ("", v.to_string()),
        };
        out.extend_from_slice(
            format!(
                "--{b}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n{kind}\r\n{text}\r\n"
            )
            .as_bytes(),
        );
    }
    for f in files {
        out.extend_from_slice(
            format!(
                "--{b}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                f.field, f.name, f.mime
            )
            .as_bytes(),
        );
        out.extend_from_slice(&f.bytes);
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{b}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={b}"), out)
}

/// The Assets API's form: a JSON `request`, and a file for an upload.
fn asset_form(request: Value, file: Option<FilePart>) -> Body {
    let mut m = serde_json::Map::new();
    m.insert("request".into(), request);
    Body::Form(m, file.into_iter().collect())
}

impl Api {
    pub fn new(key: String) -> Api {
        Api::with_base(crate::stats::api_base(), key)
    }

    pub fn with_base(base: String, key: String) -> Api {
        Api {
            base,
            key,
            agent: ureq::Agent::config_builder()
                .http_status_as_error(false)
                .timeout_global(Some(Duration::from_secs(120)))
                // A redirect would carry the key to another address.
                .max_redirects(0)
                .max_redirects_will_error(false)
                .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
                .build()
                .into(),
        }
    }

    /// One request on apis.roblox.com; `needs` names the permission, for a refused key.
    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<Body>,
        needs: &str,
    ) -> anyhow::Result<Value> {
        self.request(method, None, path, body, needs)
    }

    /// One request, on another Roblox host when `host` is given.
    pub(crate) fn request(
        &self,
        method: &str,
        host: Option<&str>,
        path: &str,
        body: Option<Body>,
        needs: &str,
    ) -> anyhow::Result<Value> {
        let base = match host {
            Some(h) if self.base == "https://apis.roblox.com" => format!("https://{h}"),
            _ => self.base.clone(),
        };
        let url = format!("{base}{path}");
        let key = &self.key;
        let body = body.map(|b| match b {
            Body::Json(v) => ("application/json".to_string(), v.to_string().into_bytes()),
            Body::Form(fields, files) => multipart(&fields, &files),
        });
        let r = match (method, body) {
            ("GET", _) => self.agent.get(&url).header("x-api-key", key).call(),
            ("DELETE", None) => self.agent.delete(&url).header("x-api-key", key).call(),
            ("DELETE", Some((ct, b))) => self
                .agent
                .delete(&url)
                .header("x-api-key", key)
                .header("Content-Type", ct)
                .force_send_body()
                .send(&b[..]),
            (m, Some((ct, b))) => {
                let req = match m {
                    "POST" => self.agent.post(&url),
                    "PATCH" => self.agent.patch(&url),
                    "PUT" => self.agent.put(&url),
                    _ => bail!("unsupported method {m}"),
                };
                req.header("x-api-key", key)
                    .header("Content-Type", ct)
                    .send(&b[..])
            }
            (m, None) => bail!("{m} without a body"),
        };
        let mut r = r.context("cannot reach Roblox")?;
        let status = r.status().as_u16();
        let text = r.body_mut().read_to_string().unwrap_or_default();
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if status >= 300 {
            let msg = v["message"]
                .as_str()
                .or_else(|| v["error"]["message"].as_str())
                .or_else(|| v["errors"][0]["message"].as_str())
                .map(str::to_string)
                .unwrap_or_else(|| text.chars().take(300).collect());
            match status {
                401 | 403 => bail!(
                    "Roblox refused the {KEY} key ({status}): {msg}. This needs {needs} on a key created from the \
                     user's own account for this experience (`rovibe cloud key` lists what the key lacks)"
                ),
                429 => bail!("Roblox rate limit (429): {msg}. Wait a minute before trying again"),
                _ => bail!("HTTP {status}: {msg}"),
            }
        }
        Ok(v)
    }

    fn json(&self, method: &str, path: &str, body: &Value, needs: &str) -> anyhow::Result<Value> {
        self.send(method, path, Some(Body::Json(body.clone())), needs)
    }
}

// ---------------------------------------------------------------------------------------------
// Luau Execution

const LUAU: &str = "universe.place.luau-execution-session:write";

#[derive(Debug, Clone, Serialize)]
pub struct LuauRun {
    /// `COMPLETE`, `FAILED`, `CANCELLED`, or the last state seen when RoVibe stopped waiting.
    pub state: String,
    /// What the script returned (values that are not JSON become null).
    pub results: Value,
    pub error: Option<String>,
    /// Printed output (print, warn, errors), oldest first; the last 300 lines at most.
    pub logs: Vec<String>,
    pub task: String,
}

/// Runs `script` on the place (on `version` when given; otherwise on the version Roblox picks for the
/// place) in a headless server, waits for it and returns its results and output. Changes the script makes
/// to the place are not kept.
pub fn luau_run(
    api: &Api,
    universe: i64,
    place: i64,
    version: Option<i64>,
    script: &str,
    timeout_s: u64,
) -> anyhow::Result<LuauRun> {
    let timeout_s = timeout_s.clamp(1, 300);
    let path = match version {
        Some(v) => format!(
            "/cloud/v2/universes/{universe}/places/{place}/versions/{v}/luau-execution-session-tasks"
        ),
        None => {
            format!("/cloud/v2/universes/{universe}/places/{place}/luau-execution-session-tasks")
        }
    };
    let mut task = api.json(
        "POST",
        &path,
        &json!({ "script": script, "timeout": format!("{timeout_s}s") }),
        LUAU,
    )?;
    let task_path = task["path"]
        .as_str()
        .context("Roblox did not return the task")?
        .to_string();
    let deadline = Instant::now() + Duration::from_secs(timeout_s + 90);
    let done = |t: &Value| {
        matches!(
            t["state"].as_str(),
            Some("COMPLETE" | "FAILED" | "CANCELLED")
        )
    };
    while !done(&task) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_secs(2));
        task = api.send("GET", &format!("/cloud/v2/{task_path}"), None, LUAU)?;
    }
    let mut logs = vec![];
    if let Ok(l) = api.send(
        "GET",
        &format!("/cloud/v2/{task_path}/logs?maxPageSize=10000"),
        None,
        LUAU,
    ) {
        for page in l["luauExecutionSessionTaskLogs"]
            .as_array()
            .into_iter()
            .flatten()
        {
            for m in page["messages"].as_array().into_iter().flatten() {
                if let Some(s) = m.as_str() {
                    logs.push(s.to_string());
                }
            }
        }
    }
    if logs.len() > 300 {
        logs.drain(..logs.len() - 300);
    }
    let error = task["error"].as_object().map(|e| {
        format!(
            "{}: {}",
            e.get("code").and_then(Value::as_str).unwrap_or("ERROR"),
            e.get("message").and_then(Value::as_str).unwrap_or("")
        )
    });
    Ok(LuauRun {
        state: task["state"].as_str().unwrap_or("UNKNOWN").to_string(),
        results: task["output"]["results"].clone(),
        error,
        logs,
        task: task_path,
    })
}

// ---------------------------------------------------------------------------------------------
// Game events

const EVENTS_READ: &str = "universe.event:read";
const EVENTS_WRITE: &str = "universe.event:write";

/// Categories Roblox accepts for a game event.
pub const EVENT_CATEGORIES: [&str; 16] = [
    "contentUpdate",
    "locationUpdate",
    "systemUpdate",
    "activity",
    "newContent",
    "itemDrop",
    "newSeason",
    "newLocation",
    "newMap",
    "moreLevels",
    "newFeature",
    "earlyAccess",
    "expansion",
    "challenge",
    "quest",
    "festival",
];

/// Fields of a game event to create or change; `None` leaves a field as it is (on change).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct EventInput {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub description: Option<String>,
    /// RFC 3339 time, e.g. 2026-12-24T18:00:00Z.
    pub start_time: Option<String>,
    pub end_time: Option<String>,
    /// `public` or `private`.
    pub visibility: Option<String>,
    pub categories: Option<Vec<String>>,
    pub tagline: Option<String>,
    /// Place players join (default: the experience's root place).
    pub place_id: Option<i64>,
    /// Images shown on the event (image asset ids, the first one first).
    pub images: Option<Vec<i64>>,
}

fn event_body(e: &EventInput) -> anyhow::Result<Value> {
    let mut b = serde_json::Map::new();
    let mut put = |k: &str, v: &Option<String>| {
        if let Some(v) = v {
            b.insert(k.into(), json!(v));
        }
    };
    put("title", &e.title);
    put("subtitle", &e.subtitle);
    put("description", &e.description);
    put("startTime", &e.start_time);
    put("endTime", &e.end_time);
    put("tagline", &e.tagline);
    if let Some(v) = &e.visibility {
        let v = match v.to_ascii_lowercase().as_str() {
            "public" => "public",
            "private" => "private",
            other => bail!("visibility must be public or private, not {other}"),
        };
        b.insert("visibility".into(), json!(v));
    }
    if let Some(c) = &e.categories {
        let mut out = vec![];
        for (i, name) in c.iter().enumerate() {
            let Some(known) = EVENT_CATEGORIES
                .iter()
                .find(|k| k.eq_ignore_ascii_case(name))
            else {
                bail!(
                    "unknown event category {name}: one of {}",
                    EVENT_CATEGORIES.join(", ")
                );
            };
            out.push(json!({ "category": known, "rank": i + 1 }));
        }
        b.insert("categories".into(), Value::Array(out));
    }
    if let Some(p) = e.place_id {
        b.insert("placeId".into(), json!(p));
    }
    if let Some(l) = &e.images {
        let l: Vec<Value> = l
            .iter()
            .enumerate()
            .map(|(i, id)| json!({ "mediaId": id, "rank": i + 1 }))
            .collect();
        b.insert("thumbnails".into(), Value::Array(l));
    }
    Ok(Value::Object(b))
}

/// The fields worth showing of an event.
fn event_short(e: &Value) -> Value {
    json!({
        "id": e["id"], "title": e["title"], "subtitle": e["subtitle"], "description": e["description"],
        "startTime": e["startTime"], "endTime": e["endTime"], "visibility": e["visibility"],
        "categories": e["categories"].as_array().map(|c| c.iter().map(|x| x["category"].clone()).collect::<Vec<_>>()),
        "placeId": e["placeId"], "tagline": e["tagline"],
        "images": e["thumbnails"].as_array().map(|c| c.iter().map(|x| x["mediaId"].clone()).collect::<Vec<_>>()),
    })
}

/// The experience's game events that have not ended yet (`all`: also the past ones, last 100).
pub fn events_list(api: &Api, universe: i64, all: bool) -> anyhow::Result<Vec<Value>> {
    let mut out = vec![];
    let mut token: Option<String> = None;
    loop {
        let mut path = format!("/virtual-events/v3/universes/{universe}/game-events?pageSize=50");
        if all {
            path.push_str("&endsAfter=2000-01-01T00:00:00Z");
        }
        if let Some(t) = &token {
            path.push_str(&format!("&pageToken={}", urlencode(t)));
        }
        let v = api.send("GET", &path, None, EVENTS_READ)?;
        out.extend(
            v["gameEvents"]
                .as_array()
                .into_iter()
                .flatten()
                .map(event_short),
        );
        token = v["nextPageToken"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(String::from);
        if token.is_none() || out.len() >= 100 {
            break;
        }
    }
    Ok(out)
}

pub(crate) fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Whether a new event has all it needs.
pub fn event_ready(e: &EventInput) -> anyhow::Result<()> {
    for (name, v) in [
        ("title", &e.title),
        ("subtitle", &e.subtitle),
        ("start_time", &e.start_time),
        ("end_time", &e.end_time),
    ] {
        if v.as_deref().is_none_or(|s| s.trim().is_empty()) {
            bail!("a new event needs {name}");
        }
    }
    event_body(e).map(|_| ())
}

/// The image asset ids of an event's images: files are uploaded, ids taken as they are.
pub fn event_images(
    api: &Api,
    universe: i64,
    images: Option<&[String]>,
) -> anyhow::Result<Option<Vec<i64>>> {
    let Some(images) = images else {
        return Ok(None);
    };
    let mut out = vec![];
    for i in images {
        out.push(match asset_path(i) {
            Ok(p) => p.trim_start_matches("assets/").parse()?,
            Err(_) => image_upload(
                api,
                &crate::util::expand_tilde(i),
                "event image",
                owner(universe)?,
            )?,
        });
    }
    Ok(Some(out))
}

/// Creates a game event (private unless `visibility` says public). `group`: the group that hosts it, for a
/// group-owned experience.
pub fn event_create(
    api: &Api,
    universe: i64,
    e: &EventInput,
    group: Option<i64>,
) -> anyhow::Result<Value> {
    event_ready(e)?;
    let mut body = event_body(&EventInput {
        visibility: Some(e.visibility.clone().unwrap_or_else(|| "private".into())),
        ..e.clone()
    })?;
    if let Some(g) = group {
        body["groupId"] = json!(g);
    }
    let v = api.json(
        "POST",
        &format!("/virtual-events/v3/universes/{universe}/game-events"),
        &body,
        EVENTS_WRITE,
    )?;
    Ok(event_short(&v))
}

/// Changes the given fields of an event.
pub fn event_update(api: &Api, id: &str, e: &EventInput) -> anyhow::Result<Value> {
    let body = event_body(e)?;
    anyhow::ensure!(
        body.as_object().is_some_and(|o| !o.is_empty()),
        "nothing to change"
    );
    let v = api.send(
        "PATCH",
        &format!("/virtual-events/v3/game-events/{}", urlencode(id)),
        Some(Body::Json(body)),
        EVENTS_WRITE,
    )?;
    Ok(event_short(&v))
}

pub fn event_delete(api: &Api, id: &str) -> anyhow::Result<()> {
    api.send(
        "DELETE",
        &format!("/virtual-events/v3/game-events/{}", urlencode(id)),
        None,
        EVENTS_WRITE,
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Icon and thumbnails

const ASSET_READ: &str = "asset:read";
const ASSET_WRITE: &str = "asset:write";

/// A detail-page thumbnail: `assets/{imageId}` and its optional alt text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preview {
    pub asset: String,
    #[serde(rename = "altText", default, skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
}

/// `123`, `assets/123` or `rbxassetid://123` → `assets/123`.
pub fn asset_path(s: &str) -> anyhow::Result<String> {
    let t = s.trim();
    let id = t
        .strip_prefix("assets/")
        .or_else(|| t.strip_prefix("rbxassetid://"))
        .unwrap_or(t);
    anyhow::ensure!(
        !id.is_empty() && id.chars().all(|c| c.is_ascii_digit()),
        "not an image asset id: {s}"
    );
    Ok(format!("assets/{id}"))
}

/// The thumbnails on the game page, in their order.
pub fn previews_get(api: &Api, place: i64) -> anyhow::Result<Vec<Preview>> {
    let v = api.send(
        "GET",
        &format!("/assets/v1/assets/{place}?readMask=previews"),
        None,
        ASSET_READ,
    )?;
    Ok(serde_json::from_value(v["previews"].clone()).unwrap_or_default())
}

fn patch_place(api: &Api, place: i64, mask: &str, request: Value) -> anyhow::Result<Value> {
    let v = api.send(
        "PATCH",
        &format!("/assets/v1/assets/{place}?updateMask={mask}"),
        Some(asset_form(request, None)),
        ASSET_WRITE,
    )?;
    wait_operation(api, v)
}

/// Replaces the game page's thumbnails with `list`, in this order (leave one out to remove it).
pub fn previews_set(api: &Api, place: i64, list: &[Preview]) -> anyhow::Result<()> {
    patch_place(
        api,
        place,
        "previews",
        json!({ "assetId": place, "previews": list }),
    )?;
    Ok(())
}

/// Sets the place icon (a square image) to `assets/{id}`; an empty path removes it.
pub fn icon_set(api: &Api, place: i64, asset: &str) -> anyhow::Result<()> {
    patch_place(
        api,
        place,
        "icon",
        json!({ "assetId": place, "icon": asset }),
    )?;
    Ok(())
}

/// Who owns the experience, for uploads made on its behalf.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(tag = "type", content = "id", rename_all = "lowercase")]
pub enum Owner {
    User(i64),
    Group(i64),
}

impl Owner {
    pub fn group(self) -> Option<i64> {
        match self {
            Owner::Group(g) => Some(g),
            Owner::User(_) => None,
        }
    }
}

/// The experience's owner, from Roblox's public developer API.
pub fn owner(universe: i64) -> anyhow::Result<Owner> {
    owner_in(&crate::places::universe_info(universe)?)
}

/// The owner in what Roblox says of an experience ([`crate::places::universe_info`]).
pub(crate) fn owner_in(v: &Value) -> anyhow::Result<Owner> {
    let id = v["creatorTargetId"]
        .as_i64()
        .context("Roblox did not say who owns this experience")?;
    Ok(match v["creatorType"].as_str() {
        Some("Group") => Owner::Group(id),
        _ => Owner::User(id),
    })
}

fn wait_operation(api: &Api, mut v: Value) -> anyhow::Result<Value> {
    let start = Instant::now();
    while v["done"] != true && v["response"].is_null() {
        let Some(path) = v["path"].as_str().filter(|p| p.starts_with("operations/")) else {
            break;
        };
        if start.elapsed() > Duration::from_secs(120) {
            bail!("Roblox did not finish in 2 minutes ({path})");
        }
        std::thread::sleep(Duration::from_secs(1));
        v = api.send("GET", &format!("/assets/v1/{path}"), None, ASSET_READ)?;
    }
    if let Some(e) = v.get("error").filter(|e| e.is_object()) {
        bail!(
            "Roblox refused it: {}",
            e["message"].as_str().unwrap_or("unknown error")
        );
    }
    Ok(v)
}

/// Uploads a PNG or JPEG as an Open Use image owned by `owner`; returns its asset id.
pub fn image_upload(api: &Api, file: &Path, name: &str, owner: Owner) -> anyhow::Result<i64> {
    let part = crate::cloudapi::file_part("fileContent", file)?;
    anyhow::ensure!(
        part.mime.starts_with("image/"),
        "{}: use a .png or .jpg image",
        file.display()
    );
    let request = json!({
        "assetType": "Image",
        "displayName": name.chars().take(50).collect::<String>(),
        "description": "Uploaded from RoVibe",
        "creationContext": { "creator": owner.creator(), "assetPrivacy": "OpenUse" },
    });
    let v = api.send(
        "POST",
        "/assets/v1/assets",
        Some(asset_form(request, Some(part))),
        ASSET_WRITE,
    )?;
    let v = wait_operation(api, v)?;
    let id = &v["response"]["assetId"];
    id.as_i64()
        .or_else(|| id.as_str().and_then(|s| s.parse().ok()))
        .context("Roblox did not return the image's id")
}

/// Uploads `file` and adds it to the game page's thumbnails (at `position`, 0 = first; default last).
pub fn thumbnail_add(
    api: &Api,
    universe: i64,
    place: i64,
    file: &Path,
    alt_text: Option<String>,
    position: Option<usize>,
) -> anyhow::Result<Vec<Preview>> {
    let owner = owner(universe)?;
    let name = file
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "thumbnail".into());
    let id = image_upload(api, file, &name, owner)?;
    let mut list = previews_get(api, place)?;
    let p = Preview {
        asset: format!("assets/{id}"),
        alt_text,
    };
    let at = position.unwrap_or(list.len()).min(list.len());
    list.insert(at, p);
    previews_set(api, place, &list)?;
    Ok(list)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn event_bodies() {
        let e = EventInput {
            title: Some("Winter".into()),
            visibility: Some("PUBLIC".into()),
            categories: Some(vec!["newseason".into(), "festival".into()]),
            ..Default::default()
        };
        assert_eq!(
            event_body(&e).unwrap(),
            json!({ "title": "Winter", "visibility": "public", "categories": [
                { "category": "newSeason", "rank": 1 }, { "category": "festival", "rank": 2 } ] })
        );
        assert!(
            event_body(&EventInput {
                visibility: Some("moderated".into()),
                ..Default::default()
            })
            .is_err()
        );
        assert!(
            event_body(&EventInput {
                categories: Some(vec!["party".into()]),
                ..Default::default()
            })
            .is_err()
        );
    }

    #[test]
    fn asset_paths() {
        assert_eq!(asset_path("123").unwrap(), "assets/123");
        assert_eq!(asset_path("rbxassetid://9").unwrap(), "assets/9");
        assert_eq!(asset_path("assets/77").unwrap(), "assets/77");
        assert!(asset_path("x1").is_err());
    }

    pub(crate) type Seen = std::sync::Arc<std::sync::Mutex<Vec<(String, String, String)>>>;

    /// A fake apis.roblox.com: answers `routes` (method, path prefix → body) and records each request.
    pub(crate) fn fake(routes: Vec<(&'static str, &'static str, &'static str)>) -> (String, Seen) {
        use std::io::{BufRead, BufReader, Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen: Seen = Default::default();
        let s2 = seen.clone();
        std::thread::spawn(move || {
            for stream in l.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut r = BufReader::new(stream.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    let h = h.trim_end().to_string();
                    if h.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            len = v.trim().parse().unwrap();
                        }
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let mut it = first.split_whitespace();
                let (m, p) = (
                    it.next().unwrap().to_string(),
                    it.next().unwrap().to_string(),
                );
                s2.lock().unwrap().push((
                    m.clone(),
                    p.clone(),
                    String::from_utf8_lossy(&body).to_string(),
                ));
                let ans = routes
                    .iter()
                    .find(|(rm, rp, _)| *rm == m && p.starts_with(rp))
                    .map(|(_, _, a)| (200, *a))
                    .unwrap_or((404, r#"{"message":"no route"}"#));
                let _ = write!(
                    stream,
                    "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    ans.0,
                    ans.1.len(),
                    ans.1
                );
            }
        });
        (base, seen)
    }

    #[test]
    fn luau_events_and_thumbnails_requests() {
        let (base, seen) = fake(vec![
            (
                "POST",
                "/cloud/v2/universes/5/places/7/luau-execution-session-tasks",
                r#"{"path":"universes/5/places/7/versions/3/luau-execution-sessions/s/tasks/t","state":"QUEUED"}"#,
            ),
            (
                "GET",
                "/cloud/v2/universes/5/places/7/versions/3/luau-execution-sessions/s/tasks/t/logs",
                r#"{"luauExecutionSessionTaskLogs":[{"messages":["hello","done"]}]}"#,
            ),
            (
                "GET",
                "/cloud/v2/universes/5/places/7/versions/3/luau-execution-sessions/s/tasks/t",
                r#"{"path":"x","state":"COMPLETE","output":{"results":[2]}}"#,
            ),
            (
                "GET",
                "/virtual-events/v3/universes/5/game-events",
                r#"{"gameEvents":[{"id":"9","title":"A","categories":[{"category":"quest","rank":1}]}],"nextPageToken":null}"#,
            ),
            (
                "POST",
                "/virtual-events/v3/universes/5/game-events",
                r#"{"id":"10","title":"B","visibility":"private"}"#,
            ),
            ("DELETE", "/virtual-events/v3/game-events/10", "{}"),
            (
                "GET",
                "/assets/v1/assets/7?readMask=previews",
                r#"{"previews":[{"asset":"assets/1","altText":"one"}]}"#,
            ),
            (
                "PATCH",
                "/assets/v1/assets/7?updateMask=previews",
                r#"{"path":"operations/p","done":false}"#,
            ),
            (
                "GET",
                "/assets/v1/operations/p",
                r#"{"done":true,"response":{}}"#,
            ),
            (
                "POST",
                "/assets/v1/assets",
                r#"{"path":"operations/u","done":false}"#,
            ),
            (
                "GET",
                "/assets/v1/operations/u",
                r#"{"done":true,"response":{"assetId":"55"}}"#,
            ),
        ]);
        let api = Api::with_base(base, "k".into());
        let r = luau_run(&api, 5, 7, None, "print('hello') return 1+1", 30).unwrap();
        assert_eq!(
            (r.state.as_str(), r.results.clone(), r.logs.clone()),
            (
                "COMPLETE",
                json!([2]),
                vec!["hello".to_string(), "done".into()]
            )
        );

        let l = events_list(&api, 5, false).unwrap();
        assert_eq!(l[0]["categories"], json!(["quest"]));
        let e = EventInput {
            title: Some("B".into()),
            subtitle: Some("b".into()),
            start_time: Some("2026-12-24T18:00:00Z".into()),
            end_time: Some("2026-12-24T20:00:00Z".into()),
            ..Default::default()
        };
        assert!(
            event_create(
                &api,
                5,
                &EventInput {
                    subtitle: None,
                    ..e.clone()
                },
                None
            )
            .is_err()
        );
        assert_eq!(event_create(&api, 5, &e, Some(42)).unwrap()["id"], "10");
        event_delete(&api, "10").unwrap();

        let t = tempfile::tempdir().unwrap();
        let png = t.path().join("shot.png");
        std::fs::write(&png, b"\x89PNG fake").unwrap();
        assert_eq!(
            image_upload(&api, &png, "shot", Owner::Group(42)).unwrap(),
            55
        );
        let mut list = previews_get(&api, 7).unwrap();
        list.insert(
            0,
            Preview {
                asset: "assets/55".into(),
                alt_text: None,
            },
        );
        previews_set(&api, 7, &list).unwrap();

        let seen = seen.lock().unwrap();
        let body_of = |m: &str, p: &str| {
            seen.iter()
                .find(|(sm, sp, _)| sm == m && sp.starts_with(p))
                .unwrap()
                .2
                .clone()
        };
        assert!(body_of("POST", "/cloud/v2/").contains(r#""timeout":"30s""#));
        let created: Value = serde_json::from_str(&body_of("POST", "/virtual-events/")).unwrap();
        assert_eq!(
            (created["visibility"].as_str(), created["groupId"].as_i64()),
            (Some("private"), Some(42))
        );
        let up = body_of("POST", "/assets/v1/assets");
        assert!(
            up.contains(r#""assetType":"Image""#)
                && up.contains(r#""groupId":"42""#)
                && up.contains("OpenUse")
        );
        assert!(up.contains("\x00") || up.contains("PNG fake"));
        let patch = body_of("PATCH", "/assets/v1/assets/7");
        assert!(
            patch.contains(
                r#""previews":[{"asset":"assets/55"},{"altText":"one","asset":"assets/1"}]"#
            ),
            "{patch}"
        );
    }
}

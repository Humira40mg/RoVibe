//! The whole of Roblox's Open Cloud for agents: find an operation, read its parameters, call it on the
//! agent's game with the `agent-cloud` key ([`crate::cloud`]).
//!
//! Roblox publishes one OpenAPI document of every endpoint (over a thousand, several more each week). RoVibe
//! downloads it, keeps the operations an API key can call in a small file, and refreshes it weekly: agents look
//! an endpoint up instead of inventing one, and new ones work without a new RoVibe.
//!
//! What an operation may do is decided here, not by the agent ([`level`]): reads are free (except secrets,
//! billing and the account's private settings), changes come from a list of permissions about the game's page,
//! shop, events, texts and servers, and everything else is refused, including what Roblox adds later. So no
//! call can publish a place, open or close the game, spend Robux or money, or touch the players' saves.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::Paths;
use crate::cloud::{Api, Body, FilePart, Owner, urlencode};

pub const SPEC_URL: &str = "https://raw.githubusercontent.com/Roblox/creator-docs/main/content/en-us/reference/cloud/openapi.json";
const MAX_AGE_S: u64 = 7 * 86_400;
/// Bumped when [`Op`] changes, so an older file is made again.
const FORMAT: u32 = 1;
/// How deep a request body is described.
const DEPTH: usize = 6;
/// The longest answer given back to an agent, in characters.
const MAX_ANSWER: usize = 24_000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Param {
    pub name: String,
    /// `path`, `query` or `header`.
    pub place: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,
    /// Its type, accepted values and meaning.
    pub about: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OpBody {
    pub content_type: String,
    /// Field → type and meaning; nested like the JSON to send.
    pub fields: Value,
}

/// One operation an API key can call.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Op {
    pub id: String,
    pub method: String,
    pub path: String,
    /// Another host than apis.roblox.com (`badges.roblox.com`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub group: String,
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    /// Permissions the key needs (`universe.event:write`).
    pub scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deprecated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Param>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<OpBody>,
}

#[derive(Serialize, Deserialize)]
struct Catalogue {
    format: u32,
    ops: Vec<Op>,
}

// ---------------------------------------------------------------------------------------------
// From Roblox's document to the operations agents see

fn cut(s: &str, max: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() <= max {
        return s;
    }
    let mut t: String = s.chars().take(max - 1).collect();
    t.push('…');
    t
}

fn deref<'a>(spec: &'a Value, v: &'a Value) -> &'a Value {
    match v["$ref"].as_str().and_then(|r| r.strip_prefix('#')) {
        Some(p) => spec.pointer(p).unwrap_or(&Value::Null),
        None => v,
    }
}

/// A schema as an agent reads it: objects by field, arrays as `[item]`, values as `type: meaning`.
fn describe(spec: &Value, schema: &Value, depth: usize, required: bool) -> Value {
    let s = deref(spec, schema);
    let about = s["description"]
        .as_str()
        .or_else(|| schema["description"].as_str())
        .unwrap_or("");
    if let Some([one]) = s["allOf"].as_array().map(Vec::as_slice) {
        let v = describe(spec, one, depth, required);
        // The field's own words say more than its type's.
        return match (&v, about) {
            (Value::String(t), a) if !a.is_empty() => {
                let kind = t.split_once(": ").map_or(t.as_str(), |x| x.0);
                json!(format!("{kind}: {}", cut(a, 220)))
            }
            _ => v,
        };
    }
    let props = s["properties"].as_object();
    if depth == 0 && (props.is_some() || s["items"].is_object()) {
        return json!("object…");
    }
    if let Some(props) = props {
        let needed: Vec<&str> = s["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        return Value::Object(
            props
                .iter()
                .filter(|(_, p)| p["readOnly"] != true)
                .map(|(k, p)| {
                    (
                        k.clone(),
                        describe(spec, p, depth - 1, needed.contains(&k.as_str())),
                    )
                })
                .collect(),
        );
    }
    if s["items"].is_object() {
        return json!([describe(spec, &s["items"], depth - 1, false)]);
    }
    let mut kind = s["type"].as_str().unwrap_or("any").to_string();
    if s["format"] == "binary" {
        kind = "file".into();
    }
    if required {
        kind.push_str(", required");
    }
    if let Some(e) = s["enum"].as_array() {
        let names: Vec<String> = e
            .iter()
            .take(40)
            .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_string))
            .collect();
        kind.push_str(&format!(" ({})", names.join(" | ")));
    }
    if about.is_empty() {
        json!(kind)
    } else {
        json!(format!("{kind}: {}", cut(about, 220)))
    }
}

/// How the address spells a parameter (the document sometimes writes `{LookId}` for `lookId`).
fn in_path<'a>(path: &'a str, name: &str) -> Option<&'a str> {
    path.split('{')
        .skip(1)
        .filter_map(|s| s.split('}').next())
        .find(|p| p.eq_ignore_ascii_case(name))
}

fn content_of<'a>(spec: &'a Value, op: &'a Value) -> Option<(&'a str, &'a Value)> {
    let c = deref(spec, &op["requestBody"])["content"].as_object()?;
    ["application/json", "multipart/form-data"]
        .iter()
        .find_map(|k| c.get_key_value(*k))
        .or_else(|| c.iter().next())
        .map(|(k, v)| (k.as_str(), &v["schema"]))
}

/// The operations of Roblox's document that an API key can call.
pub fn distill(spec: &Value) -> Vec<Op> {
    let mut out = vec![];
    for (path, methods) in spec["paths"].as_object().into_iter().flatten() {
        for (method, o) in methods.as_object().into_iter().flatten() {
            if !["get", "post", "put", "patch", "delete"].contains(&method.as_str()) {
                continue;
            }
            let keyed = o["security"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|s| s.get("roblox-api-key").is_some());
            if !keyed {
                continue;
            }
            // Two operations of different hosts can share a path: the document tells them apart after a #.
            let path = path.split('#').next().unwrap_or(path).to_string();
            let mut scopes: Vec<String> = vec![];
            for s in o["x-roblox-scopes"].as_array().into_iter().flatten() {
                if let Some(n) = s["name"].as_str() {
                    if !scopes.iter().any(|x| x == n) {
                        scopes.push(n.to_string());
                    }
                }
            }
            let text = |k: &str, max| cut(o[k].as_str().unwrap_or(""), max);
            let description = text("description", 700);
            let mut summary = text("summary", 160);
            if summary.is_empty() {
                summary = cut(&description, 160);
            }
            let method = method.to_uppercase();
            out.push(Op {
                id: o["operationId"]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| format!("{method} {path}")),
                host: o["servers"][0]["url"]
                    .as_str()
                    .map(|u| {
                        u.trim_start_matches("https://")
                            .trim_end_matches('/')
                            .to_string()
                    })
                    .filter(|h| h != "apis.roblox.com"),
                group: o["x-roblox-primary-feature"]
                    .as_str()
                    .or_else(|| o["tags"][0].as_str())
                    .unwrap_or("Other")
                    .to_string(),
                deprecated: o["deprecated"] == true || o["x-roblox-deprecated"].is_object(),
                params: o["parameters"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| deref(spec, p))
                    .filter_map(|p| {
                        let kind = describe(spec, &p["schema"], 2, false);
                        let about = p["description"].as_str().unwrap_or("");
                        let name = p["name"].as_str()?;
                        Some(Param {
                            name: in_path(&path, name).unwrap_or(name).to_string(),
                            place: p["in"].as_str()?.to_string(),
                            required: p["required"] == true,
                            about: match kind {
                                Value::String(k) if !about.is_empty() => {
                                    let k = k.split_once(": ").map_or(k.as_str(), |x| x.0);
                                    json!(format!("{k}: {}", cut(about, 220)))
                                }
                                k => k,
                            },
                        })
                    })
                    .collect(),
                body: content_of(spec, o).map(|(ct, schema)| OpBody {
                    content_type: ct.to_string(),
                    fields: describe(spec, schema, DEPTH, false),
                }),
                method,
                path,
                summary,
                description,
                scopes,
            });
        }
    }
    out
}

pub fn catalogue_file(paths: &Paths) -> PathBuf {
    paths.data_dir.join("roblox").join("open-cloud.json")
}

fn read_catalogue(f: &std::path::Path) -> Option<Vec<Op>> {
    let c: Catalogue = serde_json::from_str(&std::fs::read_to_string(f).ok()?).ok()?;
    (c.format == FORMAT && !c.ops.is_empty()).then_some(c.ops)
}

fn download() -> anyhow::Result<Vec<Op>> {
    let url = std::env::var("ROVIBE_OPENAPI_URL")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| SPEC_URL.into());
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let text = agent
        .get(&url)
        .call()?
        .body_mut()
        .with_config()
        .limit(64 * 1024 * 1024)
        .read_to_string()?;
    let ops = distill(&serde_json::from_str(&text).context("not JSON")?);
    anyhow::ensure!(!ops.is_empty(), "no operation in Roblox's document");
    Ok(ops)
}

/// The catalogue, downloaded when missing or older than a week (the old one serves when Roblox's document
/// cannot be read).
pub fn catalogue(paths: &Paths) -> anyhow::Result<Vec<Op>> {
    let f = catalogue_file(paths);
    let fresh = std::fs::metadata(&f)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|d| d.as_secs() < MAX_AGE_S);
    let old = read_catalogue(&f);
    if let (true, Some(ops)) = (fresh, &old) {
        return Ok(ops.clone());
    }
    match (download(), old) {
        (Ok(ops), _) => {
            if let Some(d) = f.parent() {
                std::fs::create_dir_all(d)?;
            }
            let c = Catalogue {
                format: FORMAT,
                ops,
            };
            crate::util::write_atomic(&f, serde_json::to_string(&c)?.as_bytes())?;
            Ok(c.ops)
        }
        (Err(e), Some(ops)) => {
            eprintln!("rovibe: Open Cloud's list not refreshed ({e:#}); using the old copy");
            Ok(ops)
        }
        (Err(e), None) => Err(e).context("downloading the list of Open Cloud operations"),
    }
}

// ---------------------------------------------------------------------------------------------
// What an agent may do

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    /// Changes nothing.
    Read,
    /// Changes the game on Roblox: the user approves each call.
    Change,
    /// Left to the user, on the Creator Hub.
    Refused,
}

/// Permissions of the changes agents may ask for: the game's page, events, shop, texts, servers and tests.
const WRITABLE: [&str; 25] = [
    "universe.event:write",
    "universe.thumbnail:write",
    "universe.place:write",
    "universe:write",
    "asset:write",
    "asset-permissions:write",
    "game-pass:write",
    "developer-product:write",
    "badge:write",
    "legacy-badge:manage",
    "legacy-game-pass:manage",
    "legacy-developer-product:manage",
    "legacy-universe:manage",
    // Creating a badge is free five times a day; a paid one is refused by its cost (`check_body`).
    "legacy-universe.badge:write",
    "legacy-universe.badge:manage-and-spend-robux",
    "universe.localization:write",
    "universe.matchmaking-configuration:write",
    "universe.analytics:write",
    "universe.analytics.alert:write",
    "universe.analytics.dashboard:write",
    "universe.notification-string:write",
    "user.user-notification:write",
    "universe-messaging-service:publish",
    "universe.user-restriction:write",
    "group.announcement:write",
];

/// Reads that show secrets, money or the account's own settings.
const PRIVATE: [&str; 13] = [
    "universe.secret",
    "ad.billing",
    "business-account",
    "devex",
    "group.payout",
    "creator-store.payout",
    "creator-store.purchase",
    "user.settings",
    "user.two-step-verification",
    "user.advanced",
    "webhook",
    "extended-services",
    "ownership-transfer",
];

/// Paths refused whatever their permission: they open, close or create a game, or replace a file on Roblox
/// that may be a place.
const REFUSED_PATHS: [&str; 10] = [
    "/activate",
    "/deactivate",
    "/universes/create",
    ":archive",
    ":restore",
    "ultipartUpload",
    "/versions:rollback",
    // Packages updated in a place, places added to the game, roles given to people.
    "/packages-api/",
    "/universes/v1/user/",
    "/game-localization-roles/",
];

fn reads(scope: &str) -> bool {
    [":read", ":list", ":get"]
        .iter()
        .any(|e| scope.ends_with(e))
}

/// What an agent may do with an operation, and why not when it is refused.
pub fn level(op: &Op) -> (Level, &'static str) {
    if op
        .host
        .as_deref()
        .is_some_and(|h| !h.ends_with(".roblox.com") || h.contains(['/', '@', ':']))
    {
        return (Level::Refused, "not a Roblox address");
    }
    let private = op.scopes.iter().any(|s| {
        let name = s.split(':').next().unwrap_or(s);
        PRIVATE
            .iter()
            .any(|p| name == *p || name.starts_with(&format!("{p}.")))
    });
    if private {
        return (
            Level::Refused,
            "secrets, billing and account settings stay with the user",
        );
    }
    // Reading a queue takes its items away from whoever waits for them (RoVibe's live stats).
    if op.scopes.iter().any(|s| s.ends_with(":dequeue")) {
        return (
            Level::Refused,
            "reading a queue takes its items away from the game",
        );
    }
    if op.method == "GET" || (!op.scopes.is_empty() && op.scopes.iter().all(|s| reads(s))) {
        return (Level::Read, "");
    }
    if op.scopes.iter().any(|s| {
        s.starts_with("universe-datastores")
            || s.starts_with("memory-store")
            || s.contains("data-store")
    }) {
        return (
            Level::Refused,
            "the players' saves are never changed from here",
        );
    }
    if op.scopes.iter().any(|s| s.contains(".luau-execution")) {
        return (Level::Refused, "Luau runs on the place with cloud_luau_run");
    }
    if op
        .scopes
        .iter()
        .any(|s| s == "universe:publish" || s == "universe-places:write")
    {
        return (
            Level::Refused,
            "places are uploaded with publish_saved, and only the user publishes to players",
        );
    }
    if REFUSED_PATHS.iter().any(|p| op.path.contains(p)) {
        return (
            Level::Refused,
            "opening, closing, creating or replacing a game, a place or an asset is left to the user",
        );
    }
    if op.scopes.is_empty()
        || !op
            .scopes
            .iter()
            .all(|s| reads(s) || WRITABLE.contains(&s.as_str()))
    {
        return (
            Level::Refused,
            "RoVibe does not let agents make this kind of change; the user can, on the Creator Hub",
        );
    }
    (Level::Change, "")
}

/// Every key of a JSON value, however deep, with its value.
fn walk<'a>(v: &'a Value, f: &mut impl FnMut(&'a str, &'a Value)) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                f(k, x);
                walk(x, f);
            }
        }
        Value::Array(a) => a.iter().for_each(|x| walk(x, f)),
        _ => {}
    }
}

fn number(v: &Value) -> Option<f64> {
    v.as_f64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

/// What a request may not say, whatever the operation.
fn check_body(
    op: &Op,
    query: &[(String, String)],
    body: &Value,
    universe: i64,
) -> anyhow::Result<()> {
    let mut bad: Option<String> = None;
    walk(body, &mut |k, v| {
        let low = k.to_ascii_lowercase();
        // Badges, assets: what the call would cost.
        if low.starts_with("expected") && (low.ends_with("cost") || low.ends_with("price")) {
            if number(v) != Some(0.0) {
                bad = Some(format!("{k} must be 0: agents never spend Robux"));
            }
        } else if matches!(low.as_str(), "universeid" | "universe_id" | "experienceid")
            && number(v).is_some_and(|n| n != universe as f64)
        {
            bad = Some(format!("{k} is another game than this one ({universe})"));
        } else if low == "assettype" && v.as_str().is_some_and(|s| s.eq_ignore_ascii_case("place"))
        {
            bad = Some("places are uploaded with publish_saved".into());
        }
    });
    if let Some(b) = bad {
        bail!("{b}");
    }
    // PATCH /cloud/v2/universes/{id} could open or close the game.
    let universe_itself = op.path.starts_with("/cloud/v2/universes/{")
        && op.path.ends_with('}')
        && op.path.matches('/').count() == 4;
    if universe_itself {
        let said = body.get("visibility").is_some()
            || query
                .iter()
                .any(|(_, v)| v.to_ascii_lowercase().contains("visibility") || v.contains('*'));
        anyhow::ensure!(
            !said,
            "opening or closing the game to players is left to the user"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Finding an operation

/// An operation in a list: enough to choose it.
#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub operation: String,
    pub call: String,
    pub summary: String,
    pub group: String,
    pub level: Level,
    pub needs: Vec<String>,
}

fn hit(op: &Op) -> Hit {
    Hit {
        operation: op.id.clone(),
        call: format!("{} {}", op.method, op.path),
        summary: op.summary.clone(),
        group: op.group.clone(),
        level: level(op).0,
        needs: op.scopes.clone(),
    }
}

/// The words of a text, `gamePasses` cut into `game passes`, plurals and singulars alike.
fn words(s: &str) -> Vec<String> {
    let mut spaced = String::new();
    let mut lower = false;
    for c in s.chars() {
        if c.is_uppercase() && lower {
            spaced.push(' ');
        }
        lower = c.is_lowercase() || c.is_ascii_digit();
        spaced.push(if c.is_alphanumeric() { c } else { ' ' });
    }
    spaced
        .split_whitespace()
        .map(|w| {
            let w = w.to_lowercase();
            let stem = w
                .strip_suffix("sses")
                .map(|r| format!("{r}ss"))
                .or_else(|| {
                    w.strip_suffix('s')
                        .filter(|r| r.len() > 2 && !r.ends_with('s'))
                        .map(str::to_string)
                });
            stem.unwrap_or(w)
        })
        .collect()
}

/// The operations that fit `query` best (all the words count; the summary and path weigh most), those an
/// agent may call first. Deprecated ones are left out.
pub fn find(ops: &[Op], query: &str, group: Option<&str>, limit: usize) -> Vec<Hit> {
    let wanted = words(query);
    let mut scored: Vec<(i64, &Op)> = ops
        .iter()
        .filter(|o| !o.deprecated)
        .filter(|o| group.is_none_or(|g| o.group.to_lowercase().contains(&g.trim().to_lowercase())))
        .filter_map(|o| {
            if wanted.is_empty() {
                return Some((0, o));
            }
            let fields = [
                (6, words(&o.summary)),
                (4, words(&o.path)),
                (4, words(&o.group)),
                (2, words(&o.scopes.join(" "))),
                (1, words(&o.description)),
            ];
            let mut score = 0;
            for w in &wanted {
                score += fields
                    .iter()
                    .filter(|(_, f)| f.contains(w))
                    .map(|(n, _)| n)
                    .sum::<i64>();
            }
            let all = wanted
                .iter()
                .filter(|w| fields.iter().any(|(_, f)| f.contains(w)))
                .count() as i64;
            (score > 0).then_some((score + 10 * all, o))
        })
        .map(|(s, o)| {
            let refused = level(o).0 == Level::Refused;
            (if refused { s - 8 } else { s }, o)
        })
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.path.len().cmp(&b.1.path.len()))
    });
    scored
        .into_iter()
        .take(limit)
        .map(|(_, o)| hit(o))
        .collect()
}

/// The groups of operations and how many each holds.
pub fn groups(ops: &[Op]) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for o in ops.iter().filter(|o| !o.deprecated) {
        *m.entry(o.group.clone()).or_default() += 1;
    }
    m
}

/// An operation by its id or by `METHOD /path`.
pub fn get<'a>(ops: &'a [Op], id: &str) -> anyhow::Result<&'a Op> {
    let id = id.trim();
    let plain = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    ops.iter()
        .find(|o| o.id == id)
        .or_else(|| {
            ops.iter().find(|o| {
                plain(&format!("{} {}", o.method, o.path)).eq_ignore_ascii_case(&plain(id))
            })
        })
        .with_context(|| {
            let near = find(ops, id, None, 5);
            format!(
                "no operation « {id} » in Roblox's list{}",
                if near.is_empty() {
                    String::new()
                } else {
                    format!(
                        "; close ones: {}",
                        near.iter()
                            .map(|h| h.operation.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            )
        })
}

/// Everything about one operation: what it takes, what it needs, what an agent may do with it.
pub fn details(op: &Op) -> Value {
    let (l, why) = level(op);
    let mut v = json!({
        "operation": op.id,
        "call": format!("{} {}", op.method, op.path),
        "summary": op.summary,
        "level": l,
        "needs": op.scopes,
    });
    if !why.is_empty() {
        v["refused_because"] = json!(why);
    }
    if !op.description.is_empty() && op.description != op.summary {
        v["description"] = json!(op.description);
    }
    let params: Map<String, Value> = op
        .params
        .iter()
        .filter(|p| p.place != "header")
        .map(|p| {
            let filled = own_game(op, &p.name).is_some();
            let mut t = match &p.about {
                Value::String(s) => s.clone(),
                o => o.to_string(),
            };
            t = format!(
                "[{}{}] {t}",
                p.place,
                match (filled, p.required) {
                    (true, _) => ", filled with this game's",
                    (false, true) => ", required",
                    _ => "",
                }
            );
            (p.name.clone(), json!(t))
        })
        .collect();
    if !params.is_empty() {
        v["params"] = Value::Object(params);
    }
    if let Some(b) = &op.body {
        v["body"] = b.fields.clone();
        if b.content_type == "multipart/form-data" {
            v["body_note"] = json!(
                "sent as a form: values in `body`, file fields as `files` {field: absolute path}"
            );
        }
    }
    v
}

// ---------------------------------------------------------------------------------------------
// Calling one

/// The game a call is for.
pub struct Target {
    pub universe: i64,
    pub place: i64,
}

enum Own {
    Universe,
    Place,
    Group,
}

/// The parameters that name the game itself: RoVibe fills them, and refuses another game's.
fn own_game(op: &Op, name: &str) -> Option<Own> {
    let n = name.to_ascii_lowercase().replace('_', "");
    if !op.path.contains(&format!("{{{name}}}")) {
        let required = op.params.iter().any(|p| p.name == name && p.required);
        return (n == "universeid" && required).then_some(Own::Universe);
    }
    match n.as_str() {
        "universeid" | "universe" | "experienceid" => Some(Own::Universe),
        "gameid" => Some(Own::Universe),
        "resourceid" if op.path.contains("/resource/{resourceType}") => Some(Own::Universe),
        "placeid" | "place" => Some(Own::Place),
        "groupid" => Some(Own::Group),
        _ => None,
    }
}

/// What to send with an operation.
#[derive(Debug, Clone, Default)]
pub struct Input {
    /// Path and query parameters.
    pub params: Map<String, Value>,
    pub body: Option<Value>,
    /// Form field → file.
    pub files: BTreeMap<String, PathBuf>,
}

fn plain(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(_) | Value::Bool(_) => Some(v.to_string()),
        _ => None,
    }
}

/// Files an agent may send to Roblox: pictures, sounds, videos and models, never a document of the user.
const FILES: [(&str, &str); 17] = [
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("bmp", "image/bmp"),
    ("tga", "image/tga"),
    ("gif", "image/gif"),
    ("mp3", "audio/mpeg"),
    ("ogg", "audio/ogg"),
    ("wav", "audio/wav"),
    ("flac", "audio/flac"),
    ("mp4", "video/mp4"),
    ("mov", "video/quicktime"),
    ("fbx", "model/fbx"),
    ("glb", "model/gltf-binary"),
    ("gltf", "model/gltf+json"),
    ("rbxm", "model/x-rbxm"),
    ("rbxmx", "model/x-rbxm"),
];

/// A file part of a form.
pub(crate) fn file_part(field: &str, path: &std::path::Path) -> anyhow::Result<FilePart> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = FILES
        .iter()
        .find(|(e, _)| *e == ext)
        .with_context(|| {
            format!(
                "{}: only pictures, sounds, videos and models can be sent",
                path.display()
            )
        })?
        .1;
    Ok(FilePart {
        field: field.to_string(),
        name: path
            .file_name()
            .map(|f| f.to_string_lossy().replace(['"', '\r', '\n'], ""))
            .unwrap_or_else(|| format!("file.{ext}")),
        mime: mime.to_string(),
        bytes: std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?,
    })
}

/// A new asset belongs to the game's owner (ownership.rs): written when the request does not say, refused
/// when it names someone else.
fn own_asset(fields: &mut Map<String, Value>, owner: Owner) -> anyhow::Result<()> {
    let mut request = match fields.remove("request") {
        Some(Value::String(s)) => {
            serde_json::from_str(&s).context("`request` is an object, or its JSON")?
        }
        Some(v) => v,
        None => json!({}),
    };
    let asset = request
        .as_object_mut()
        .context("`request` is an object: assetType, displayName, description…")?;
    let context = asset
        .entry("creationContext")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("`creationContext` is an object")?;
    let said = |k: &str| {
        context
            .get("creator")
            .and_then(|c| plain(&c[k]))
            .filter(|s| !s.trim().is_empty())
    };
    let (user, group) = (said("userId"), said("groupId"));
    let own = owner.id().to_string();
    let (right, wrong) = match owner {
        Owner::User(_) => (user, group),
        Owner::Group(_) => (group, user),
    };
    anyhow::ensure!(
        wrong.is_none() && right.is_none_or(|r| r.trim() == own),
        "this game belongs to {}: its assets are uploaded in that name, creationContext.creator = {}",
        owner.label(),
        owner.creator()
    );
    context.insert("creator".into(), owner.creator());
    fields.insert("request".into(), request);
    Ok(())
}

struct Request {
    path: String,
    body: Option<Body>,
}

fn build(
    op: &Op,
    t: &Target,
    owner: &dyn Fn() -> anyhow::Result<Owner>,
    i: &Input,
) -> anyhow::Result<Request> {
    let change = level(op).0 == Level::Change;
    if let Some(k) = i.params.keys().find(|k| {
        !op.params
            .iter()
            .any(|p| p.name == **k && p.place != "header")
    }) {
        let known: Vec<&str> = op
            .params
            .iter()
            .filter(|p| p.place != "header")
            .map(|p| p.name.as_str())
            .collect();
        bail!(
            "« {k} » is not a parameter of {} ({}){}",
            op.id,
            if known.is_empty() {
                "it takes none".to_string()
            } else {
                known.join(", ")
            },
            if op.body.is_some() {
                "; fields of the body go in `body`"
            } else {
                ""
            }
        );
    }
    let mut path = op.path.clone();
    let mut query: Vec<(String, String)> = vec![];
    for p in op.params.iter().filter(|p| p.place != "header") {
        let given = i.params.get(&p.name).filter(|v| !v.is_null());
        if p.place == "path" {
            let text = given
                .map(|v| plain(v).with_context(|| format!("{} must be a text or a number", p.name)))
                .transpose()?;
            let value = match own_game(op, &p.name) {
                Some(Own::Universe) => {
                    let own = t.universe.to_string();
                    anyhow::ensure!(
                        text.is_none() || text.as_deref() == Some(own.as_str()),
                        "{} is another game than this one ({own})",
                        p.name
                    );
                    own
                }
                Some(Own::Place) => text.unwrap_or_else(|| t.place.to_string()),
                // Reading another group is harmless; changing one is not this game's business.
                Some(Own::Group) if change || text.is_none() => {
                    let own = owner()?
                        .group()
                        .context("this game belongs to a user, not to a group")?
                        .to_string();
                    anyhow::ensure!(
                        text.is_none() || text.as_deref() == Some(own.as_str()),
                        "{} is another group than this game's ({own})",
                        p.name
                    );
                    own
                }
                _ => text.with_context(|| format!("{} needs {}", op.id, p.name))?,
            };
            // `..` would climb to another endpoint than the one checked.
            anyhow::ensure!(
                !value.is_empty() && !value.chars().all(|c| c == '.'),
                "« {value} » is not a {}",
                p.name
            );
            path = path.replace(&format!("{{{}}}", p.name), &urlencode(&value));
        } else {
            match given {
                Some(Value::Array(a)) => {
                    for v in a {
                        let v = plain(v)
                            .with_context(|| format!("{}: a list of texts or numbers", p.name))?;
                        query.push((p.name.clone(), v));
                    }
                }
                Some(v) => query.push((
                    p.name.clone(),
                    plain(v).with_context(|| format!("{} must be a text or a number", p.name))?,
                )),
                None if own_game(op, &p.name).is_some() => {
                    query.push((p.name.clone(), t.universe.to_string()));
                }
                None if p.required => bail!("{} needs {}: {}", op.id, p.name, p.about),
                None => {}
            }
        }
    }
    anyhow::ensure!(
        !path.contains('{'),
        "{}: a part of the address is missing ({path})",
        op.id
    );
    let empty = json!({});
    check_body(op, &query, i.body.as_ref().unwrap_or(&empty), t.universe)?;
    // Same for a cost given as a parameter.
    let as_json: Map<String, Value> = query.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    check_body(op, &[], &Value::Object(as_json), t.universe)?;
    if !query.is_empty() {
        path.push('?');
        path.push_str(
            &query
                .iter()
                .map(|(k, v)| format!("{}={}", urlencode(k), urlencode(v)))
                .collect::<Vec<_>>()
                .join("&"),
        );
    }
    let Some(spec) = &op.body else {
        anyhow::ensure!(
            i.body.is_none() && i.files.is_empty(),
            "{} takes no body",
            op.id
        );
        return Ok(Request {
            path,
            body: (op.method != "GET" && op.method != "DELETE").then(|| Body::Json(json!({}))),
        });
    };
    if spec.content_type != "multipart/form-data" {
        anyhow::ensure!(i.files.is_empty(), "{} takes no file: only a body", op.id);
        return Ok(Request {
            path,
            body: Some(Body::Json(i.body.clone().unwrap_or(empty))),
        });
    }
    let mut fields = match i.body.clone().unwrap_or(empty) {
        Value::Object(m) => m,
        _ => bail!("the body of {} is an object of fields", op.id),
    };
    // Roblox charges what `expectedCost` accepts: a badge without it is asked for free.
    if spec.fields.get("expectedCost").is_some() && !fields.contains_key("expectedCost") {
        fields.insert("expectedCost".into(), json!(0));
    }
    if op.method == "POST" && op.path == "/assets/v1/assets" {
        own_asset(&mut fields, owner()?)?;
    }
    let mut files = vec![];
    for (field, f) in &i.files {
        anyhow::ensure!(
            spec.fields.get(field).is_some(),
            "{} has no file field « {field} »: {}",
            op.id,
            spec.fields
                .as_object()
                .map(|m| m.keys().cloned().collect::<Vec<_>>().join(", "))
                .unwrap_or_default()
        );
        files.push(file_part(field, f)?);
    }
    Ok(Request {
        path,
        body: Some(Body::Form(fields, files)),
    })
}

/// The path of a long operation (`operations/…`, `universes/…/operations/…`) under the API that gave it.
fn operation_path(op_path: &str, given: &str) -> Option<String> {
    let given = given.trim_start_matches('/');
    if given.is_empty()
        || given.contains("..")
        || given.contains("://")
        || !given.contains("operation")
    {
        return None;
    }
    let mut prefix = String::new();
    for seg in op_path.trim_start_matches('/').split('/') {
        prefix.push('/');
        prefix.push_str(seg);
        let version = seg
            .strip_prefix('v')
            .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()));
        if version {
            let first = prefix[1..].split('/').next().unwrap_or("");
            return Some(if given.starts_with(&format!("{first}/")) {
                format!("/{given}")
            } else {
                format!("{prefix}/{given}")
            });
        }
    }
    None
}

/// Calls an operation on the game and returns Roblox's answer. `allow_changes`: false refuses anything but a
/// read. A long operation is followed for up to 45 seconds.
pub fn call(
    api: &Api,
    op: &Op,
    t: &Target,
    owner: &dyn Fn() -> anyhow::Result<Owner>,
    input: &Input,
    allow_changes: bool,
) -> anyhow::Result<Value> {
    match level(op) {
        (Level::Refused, why) => bail!("{} is refused: {why}", op.id),
        (Level::Change, _) if !allow_changes => bail!(
            "{} changes the game on Roblox: call it with cloud_api_change",
            op.id
        ),
        _ => {}
    }
    let needs = if op.scopes.is_empty() {
        "no particular permission".to_string()
    } else {
        op.scopes.join(", ")
    };
    let r = build(op, t, owner, input)?;
    let mut v = api.request(&op.method, op.host.as_deref(), &r.path, r.body, &needs)?;
    let start = Instant::now();
    let mut pause = 1;
    while v["done"] == false {
        let Some(p) = v["path"]
            .as_str()
            .and_then(|p| operation_path(&op.path, p))
            .filter(|_| start.elapsed() < Duration::from_secs(45))
        else {
            break;
        };
        std::thread::sleep(Duration::from_secs(pause));
        pause = (pause + 1).min(5);
        v = api.request("GET", op.host.as_deref(), &p, None, &needs)?;
    }
    Ok(v)
}

/// Roblox's answer as text, cut when it is too long for a conversation.
pub fn answer_text(v: &Value) -> String {
    if v.is_null() {
        return "done (Roblox sent no details)".into();
    }
    let s = v.to_string();
    let n = s.chars().count();
    if n <= MAX_ANSWER {
        return s;
    }
    format!(
        "{}… (cut: {n} characters; ask for fewer results with the page size, limit or filter parameters)",
        s.chars().take(MAX_ANSWER).collect::<String>()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A cut-down document in the shapes Roblox uses.
    fn spec() -> Value {
        let key = json!([{ "roblox-legacy-cookie": [] }, { "roblox-api-key": [] }]);
        let op = |id: &str, scopes: &[&str]| {
            json!({
                "operationId": id, "summary": id, "security": key,
                "x-roblox-primary-feature": "Universes",
                "x-roblox-scopes": scopes.iter().map(|s| json!({ "name": s })).collect::<Vec<_>>(),
            })
        };
        let path = |n: &str| json!({ "name": n, "in": "path", "required": true, "schema": { "type": "integer" } });
        let mut passes = op("CreatePass", &["game-pass:write"]);
        passes["summary"] = json!("Create game pass");
        passes["parameters"] = json!([path("universeId")]);
        passes["requestBody"] = json!({ "content": { "multipart/form-data": { "schema": {
            "$ref": "#/components/schemas/Pass" } } } });
        let mut badge = op(
            "CreateBadge",
            &["legacy-universe.badge:manage-and-spend-robux"],
        );
        badge["parameters"] = json!([path("universeId")]);
        badge["requestBody"] = json!({ "content": { "multipart/form-data": { "schema": {
            "type": "object", "properties": { "name": { "type": "string" }, "expectedCost": { "type": "integer" } } } } } });
        let mut patch = op("UpdateUniverse", &["universe:write"]);
        patch["parameters"] = json!([path("universeId"),
            { "name": "updateMask", "in": "query", "schema": { "type": "string" } }]);
        patch["requestBody"] = json!({ "content": { "application/json-patch+json": { "schema": {} },
            "application/json": { "schema": { "type": "object", "properties": { "visibility": { "type": "string" } } } } } });
        let mut query = op("QueryMetrics", &["universe.analytics:read"]);
        query["parameters"] = json!([path("universeId")]);
        query["requestBody"] = json!({ "content": { "application/json": { "schema": {
            "type": "object", "required": ["metric"], "properties": { "metric": { "type": "string", "description": "The metric." } } } } } });
        let mut badges = op("ListBadges", &["badge:read"]);
        badges["servers"] = json!([{ "url": "https://badges.roblox.com" }]);
        badges["parameters"] = json!([path("universeId"),
            { "name": "ids", "in": "query", "schema": { "type": "array", "items": { "type": "integer" } } }]);
        let mut news = op("Announce", &["group.announcement:write"]);
        news["parameters"] = json!([path("groupId")]);
        let mut item = op("GetItem", &["universe:read"]);
        item["parameters"] = json!([path("universeId"), path("itemId")]);
        json!({
            "paths": {
                "/game-passes/v1/universes/{universeId}/game-passes": { "post": passes },
                "/legacy-badges/v1/universes/{universeId}/badges": { "post": badge },
                "/cloud/v2/universes/{universeId}": { "patch": patch },
                "/analytics-query-api/v1/universes/{universeId}/metrics": { "post": query },
                "/v1/universes/{universeId}/badges": { "get": badges },
                "/v1/groups/{groupId}/announcements": { "post": news },
                "/things/v1/universes/{universeId}/items/{itemId}": { "get": item },
                "/legacy-develop/v1/universes/{universeId}/activate": { "post": op("Open", &["legacy-universe:manage"]) },
                "/universes/v1/{universeId}/places/{placeId}/versions": { "post": op("PublishPlace", &["universe-places:write"]) },
                "/assets/v1/assets/{assetId}": { "patch": op("UpdateAsset", &["asset:write", "universe-places:write", "universe:publish"]) },
                "/x/secrets": { "get": op("Secrets", &["universe.secret:read"]) },
                "/x/queue": { "get": op("Dequeue", &["memory-store.queue:dequeue"]) },
                "/x/saves": { "post": op("SetSave", &["universe-datastores.objects:update"]) },
                "/x/ads": { "post": op("Advertise", &["ad.campaign:write"]) },
                "/x/new": { "post": op("Brandnew", &["universe.something-new:write"]) },
                "/x/nameless": { "post": op("Nameless", &[]) },
                "/x/cookie": { "get": { "operationId": "CookieOnly", "security": [{ "roblox-legacy-cookie": [] }] } },
            },
            "components": { "schemas": {
                "Pass": { "type": "object", "required": ["name"], "properties": {
                    "name": { "type": "string", "description": "The name." },
                    "price": { "type": "integer" },
                    "feature": { "allOf": [{ "$ref": "#/components/schemas/Feature" }], "description": "Which one." },
                    "imageFile": { "type": "string", "format": "binary" } } },
                "Feature": { "type": "string", "enum": ["A", "B"], "description": "A feature." },
            } },
        })
    }

    const T: Target = Target {
        universe: 5,
        place: 7,
    };

    fn made(id: &str, i: &Input) -> anyhow::Result<Request> {
        let ops = distill(&spec());
        build(get(&ops, id)?, &T, &|| Ok(Owner::Group(42)), i)
    }

    fn params(v: Value) -> Map<String, Value> {
        v.as_object().unwrap().clone()
    }

    #[test]
    fn the_document_becomes_readable_operations() {
        let ops = distill(&spec());
        assert!(ops.iter().all(|o| o.id != "CookieOnly"));
        let p = get(&ops, "CreatePass").unwrap();
        assert_eq!(
            p.body.as_ref().unwrap().fields,
            json!({ "name": "string, required: The name.", "price": "integer",
                    "feature": "string (A | B): Which one.", "imageFile": "file" })
        );
        assert_eq!(
            get(&ops, "ListBadges").unwrap().host.as_deref(),
            Some("badges.roblox.com")
        );
        assert_eq!(
            get(
                &ops,
                "post /game-passes/v1/universes/{universeId}/game-passes"
            )
            .unwrap()
            .id,
            "CreatePass"
        );
        let hits = find(&ops, "create a gamepass / game passes", None, 3);
        assert_eq!(hits[0].operation, "CreatePass");
        let e = get(&ops, "game pass").unwrap_err().to_string();
        assert!(e.contains("CreatePass"), "{e}");
    }

    #[test]
    fn only_harmless_reads_and_listed_changes_are_allowed() {
        let ops = distill(&spec());
        let l = |id: &str| level(get(&ops, id).unwrap()).0;
        for id in ["ListBadges", "QueryMetrics", "GetItem"] {
            assert_eq!(l(id), Level::Read, "{id}");
        }
        for id in ["CreatePass", "CreateBadge", "UpdateUniverse", "Announce"] {
            assert_eq!(l(id), Level::Change, "{id}");
        }
        for id in [
            "Open",
            "PublishPlace",
            "UpdateAsset",
            "Secrets",
            "Dequeue",
            "SetSave",
            "Advertise",
            "Brandnew",
            "Nameless",
        ] {
            assert_eq!(l(id), Level::Refused, "{id}");
        }
        let mut elsewhere = get(&ops, "ListBadges").unwrap().clone();
        elsewhere.host = Some("evil.example/x.roblox.com".into());
        assert_eq!(level(&elsewhere).0, Level::Refused);
    }

    #[test]
    fn a_new_asset_belongs_to_the_games_owner() {
        let creator = |request: Value| -> anyhow::Result<Value> {
            let mut f = params(json!({ "request": request }));
            own_asset(&mut f, Owner::Group(42))?;
            Ok(f["request"]["creationContext"]["creator"].clone())
        };
        let own = json!({ "groupId": "42" });
        assert_eq!(creator(json!({ "assetType": "Image" })).unwrap(), own);
        assert_eq!(creator(json!(r#"{"assetType":"Image"}"#)).unwrap(), own);
        let with = |c: Value| creator(json!({ "creationContext": { "creator": c } }));
        assert_eq!(with(json!({ "groupId": 42 })).unwrap(), own);
        for wrong in [
            json!({ "userId": "7" }),
            json!({ "groupId": "43" }),
            json!({ "groupId": "42", "userId": "7" }),
        ] {
            let e = with(wrong).unwrap_err().to_string();
            assert!(e.contains("the group 42"), "{e}");
        }
    }

    #[test]
    fn requests_stay_on_the_game() {
        let r = made(
            "ListBadges",
            &Input {
                params: params(json!({ "ids": [1, 2] })),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.path, "/v1/universes/5/badges?ids=1&ids=2");
        assert_eq!(
            made("Announce", &Input::default()).unwrap().path,
            "/v1/groups/42/announcements"
        );
        let refused = |id: &str, p: Value, b: Option<Value>| {
            made(
                id,
                &Input {
                    params: params(p),
                    body: b,
                    ..Default::default()
                },
            )
            .err()
            .unwrap_or_else(|| panic!("{id} was accepted"))
            .to_string()
        };
        assert!(refused("ListBadges", json!({ "universeId": 6 }), None).contains("another game"));
        assert!(refused("Announce", json!({ "groupId": 1 }), None).contains("another group"));
        assert!(refused("ListBadges", json!({ "nope": 6 }), None).contains("ids"));
        assert!(refused("GetItem", json!({}), None).contains("itemId"));
        assert!(refused("GetItem", json!({ "itemId": ".." }), None).contains("not a itemId"));
        // A slash stays inside its part of the address.
        let r = made(
            "GetItem",
            &Input {
                params: params(json!({ "itemId": "../../x" })),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r.path, "/things/v1/universes/5/items/..%2F..%2Fx");
        assert!(
            refused(
                "QueryMetrics",
                json!({}),
                Some(json!({ "filter": { "universeId": "6" } }))
            )
            .contains("another game")
        );
        assert!(
            refused(
                "UpdateUniverse",
                json!({}),
                Some(json!({ "visibility": "PRIVATE" }))
            )
            .contains("closing")
        );
        assert!(
            refused(
                "UpdateUniverse",
                json!({ "updateMask": "visibility" }),
                Some(json!({}))
            )
            .contains("closing")
        );
        assert!(
            refused(
                "CreateBadge",
                json!({}),
                Some(json!({ "name": "b", "expectedCost": 100 }))
            )
            .contains("Robux")
        );
    }

    #[test]
    fn forms_carry_fields_and_files() {
        let d = tempfile::tempdir().unwrap();
        let (png, txt) = (d.path().join("a.png"), d.path().join("notes.txt"));
        std::fs::write(&png, b"PNG").unwrap();
        std::fs::write(&txt, b"private").unwrap();
        let i = |f: &str, p: &PathBuf| Input {
            body: Some(json!({ "name": "VIP", "price": 100 })),
            files: [(f.to_string(), p.clone())].into(),
            ..Default::default()
        };
        let Some(Body::Form(fields, files)) =
            made("CreatePass", &i("imageFile", &png)).unwrap().body
        else {
            panic!("not a form")
        };
        assert_eq!(fields["price"], 100);
        assert_eq!(
            (files[0].field.as_str(), files[0].mime.as_str()),
            ("imageFile", "image/png")
        );
        assert!(made("CreatePass", &i("imageFile", &txt)).is_err());
        assert!(made("CreatePass", &i("other", &png)).is_err());
        // A badge asked for without a cost is asked for free.
        let Some(Body::Form(fields, _)) = made(
            "CreateBadge",
            &Input {
                body: Some(json!({ "name": "b" })),
                ..Default::default()
            },
        )
        .unwrap()
        .body
        else {
            panic!("not a form")
        };
        assert_eq!(fields["expectedCost"], 0);
    }

    #[test]
    fn long_operations_are_found_again() {
        let q = "/analytics-query-api/v1/universes/{universeId}/metrics";
        assert_eq!(
            operation_path(q, "universes/5/operations/metrics/a").as_deref(),
            Some("/analytics-query-api/v1/universes/5/operations/metrics/a")
        );
        assert_eq!(
            operation_path(
                q,
                "/analytics-query-api/v1/universes/5/operations/metrics/a"
            )
            .as_deref(),
            Some("/analytics-query-api/v1/universes/5/operations/metrics/a")
        );
        assert_eq!(operation_path(q, "https://x/operations/a"), None);
        assert_eq!(operation_path(q, "../operations/a"), None);
    }

    /// Roblox's real document, when `ROVIBE_TEST_OPENAPI` names a copy: nothing dangerous slips through.
    #[test]
    fn the_real_document_when_given() {
        let Ok(f) = std::env::var("ROVIBE_TEST_OPENAPI") else {
            return;
        };
        let ops = distill(&serde_json::from_str(&std::fs::read_to_string(f).unwrap()).unwrap());
        assert!(ops.len() > 500, "{}", ops.len());
        let n = |l: Level| ops.iter().filter(|o| level(o).0 == l).count();
        eprintln!(
            "{} operations: {} read, {} change, {} refused",
            ops.len(),
            n(Level::Read),
            n(Level::Change),
            n(Level::Refused)
        );
        let mut broken = 0;
        for o in &ops {
            let mut i = Input::default();
            for p in o
                .params
                .iter()
                .filter(|p| p.required && p.place != "header")
            {
                if own_game(o, &p.name).is_none() {
                    i.params.insert(p.name.clone(), json!("1"));
                }
            }
            if let Err(e) = build(o, &T, &|| Ok(Owner::Group(42)), &i) {
                eprintln!("cannot call {} {}: {e:#}", o.method, o.path);
                broken += 1;
            }
        }
        assert!(broken < 5, "{broken} operations cannot be called");
        for q in [
            "create game pass",
            "restart servers",
            "server logs",
            "translate name description",
            "benchmark",
            "create badge",
            "experiment",
            "game update notification",
            "group announcement",
        ] {
            eprintln!("? {q}");
            for h in find(&ops, q, None, 4) {
                eprintln!("    {:?} {} — {}", h.level, h.call, h.summary);
            }
        }
    }
}

//! The game as players see it on Roblox, for agents: everything on its page in one call ([`overview`]), and
//! the thumbnails of the Home page ([`home_list`], [`home_set`]), which Roblox tests against each other
//! ("thumbnail personalization") when two to five are active.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::cloud::{self, Api, Body};

const THUMB_READ: &str = "universe.thumbnail:read";
const THUMB_WRITE: &str = "universe.thumbnail:write";
/// Roblox's limits for a Home page thumbnail.
const HOME_MAX: usize = 5;
const HOME_BYTES: u64 = 3 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HomeThumb {
    /// The Home page thumbnail's own id (not the image's).
    pub id: String,
    pub image: Option<i64>,
    pub active: bool,
    /// `Approved`, `Reviewing`, `Rejected`.
    pub moderation: String,
    /// Roblox stopped showing it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub spam: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Home {
    pub thumbnails: Vec<HomeThumb>,
    /// The test running now, and since when.
    pub test: Option<String>,
    pub test_since: Option<String>,
}

impl Home {
    pub fn active(&self) -> Vec<String> {
        self.thumbnails
            .iter()
            .filter(|t| t.active)
            .map(|t| t.id.clone())
            .collect()
    }
}

fn home_path(universe: i64, rest: &str) -> String {
    format!("/thumbnail-personalization-api/v1/universes/{universe}/{rest}")
}

/// The Home page thumbnails: those active and those kept aside.
pub fn home_list(api: &Api, universe: i64) -> anyhow::Result<Home> {
    let v = api.request(
        "GET",
        None,
        &home_path(universe, "personalization?status=Active"),
        None,
        THUMB_READ,
    )?;
    let test = &v["personalizedConfigs"][0];
    let running: Vec<&str> = test["thumbnails"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["personalizedThumbnailStatus"] != "Inactive")
        .filter_map(|t| t["homepageThumbnailId"].as_str())
        .collect();
    let mut home = Home {
        thumbnails: vec![],
        test: test["id"].as_str().map(String::from),
        test_since: test["createdUtc"].as_str().map(String::from),
    };
    let mut cursor: Option<String> = None;
    for _ in 0..5 {
        let path = match &cursor {
            Some(c) => format!("thumbnails?nextCursor={}", cloud::urlencode(c)),
            None => "thumbnails".into(),
        };
        let v = api.request("GET", None, &home_path(universe, &path), None, THUMB_READ)?;
        for t in v["homepageThumbnails"].as_array().into_iter().flatten() {
            let Some(id) = t["homepageThumbnailId"].as_str() else {
                continue;
            };
            home.thumbnails.push(HomeThumb {
                id: id.to_string(),
                image: t["assetId"].as_i64(),
                active: running.contains(&id),
                moderation: t["moderationStatus"].as_str().unwrap_or("").to_string(),
                spam: t["homepageThumbnailStatus"] == "Spammy",
            });
        }
        cursor = v["nextCursor"]
            .as_str()
            .filter(|c| !c.is_empty())
            .map(String::from);
        if cursor.is_none() {
            break;
        }
    }
    Ok(home)
}

/// Uploads images as Home page thumbnails and waits for their ids.
fn home_upload(api: &Api, universe: i64, files: &[PathBuf]) -> anyhow::Result<Vec<HomeThumb>> {
    let mut out = vec![];
    for f in files {
        let part = crate::cloudapi::file_part("files", f)?;
        let v = api.request(
            "POST",
            None,
            &home_path(universe, "thumbnails/uploads"),
            Some(Body::Form(Map::new(), vec![part])),
            THUMB_WRITE,
        )?;
        let op = v["fileToOperationIdDict"]
            .as_object()
            .and_then(|m| m.values().find_map(Value::as_str))
            .with_context(|| format!("Roblox did not take {}", f.display()))?
            .to_string();
        let start = Instant::now();
        let done = loop {
            let v = api.request(
                "GET",
                None,
                &home_path(
                    universe,
                    &format!(
                        "thumbnails/uploads/status?operationIds={}",
                        cloud::urlencode(&op)
                    ),
                ),
                None,
                THUMB_READ,
            )?;
            let t = v["uploadThumbnailStatusDict"][&op].clone();
            if t["homepageThumbnailId"].is_string() || t["moderationStatus"] == "Rejected" {
                break t;
            }
            if start.elapsed() > Duration::from_secs(90) {
                bail!(
                    "Roblox is still checking {}: look at the list again in a few minutes and activate it then",
                    f.display()
                );
            }
            std::thread::sleep(Duration::from_secs(2));
        };
        if done["moderationStatus"] == "Rejected" {
            bail!("Roblox's moderation refused {}", f.display());
        }
        out.push(HomeThumb {
            id: done["homepageThumbnailId"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            image: done["assetId"].as_i64(),
            active: false,
            moderation: done["moderationStatus"].as_str().unwrap_or("").to_string(),
            spam: false,
        });
    }
    Ok(out)
}

/// Puts thumbnails on the Home page: `files` are uploaded and join `keep` (the active ones when None).
/// `restart` starts a new test, with statistics from zero; otherwise the running one goes on.
pub fn home_set(
    api: &Api,
    universe: i64,
    files: &[PathBuf],
    keep: Option<&[String]>,
    restart: bool,
) -> anyhow::Result<Home> {
    let now = home_list(api, universe)?;
    let mut ids = keep.map_or_else(|| now.active(), <[String]>::to_vec);
    if let Some(unknown) = ids
        .iter()
        .find(|i| !now.thumbnails.iter().any(|t| t.id == **i))
    {
        bail!(
            "no Home page thumbnail « {unknown} »: take the ids of cloud_home_thumbnails (not image ids)"
        );
    }
    // Everything is checked before anything is sent.
    let n = ids.len() + files.len();
    anyhow::ensure!(n > 0, "at least one thumbnail stays on the Home page");
    anyhow::ensure!(
        n <= HOME_MAX,
        "{n} thumbnails: Roblox takes {HOME_MAX} at most; say which ones to keep"
    );
    for f in files {
        let size = std::fs::metadata(f)
            .with_context(|| format!("cannot read {}", f.display()))?
            .len();
        anyhow::ensure!(
            size <= HOME_BYTES,
            "{}: {:.1} MB, over Roblox's 3 MB; save it as a JPEG",
            f.display(),
            size as f64 / 1_048_576.0
        );
        if let Ok((w, h)) = image::image_dimensions(f) {
            let ratio = f64::from(w) / f64::from(h.max(1));
            anyhow::ensure!(
                (ratio - 16.0 / 9.0).abs() < 0.03 && w <= 1920,
                "{}: {w}×{h}; a Home page thumbnail is 16:9, 1920×1080 at most",
                f.display()
            );
        }
    }
    ids.extend(home_upload(api, universe, files)?.into_iter().map(|t| t.id));
    let (path, body) = match (&now.test, restart) {
        (Some(id), false) => (
            "personalization/update",
            json!({ "id": id, "homepageThumbnailIds": ids }),
        ),
        _ => (
            "personalization/create",
            json!({ "homepageThumbnailIds": ids }),
        ),
    };
    api.request(
        "POST",
        None,
        &home_path(universe, path),
        Some(Body::Json(body)),
        THUMB_WRITE,
    )?;
    home_list(api, universe)
}

// ---------------------------------------------------------------------------------------------
// Everything on the page

fn some(v: &Value, keys: &[&str]) -> Value {
    Value::Object(
        keys.iter()
            .filter(|k| !v[**k].is_null())
            .map(|k| (k.to_string(), v[*k].clone()))
            .collect(),
    )
}

fn about(api: &Api, universe: i64) -> anyhow::Result<Value> {
    let v = api.request(
        "GET",
        None,
        &format!("/cloud/v2/universes/{universe}"),
        None,
        "universe:read",
    )?;
    let mut o = some(
        &v,
        &[
            "displayName",
            "description",
            "visibility",
            "ageRating",
            "privateServerPriceRobux",
            "voiceChatEnabled",
            "createTime",
            "updateTime",
        ],
    );
    let devices: Vec<&str> = ["desktop", "mobile", "tablet", "console", "vr"]
        .into_iter()
        .filter(|d| v[format!("{d}Enabled")] == true)
        .collect();
    o["devices"] = json!(devices);
    let links: Map<String, Value> = v
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, x)| {
            Some((
                k.strip_suffix("SocialLink")?.to_string(),
                x.get("uri")?.clone(),
            ))
        })
        .collect();
    o["links"] = Value::Object(links);
    Ok(o)
}

fn sold(api: &Api, path: &str, list: &str, id: &str, needs: &str) -> anyhow::Result<Value> {
    let v = api.request("GET", None, path, None, needs)?;
    let l: Vec<Value> = v[list]
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            json!({
                "id": p[id], "name": p["name"], "for_sale": p["isForSale"],
                "price": p["priceInformation"]["defaultPriceInRobux"],
            })
        })
        .collect();
    Ok(json!(l))
}

/// What the page could do better, from its facts alone.
fn advice(o: &Value) -> Vec<String> {
    let mut out = vec![];
    let len = |k: &str| o[k].as_array().map(Vec::len);
    if let Some(n) = len("page_thumbnails") {
        if n < 3 {
            out.push(format!(
                "{n} thumbnail(s) on the game page: up to 10 fit, show the main things to do"
            ));
        }
        let mute = o["page_thumbnails"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|t| t["altText"].as_str().is_none_or(str::is_empty))
            .count();
        if mute > 0 {
            out.push(format!("{mute} thumbnail(s) without alt text"));
        }
    }
    if let Some(l) = o["home_thumbnails"]["thumbnails"].as_array() {
        let active = l.iter().filter(|t| t["active"] == true).count();
        if active < 2 {
            out.push(format!(
                "{active} active Home page thumbnail(s): with 2 to 5, Roblox shows each player the one that \
                 makes them play most (cloud_home_thumbnails_set)"
            ));
        }
    }
    if len("events") == Some(0) {
        out.push("no event planned (cloud_event_save)".into());
    }
    if let Some(d) = o["game"]["description"].as_str() {
        let n = d.chars().count();
        if n < 150 {
            out.push(format!(
                "the description is {n} characters long: say what players do and what is new"
            ));
        }
    }
    for k in ["passes", "products"] {
        let off = o[k]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["for_sale"] == false)
            .count();
        if off > 0 {
            out.push(format!("{off} of the {k} not for sale"));
        }
    }
    out
}

/// The game's page in one answer: texts, audience, thumbnails, events, shop, badges and news. A part the key
/// may not read says which permission it lacks, and the others still come.
pub fn overview(api: &Api, universe: i64, place: i64) -> anyhow::Result<Value> {
    type Part<'a> = (
        &'static str,
        Box<dyn Fn() -> anyhow::Result<Value> + Send + Sync + 'a>,
    );
    let parts: Vec<Part> = vec![
        ("game", Box::new(|| about(api, universe))),
        (
            "audience",
            Box::new(|| crate::places::public_numbers(universe)),
        ),
        (
            "page_thumbnails",
            Box::new(|| Ok(json!(cloud::previews_get(api, place)?))),
        ),
        (
            "home_thumbnails",
            Box::new(|| Ok(json!(home_list(api, universe)?))),
        ),
        (
            "events",
            Box::new(|| Ok(json!(cloud::events_list(api, universe, false)?))),
        ),
        (
            "passes",
            Box::new(|| {
                sold(
                    api,
                    &format!("/game-passes/v1/universes/{universe}/game-passes/creator"),
                    "gamePasses",
                    "gamePassId",
                    "game-pass:read",
                )
            }),
        ),
        (
            "products",
            Box::new(|| {
                sold(
                    api,
                    &format!(
                        "/developer-products/v2/universes/{universe}/developer-products/creator"
                    ),
                    "developerProducts",
                    "productId",
                    "developer-product:read",
                )
            }),
        ),
        (
            "badges",
            Box::new(|| {
                let v = api.request(
                    "GET",
                    Some("badges.roblox.com"),
                    &format!("/v1/universes/{universe}/badges?limit=100"),
                    None,
                    "badge:read",
                )?;
                Ok(json!(
                    v["data"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|b| json!({
                            "id": b["id"], "name": b["name"], "enabled": b["enabled"],
                            "awarded": b["statistics"]["awardedCount"],
                            "awarded_yesterday": b["statistics"]["pastDayAwardedCount"],
                        }))
                        .collect::<Vec<_>>()
                ))
            }),
        ),
        (
            "news",
            Box::new(|| {
                let v = api.request(
                    "GET",
                    None,
                    &format!("/game-update-notifications/v1/history/{universe}"),
                    None,
                    "universe:read",
                )?;
                Ok(json!(
                    v.as_array()
                        .into_iter()
                        .flatten()
                        .take(3)
                        .map(|n| some(n, &["content", "createdOn", "impressions", "plays"]))
                        .collect::<Vec<_>>()
                ))
            }),
        ),
    ];
    let results: Vec<(&str, anyhow::Result<Value>)> = std::thread::scope(|s| {
        let running: Vec<_> = parts.iter().map(|(name, f)| (*name, s.spawn(f))).collect();
        running
            .into_iter()
            .map(|(name, h)| {
                let r = h
                    .join()
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("internal error")));
                (name, r)
            })
            .collect()
    });
    let mut o = json!({ "universe": universe, "place": place });
    let mut missing = Map::new();
    let mut first = None;
    let mut read = 0;
    for (name, r) in results {
        match r {
            Ok(v) => {
                o[name] = v;
                if name != "audience" {
                    read += 1;
                }
            }
            Err(e) => {
                missing.insert(name.into(), json!(format!("{e:#}")));
                first.get_or_insert(e);
            }
        }
    }
    // Nothing the key was needed for: say why instead of an empty page.
    if let (0, Some(e)) = (read, first) {
        return Err(e);
    }
    o["to_improve"] = json!(advice(&o));
    if !missing.is_empty() {
        o["not_read"] = Value::Object(missing);
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud::tests::fake;

    const LIST: &str = r#"{"homepageThumbnails":[
        {"homepageThumbnailId":"a","assetId":1,"moderationStatus":"Approved","homepageThumbnailStatus":"Active"},
        {"homepageThumbnailId":"b","assetId":2,"moderationStatus":"Approved","homepageThumbnailStatus":"Spammy"}]}"#;
    const TEST: &str = r#"{"personalizedConfigs":[{"id":"t1","createdUtc":"2026-12-01T00:00:00Z",
        "thumbnails":[{"homepageThumbnailId":"a","personalizedThumbnailStatus":"Active"}]}]}"#;
    const HOME: &str = "/thumbnail-personalization-api/v1/universes/5";

    fn picture(dir: &std::path::Path, name: &str, w: u32, h: u32) -> PathBuf {
        let p = dir.join(name);
        image::RgbImage::new(w, h).save(&p).unwrap();
        p
    }

    #[test]
    fn home_thumbnails_join_the_running_test() {
        let (base, seen) = fake(vec![
            (
                "GET",
                "/thumbnail-personalization-api/v1/universes/5/personalization",
                TEST,
            ),
            (
                "GET",
                "/thumbnail-personalization-api/v1/universes/5/thumbnails/uploads/status",
                r#"{"uploadThumbnailStatusDict":{"op1":{"homepageThumbnailId":"c","assetId":3,"moderationStatus":"Approved"}}}"#,
            ),
            (
                "GET",
                "/thumbnail-personalization-api/v1/universes/5/thumbnails",
                LIST,
            ),
            (
                "POST",
                "/thumbnail-personalization-api/v1/universes/5/thumbnails/uploads",
                r#"{"fileToOperationIdDict":{"new.png":"op1"}}"#,
            ),
            (
                "POST",
                "/thumbnail-personalization-api/v1/universes/5/personalization",
                "{}",
            ),
        ]);
        let api = Api::with_base(base, "k".into());
        let home = home_list(&api, 5).unwrap();
        assert_eq!(home.active(), ["a"]);
        assert!(home.thumbnails[1].spam && !home.thumbnails[1].active);

        let d = tempfile::tempdir().unwrap();
        let new = picture(d.path(), "new.png", 160, 90);
        home_set(&api, 5, std::slice::from_ref(&new), None, false).unwrap();
        let sent = |path: &str| {
            seen.lock()
                .unwrap()
                .iter()
                .find(|(m, p, _)| m == "POST" && *p == format!("{HOME}/{path}"))
                .map(|(_, _, b)| b.clone())
        };
        assert_eq!(
            serde_json::from_str::<Value>(&sent("personalization/update").unwrap()).unwrap(),
            json!({ "id": "t1", "homepageThumbnailIds": ["a", "c"] })
        );
        home_set(&api, 5, &[], Some(&["b".into()]), true).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&sent("personalization/create").unwrap()).unwrap(),
            json!({ "homepageThumbnailIds": ["b"] })
        );

        // Refused before anything is sent.
        let posts = || {
            seen.lock()
                .unwrap()
                .iter()
                .filter(|r| r.0 == "POST")
                .count()
        };
        let before = posts();
        let square = picture(d.path(), "square.png", 90, 90);
        for (files, keep) in [
            (vec![square], None),
            (vec![], Some(vec!["zz".to_string()])),
            (vec![], Some(vec![])),
            (vec![new; 5], None),
        ] {
            assert!(home_set(&api, 5, &files, keep.as_deref(), false).is_err());
        }
        assert_eq!(posts(), before);
    }
}

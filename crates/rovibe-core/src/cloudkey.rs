//! The `agent-cloud` key's permissions: the link that opens Roblox's form with them ticked, and what a key
//! still lacks (Roblox's key introspection).

use anyhow::Context;
use serde::Serialize;
use serde_json::Value;

use crate::cloud::urlencode;

/// A permission of the key: Roblox's name, operations, and what it is for.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Need {
    pub scope: &'static str,
    pub operations: &'static [&'static str],
    #[serde(rename = "for")]
    pub why: &'static str,
    /// Given per experience; the others (assets, badges) by owner, picked on Roblox's form.
    #[serde(skip)]
    pub per_game: bool,
}

const fn need(
    scope: &'static str,
    operations: &'static [&'static str],
    why: &'static str,
    per_game: bool,
) -> Need {
    Need {
        scope,
        operations,
        why,
        per_game,
    }
}

/// What the key is asked for. Left out on purpose: publishing, saves (data stores), bans, messages to
/// players, secrets, ads, and spending Robux.
pub const NEEDS: [Need; 13] = [
    need(
        "universe",
        &["read", "write"],
        "page, news, settings, experiments",
        true,
    ),
    need(
        "universe.place",
        &["read", "write"],
        "name and description",
        true,
    ),
    need("universe.event", &["read", "write"], "events", true),
    need(
        "universe.thumbnail",
        &["read", "write"],
        "Home page thumbnails",
        true,
    ),
    need(
        "asset",
        &["read", "write"],
        "icon, page thumbnails, image uploads",
        false,
    ),
    need("game-pass", &["read", "write"], "game passes", true),
    need(
        "developer-product",
        &["read", "write"],
        "developer products",
        true,
    ),
    need("badge", &["read", "write"], "badges", true),
    need(
        "legacy-universe.badge",
        &["write"],
        "badge names and descriptions",
        false,
    ),
    need(
        "legacy-universe",
        &["manage"],
        "translations of the page",
        false,
    ),
    need(
        "universe.analytics",
        &["read"],
        "Roblox's analytics and benchmarks",
        true,
    ),
    need(
        "universe.user-restriction",
        &["read"],
        "bans (reading)",
        true,
    ),
    need(
        "universe.place.luau-execution-session",
        &["read", "write"],
        "Luau tests in the cloud",
        true,
    ),
];

const FORM: &str = "https://create.roblox.com/dashboard/credentials?prefill=1";

/// Roblox's « new API key » form with the permissions ticked, for these experiences (none: the user picks
/// them there). Roblox takes at most 100 permissions and 4096 bytes in a link.
pub fn link(universes: &[i64]) -> String {
    let with = |universes: &[i64]| {
        let mut url = FORM.to_string();
        let mut n = 0;
        for x in NEEDS {
            let targets: Vec<String> = if x.per_game && !universes.is_empty() {
                universes.iter().map(i64::to_string).collect()
            } else {
                vec![String::new()]
            };
            for t in targets {
                n += 1;
                url.push_str("&scope=");
                url.push_str(&urlencode(&format!(
                    "{}:{t}:{}",
                    x.scope,
                    x.operations.join(",")
                )));
            }
        }
        (url, n)
    };
    let (url, n) = with(universes);
    if n <= 100 && url.len() <= 4096 {
        url
    } else {
        with(&[]).0
    }
}

/// What Roblox says of a key, against what RoVibe asks for.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub name: String,
    pub enabled: bool,
    pub expired: bool,
    pub expires: Option<String>,
    /// `universe.event:write` → what does not work without it.
    pub missing: Vec<(String, String)>,
}

impl Report {
    pub fn works(&self) -> bool {
        self.enabled && !self.expired
    }
}

/// Reads an introspection answer.
pub fn report(v: &Value) -> Report {
    let has = |scope: &str, op: &str| {
        v["scopes"].as_array().into_iter().flatten().any(|s| {
            s["name"] == scope
                && s["operations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|o| o == op)
        })
    };
    Report {
        name: v["name"].as_str().unwrap_or("").to_string(),
        enabled: v["enabled"] != false,
        expired: v["expired"] == true,
        expires: v["expirationTimeUtc"].as_str().map(String::from),
        missing: NEEDS
            .iter()
            .flat_map(|n| n.operations.iter().map(move |o| (n, *o)))
            .filter(|(n, o)| !has(n.scope, o))
            .map(|(n, o)| (format!("{}:{o}", n.scope), n.why.to_string()))
            .collect(),
    }
}

/// Asks Roblox about a key.
pub fn check(key: &str) -> anyhow::Result<Report> {
    let v = crate::stats::Client::new(key)
        .introspect()
        .map_err(|e| anyhow::anyhow!("{e}"))
        .context("Roblox does not know this key")?;
    Ok(report(&v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_link_ticks_the_permissions_of_each_game() {
        let l = link(&[111, 222]);
        assert!(l.starts_with("https://create.roblox.com/dashboard/credentials?prefill=1&scope="));
        assert_eq!(l.matches("prefill=").count(), 1);
        for s in [
            "universe.event%3A111%3Aread%2Cwrite",
            "universe.event%3A222%3Aread%2Cwrite",
            "asset%3A%3Aread%2Cwrite",
        ] {
            assert!(l.contains(s), "{s} not in {l}");
        }
        // Never asked for.
        for s in ["publish", "datastore", "secret", "spend-robux", "ad."] {
            assert!(!l.contains(s), "{s} in {l}");
        }
        assert!(l.len() <= 4096);
        // Too many games for one link: the user picks them on the form.
        let many: Vec<i64> = (0..30).map(|i| 10_000_000_000 + i).collect();
        let l = link(&many);
        assert!(
            l.len() <= 4096 && l.contains("universe.event%3A%3Aread"),
            "{l}"
        );
    }

    #[test]
    fn a_key_says_what_it_lacks() {
        let mut scopes: Vec<_> = NEEDS
            .iter()
            .map(|n| json!({ "name": n.scope, "operations": n.operations }))
            .collect();
        let v = json!({ "name": "k", "enabled": true, "expired": false, "scopes": scopes });
        assert!(report(&v).missing.is_empty() && report(&v).works());
        scopes[2] = json!({ "name": "universe.event", "operations": ["read"] });
        let v = json!({ "name": "k", "enabled": true, "expired": true, "scopes": scopes });
        let r = report(&v);
        assert_eq!(
            r.missing,
            [("universe.event:write".to_string(), "events".to_string())]
        );
        assert!(!r.works());
    }
}

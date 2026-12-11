//! `rovibe stats …` against a fake Open Cloud analytics server, in a throw-away ROVIBE_HOME.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

const KEY: &str = "test-analytics-key-0123456789";

/// Answers like `apis.roblox.com/analytics-query-api`; records the metrics asked for.
fn fake_roblox() -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let s = seen.clone();
    // The first query of the whole game's daily users is rate-limited once (as Roblox answers when
    // over 30 queries a minute): HTTP 429, code 0, empty message.
    let mut throttle_dau = true;
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            let (mut len, mut key) = (0usize, String::new());
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                let (k, v) = h.split_once(':').unwrap_or((h, ""));
                match k.to_ascii_lowercase().as_str() {
                    "content-length" => len = v.trim().parse().unwrap(),
                    "x-api-key" => key = v.trim().to_string(),
                    _ => {}
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let req: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let metric = req["metric"].as_str().unwrap_or("").to_string();
            let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
            s.lock().unwrap().push(format!(
                "{} {metric}",
                &first[..first.find(' ').unwrap_or(0)]
            ));
            let pts = |a: f64, b: f64| {
                serde_json::json!([
                    {"time": "2026-12-03T00:00:00Z", "value": a},
                    {"time": "2026-12-04T00:00:00Z", "value": b, "status": "Projected"}
                ])
            };
            let mut extra = "";
            let (code, answer) = if metric == "DailyActiveUsers"
                && !req["breakdown"].is_array()
                && std::mem::take(&mut throttle_dau)
            {
                extra = "retry-after: 0\r\n";
                (429, serde_json::json!({"code": 0, "message": ""}))
            } else if path.ends_with("/api-keys/v1/introspect")
                && req["apiKey"] == "key-without-scopes"
            {
                // A real key with no permission attached (what Roblox answers for it).
                (
                    200,
                    serde_json::json!({"name": "RoVibe", "authorizedUserId": 1, "scopes": [],
                        "enabled": true, "expired": false}),
                )
            } else if key != KEY {
                (
                    401,
                    serde_json::json!({"code": 16, "message": "Invalid API key"}),
                )
            } else if path.ends_with("/dimension-values") {
                // Like Roblox: filter-only dimensions are listed here; FunnelName only through a funnel
                // metric that does not require it as a filter.
                let dim = req["dimensions"][0].as_str().unwrap_or("").to_string();
                let values: Vec<&str> = match (metric.as_str(), dim.as_str()) {
                    ("CustomEventCount" | "CustomEventSumValue", "CustomEventName") => {
                        vec!["BossDefeated"]
                    }
                    ("EconomyTransactionAmount", "CurrencyType") => vec!["Coins"],
                    ("FunnelUserTotalCount", "FunnelName") => vec!["Onboarding"],
                    _ => vec![],
                };
                if metric == "FunnelStepCompletionRate" {
                    (
                        400,
                        serde_json::json!({"done": true, "error": {"code": 2001, "message": "Dimension FunnelName is required as a filter for metric FunnelStepCompletionRate."}}),
                    )
                } else {
                    (
                        200,
                        serde_json::json!({"done": true, "response": {"values": [{"dimension": dim,
                            "values": values.iter().map(|v| serde_json::json!({"value": v})).collect::<Vec<_>>()}]}}),
                    )
                }
            } else if req["breakdown"].as_array().is_some_and(|b| {
                b.iter().any(|d| {
                    matches!(
                        d.as_str(),
                        Some("CustomEventName" | "CurrencyType" | "FunnelName")
                    )
                })
            }) {
                (
                    400,
                    serde_json::json!({"done": true, "error": {"code": 2001, "message": "Query Validation Errors: Query Error: Dimension is filter-only."}}),
                )
            } else if path.contains("/operations/") {
                (
                    200,
                    serde_json::json!({"done": true, "response": {"values": [{"breakdowns": [], "dataPoints": pts(0.21, 0.19)}]}}),
                )
            } else {
                match metric.as_str() {
                    "DailyActiveUsers" if req["breakdown"].is_array() => (
                        200,
                        serde_json::json!({"done": true, "response": {"values": [
                        {"breakdowns": [{"dimension": "AcquisitionSource", "value": "HomeRecommendations"}], "dataPoints": pts(80.0, 90.0)},
                        {"breakdowns": [{"dimension": "AcquisitionSource", "value": "Search"}], "dataPoints": pts(20.0, 30.0)}]}}),
                    ),
                    "DailyActiveUsers" => (
                        200,
                        serde_json::json!({"done": true, "response": {"values": [{"breakdowns": [], "dataPoints": pts(100.0, 120.0)}]}}),
                    ),
                    "ForwardD7Retention" => (
                        202,
                        serde_json::json!({"done": false, "path": "v1/universes/42/operations/metrics/op-1"}),
                    ),
                    "Visits" => (
                        400,
                        serde_json::json!({"done": true, "error": {"code": 2001, "message": "startTime is too old"}}),
                    ),
                    "CustomEventCount" if req["filter"][0]["values"][0] == "BossDefeated" => (
                        200,
                        serde_json::json!({"done": true, "response": {"values": [
                            {"breakdowns": [], "dataPoints": pts(5.0, 7.0)}]}}),
                    ),
                    "EconomyTransactionAmount" if req["filter"][0]["values"][0] == "Coins" => (
                        200,
                        serde_json::json!({"done": true, "response": {"values": [
                        {"breakdowns": [{"dimension": "FlowType", "value": "Sink"}], "dataPoints": pts(300.0, 250.0)}]}}),
                    ),
                    "FunnelStepCompletionRate" if req["filter"][0]["values"][0] == "Onboarding" => {
                        (
                            200,
                            serde_json::json!({"done": true, "response": {"values": [
                            {"breakdowns": [{"dimension": "FunnelStep", "value": "1"}], "dataPoints": [{"time": "2026-11-07T00:00:00Z", "value": 1.0}]},
                            {"breakdowns": [{"dimension": "FunnelStep", "value": "2"}], "dataPoints": [{"time": "2026-11-07T00:00:00Z", "value": 0.62}]}]}}),
                        )
                    }
                    _ => (
                        200,
                        serde_json::json!({"done": true, "response": {"values": []}}),
                    ),
                }
            };
            let text = answer.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {code} X\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    (base, seen)
}

struct Env {
    home: tempfile::TempDir,
    root: tempfile::TempDir,
    base: String,
}

impl Env {
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", self.home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_ROBLOX_API", &self.base)
            .env("ROVIBE_TODAY", "2026-12-05")
            .env_remove("ROVIBE_KEY_ANALYTICS")
            .env_remove("ROVIBE_AGENT_LABEL")
            .env_remove("ROVIBE_AGENT_ID");
        for v in [
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ] {
            c.env_remove(v);
        }
        c.args(args);
        c
    }

    fn run(&self, args: &[&str]) -> (bool, String, String) {
        let out = self.cmd(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into(),
            String::from_utf8_lossy(&out.stderr).into(),
        )
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        let mut a = args.to_vec();
        a.push("--json");
        let (ok, out, err) = self.run(&a);
        assert!(ok, "rovibe {args:?} failed: {err}{out}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad json from {args:?}: {e}\n{out}"))
    }
}

#[test]
fn key_fetch_show_annotate() {
    let (base, seen) = fake_roblox();
    let e = Env {
        home: tempfile::tempdir().unwrap(),
        root: tempfile::tempdir().unwrap(),
        base,
    };
    std::fs::create_dir_all(e.root.path().join("Boat Race")).unwrap();
    e.json(&["env", "add", "main", e.root.path().to_str().unwrap()]);
    e.json(&["game", "import", e.root.path().to_str().unwrap()]);

    // No key yet: a clear error.
    let (ok, _, err) = e.run(&["stats", "fetch", "--game", "boat-race"]);
    assert!(!ok && err.contains("no analytics key"), "{err}");
    // The key comes on stdin, never on the command line; it is kept in the RoVibe home (no keyring
    // with ROVIBE_HOME) with mode 600, and never shown in full.
    let mut c = e
        .cmd(&["stats", "key", "set", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin
        .take()
        .unwrap()
        .write_all(format!("{KEY}\n").as_bytes())
        .unwrap();
    let out = c.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"file\""));
    let keys = e.json(&["stats", "key", "show"]);
    assert_eq!(keys[0]["set"], true);
    assert_eq!(keys[0]["key"], "test…6789");
    assert!(
        !e.home.path().join("config/config.toml").exists()
            || !std::fs::read_to_string(e.home.path().join("config/config.toml"))
                .unwrap()
                .contains(KEY)
    );

    // No universe id: said so.
    let (ok, _, err) = e.run(&["stats", "fetch", "--game", "boat-race"]);
    assert!(!ok && err.contains("universe"), "{err}");
    e.json(&["game", "edit", "boat-race", "--universe", "42"]);

    let r = e.json(&["stats", "fetch", "--game", "boat-race", "--days", "7"]);
    let r = &r[0];
    assert!(r["points"].as_u64().unwrap() >= 10, "{r}");
    assert!(
        r["errors"]["visits"].as_str().unwrap().contains("2001"),
        "{r}"
    );
    let asked = seen.lock().unwrap().clone();
    assert!(
        asked.iter().any(|x| x == "GET "),
        "the 202 operation was polled: {asked:?}"
    );
    // The rate-limited query was sent again (not split in halves): totals and by-source, plus the retry.
    assert!(r["errors"]["dau"].is_null(), "{r}");
    assert_eq!(
        asked
            .iter()
            .filter(|x| *x == "POST DailyActiveUsers")
            .count(),
        3,
        "{asked:?}"
    );

    let s = e.json(&[
        "stats",
        "series",
        "--game",
        "boat-race",
        "--metric",
        "dau",
        "--days",
        "30",
    ]);
    assert_eq!(
        s.as_array().unwrap().len(),
        1,
        "totals only, not the by-source series: {s}"
    );
    assert_eq!(s[0]["points"][1]["status"], "Projected");
    let s = e.json(&[
        "stats",
        "series",
        "--game",
        "boat-race",
        "--metric",
        "sources",
        "--days",
        "30",
    ]);
    assert_eq!(s.as_array().unwrap().len(), 2);
    let s = e.json(&[
        "stats",
        "series",
        "--game",
        "boat-race",
        "--metric",
        "d7",
        "--days",
        "30",
    ]);
    assert_eq!(s[0]["points"][0]["value"], 0.21);

    // Filter-only dimensions: listed with dimension-values, then one filtered query per value, stored
    // with the full breakdown in the definition's order.
    let series_of = |metric: &str| {
        e.json(&[
            "stats",
            "series",
            "--game",
            "boat-race",
            "--metric",
            metric,
            "--days",
            "60",
        ])
    };
    let ev = series_of("events");
    assert_eq!(ev[0]["breakdown"], "CustomEventName=BossDefeated", "{ev}");
    let eco = series_of("economy");
    assert_eq!(
        eco[0]["breakdown"], "FlowType=Sink;CurrencyType=Coins",
        "{eco}"
    );
    let fun = series_of("funnels");
    assert_eq!(fun.as_array().unwrap().len(), 2, "{fun}");
    assert_eq!(
        fun[1]["breakdown"], "FunnelName=Onboarding;FunnelStep=2",
        "{fun}"
    );

    let show = e.json(&["stats", "show", "--game", "boat-race"]);
    let dau = show["tiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["key"] == "dau")
        .unwrap();
    assert_eq!(dau["avg7"], 110.0);
    assert_eq!(dau["last"]["day"], "2026-12-04");
    let d7 = show["tiles"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["key"] == "d7")
        .unwrap();
    assert_eq!(d7["fractions"], true);

    // Annotations: by hand, and from the game's `update` memory notes.
    let a = e.json(&[
        "stats",
        "annotate",
        "--game",
        "boat-race",
        "--day",
        "2026-12-03",
        "--kind",
        "publish",
        "--text",
        "v1.2",
    ]);
    assert!(a["id"].as_i64().unwrap() > 0);
    let (ok, _, err) = e.run(&[
        "stats",
        "annotate",
        "--game",
        "boat-race",
        "--kind",
        "nope",
        "--text",
        "x",
    ]);
    assert!(!ok && err.contains("is not one of"), "{err}");
    e.json(&[
        "memory",
        "write",
        "Winter update",
        "--game",
        "boat-race",
        "--kind",
        "update",
        "--body",
        "Snow map.",
    ]);
    let all = e.json(&[
        "stats",
        "annotations",
        "--game",
        "boat-race",
        "--days",
        "4000",
    ]);
    let kinds: Vec<&str> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["publish", "update"], "{all}");
    assert_eq!(all[1]["note"], "boat-race/Winter update");

    let sum = e.json(&["stats", "summary", "--game", "boat-race"]);
    let sum = sum["summary"].as_str().unwrap();
    assert!(
        sum.contains("Daily players") && sum.contains("BossDefeated"),
        "{sum}"
    );

    // A wrong key: one clear error, the other metrics are not tried.
    std::fs::write(
        e.home.path().join("data/keys/analytics"),
        "wrong-key-000000000",
    )
    .unwrap();
    let r = e.json(&["stats", "fetch", "--game", "boat-race"]);
    let errs = r[0]["errors"].as_object().unwrap();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(
        errs.values()
            .next()
            .unwrap()
            .as_str()
            .unwrap()
            .contains("universe.analytics:read")
    );

    // A key without any permission: Roblox's introspection says so, and the summary agents read says the
    // fetch failed (the older numbers stay).
    std::fs::write(
        e.home.path().join("data/keys/analytics"),
        "key-without-scopes",
    )
    .unwrap();
    let r = e.json(&["stats", "fetch", "--game", "boat-race"]);
    let err = r[0]["errors"]
        .as_object()
        .unwrap()
        .values()
        .next()
        .unwrap()
        .clone();
    assert!(
        err.as_str().unwrap().contains("no permission at all"),
        "{err}"
    );
    let sum = e.json(&["stats", "summary", "--game", "boat-race"]);
    let sum = sum["summary"].as_str().unwrap();
    assert!(
        sum.contains("FAILED") && sum.contains("no permission at all"),
        "{sum}"
    );
    assert!(
        sum.contains("Daily players"),
        "older numbers still shown: {sum}"
    );
}

#[test]
fn template_and_timer_print() {
    let (base, _) = fake_roblox();
    let e = Env {
        home: tempfile::tempdir().unwrap(),
        root: tempfile::tempdir().unwrap(),
        base,
    };
    let (ok, out, _) = e.run(&["stats", "instrument", "--print"]);
    assert!(
        ok && out.contains("==> Stats.luau <==") && out.contains("LogOnboardingFunnelStepEvent")
    );
    let (ok, out, _) = e.run(&["stats", "instrument", "--print", "--language", "roblox-ts"]);
    assert!(ok && out.contains("stats-auto.server.ts"));
    let (ok, out, _) = e.run(&["stats", "timer", "install", "--print"]);
    assert!(ok && out.contains("OnCalendar=daily") && out.contains("stats fetch --all"));
    let (ok, _, err) = e.run(&["stats", "timer", "install"]);
    assert!(!ok && err.contains("ROVIBE_NO_TIMERS"), "{err}");
    let m = e.json(&["stats", "metrics"]);
    assert!(
        m.as_array()
            .unwrap()
            .iter()
            .any(|d| d["metric"] == "ForwardD1Retention")
    );
}

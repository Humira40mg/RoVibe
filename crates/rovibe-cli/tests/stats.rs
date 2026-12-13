//! `rovibe stats …` (keys, annotations, the Stats module and its Live updates) in a throw-away
//! ROVIBE_HOME. RoVibe no longer reads Roblox's own analytics: no fake Open Cloud is needed here.

use std::io::Write;
use std::process::{Command, Stdio};

const KEY: &str = "test-live-key-0123456789";

struct Env {
    home: tempfile::TempDir,
    root: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        Env {
            home: tempfile::tempdir().unwrap(),
            root: tempfile::tempdir().unwrap(),
        }
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", self.home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_ROBLOX_API", "http://127.0.0.1:9")
            .env_remove("ROVIBE_KEY_ANALYTICS")
            .env_remove("ROVIBE_KEY_LIVE")
            .env_remove("ROVIBE_AGENT_LABEL")
            .env_remove("ROVIBE_AGENT_ID");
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
fn keys_and_annotations() {
    let e = Env::new();
    std::fs::create_dir_all(e.root.path().join("Boat Race")).unwrap();
    e.json(&["env", "add", "main", e.root.path().to_str().unwrap()]);
    e.json(&["game", "import", e.root.path().to_str().unwrap()]);

    // The key comes on stdin, never on the command line; it is kept in the RoVibe home (no keyring
    // with ROVIBE_HOME) with mode 600, and never shown in full.
    let mut c = e
        .cmd(&["stats", "key", "set", "live", "--json"])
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
    let live = keys
        .as_array()
        .unwrap()
        .iter()
        .find(|k| k["name"] == "live")
        .unwrap();
    assert_eq!(live["set"], true);
    assert_eq!(live["key"], "test…6789");
    // The removed analytics commands are gone.
    let (ok, _, _) = e.run(&["stats", "fetch", "--game", "boat-race"]);
    assert!(!ok);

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
    let id = a["id"].as_i64().unwrap().to_string();
    e.json(&["stats", "unannotate", &id]);
}

#[test]
fn template_and_live_module_updates() {
    let e = Env::new();
    let (ok, out, _) = e.run(&["stats", "instrument", "--print"]);
    assert!(
        ok && out.contains("==> Stats.luau <==") && out.contains("LogOnboardingFunnelStepEvent")
    );
    let (ok, out, _) = e.run(&["stats", "instrument", "--print", "--language", "roblox-ts"]);
    assert!(ok && out.contains("stats-auto.server.ts"));
    // The old daily timer can only be looked at or removed now.
    let (ok, _, _) = e.run(&["stats", "timer", "install"]);
    assert!(!ok);

    // A game with a Rojo project gets the module; an older Live is brought up to date.
    let code = e.root.path().join("Boat Race/code");
    std::fs::create_dir_all(&code).unwrap();
    std::fs::write(
        code.join("default.project.json"),
        r#"{"name":"x","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src/server"}}}"#,
    )
    .unwrap();
    e.json(&["env", "add", "main", e.root.path().to_str().unwrap()]);
    e.json(&["game", "import", e.root.path().to_str().unwrap()]);
    let r = e.json(&["stats", "instrument", "--game", "boat-race"]);
    assert!(r["live_updated"].is_null(), "{r}");
    let up = e.json(&["stats", "update-module"]);
    assert_eq!(up["updated"].as_array().unwrap().len(), 0, "{up}");
    let version = up["version"].as_i64().unwrap();
    let live = code.join("src/server/RoVibe/Live.luau");
    let text = std::fs::read_to_string(&live).unwrap();
    std::fs::write(
        &live,
        text.replace(&format!("Live.VERSION = {version}"), "Live.VERSION = 0"),
    )
    .unwrap();
    let up = e.json(&["stats", "update-module"]);
    assert_eq!(up["updated"][0]["game"], "boat-race", "{up}");
    assert_eq!(up["updated"][0]["from"], 0);
    assert_eq!(std::fs::read_to_string(&live).unwrap(), text);
}

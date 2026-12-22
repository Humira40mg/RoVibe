//! `rovibe memory …` in a throw-away ROVIBE_HOME: notes, search, links, module scan, history.

use std::path::Path;
use std::process::Command;

struct Env {
    home: tempfile::TempDir,
    root: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        let e = Env {
            home: tempfile::tempdir().unwrap(),
            root: tempfile::tempdir().unwrap(),
        };
        for g in ["Boat Race", "Sky Islands"] {
            std::fs::create_dir_all(e.root.path().join(g).join("code/src")).unwrap();
        }
        e.json(&["env", "add", "main", e.root.path().to_str().unwrap()]);
        e.json(&["env", "set-folder", "main", "code", "{game}/code"]);
        e.json(&["game", "import", e.root.path().to_str().unwrap()]);
        e
    }

    fn run(&self, args: &[&str]) -> (bool, String, String) {
        let out = Command::new(env!("CARGO_BIN_EXE_rovibe"))
            .env("ROVIBE_HOME", self.home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env_remove("ROVIBE_AGENT_LABEL")
            .env_remove("ROVIBE_AGENT_ID")
            .args(args)
            .output()
            .unwrap();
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

    fn vault(&self) -> std::path::PathBuf {
        self.root.path().join("_memory")
    }
}

fn write(p: &Path, s: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, s).unwrap();
}

#[test]
fn notes_search_links_history() {
    let e = Env::new();
    let w = e.json(&[
        "memory",
        "write",
        "Shop",
        "--game",
        "boat-race",
        "--kind",
        "system",
        "--tags",
        "economy,ui",
        "--body",
        "Sells boat skins. Prices in [[Economy]].",
    ]);
    assert_eq!(w["path"], "boat-race/Shop");
    assert!(e.vault().join("boat-race/Shop.md").is_file());
    let text = std::fs::read_to_string(e.vault().join("boat-race/Shop.md")).unwrap();
    assert!(
        text.starts_with("---\n") && text.contains("kind: system") && text.contains("by: user"),
        "{text}"
    );
    // The game's index note lists it.
    let idx = std::fs::read_to_string(e.vault().join("boat-race/Boat Race.md")).unwrap();
    assert!(idx.contains("[[boat-race/Shop|Shop]]"), "{idx}");

    // A note written by hand in Obsidian is picked up.
    write(
        &e.vault().join("boat-race/Economy.md"),
        "---\ngame: boat-race\nkind: system\n---\n\nCoins from races.\n",
    );
    let hits = e.json(&["memory", "search", "skins"]);
    assert_eq!(hits[0]["path"], "boat-race/Shop");
    assert!(hits[0]["snippet"].as_str().unwrap().contains("«skins»"));
    assert_eq!(
        e.json(&["memory", "search", "skins", "--game", "sky-islands"]),
        serde_json::json!([])
    );
    let n = e.json(&["memory", "show", "Economy"]);
    assert!(
        n["backlinks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["path"] == "boat-race/Shop"),
        "{n}"
    );
    let g = e.json(&["memory", "related", "Economy", "--depth", "1"]);
    assert!(g["nodes"].as_array().unwrap().len() >= 2, "{g}");

    // Append, then replace: the old version goes to history.
    e.json(&[
        "memory",
        "write",
        "Shop",
        "--game",
        "boat-race",
        "--append",
        "--body",
        "Sale on Fridays.",
    ]);
    let n = e.json(&["memory", "show", "boat-race/Shop"]);
    assert!(n["body"].as_str().unwrap().contains("Sells boat skins"));
    assert!(n["body"].as_str().unwrap().contains("Sale on Fridays"));
    assert_eq!(n["tags"], serde_json::json!(["economy", "ui"]));
    let w = e.json(&[
        "memory",
        "write",
        "Shop",
        "--game",
        "boat-race",
        "--body",
        "Rewritten.",
    ]);
    assert!(Path::new(w["previous"].as_str().unwrap()).is_file());

    let (ok, _, err) = e.run(&["memory", "rm", "Shop"]);
    assert!(!ok && err.contains("--yes"));
    let r = e.json(&["memory", "rm", "boat-race/Shop", "--yes"]);
    assert!(r["kept"].as_str().unwrap().contains(".rovibe-history"));
    assert!(!e.vault().join("boat-race/Shop.md").exists());
    let (ok, _, err) = e.run(&["memory", "show", "boat-race/Shop"]);
    assert!(!ok && err.contains("no note"), "{err}");

    let p = e.json(&["memory", "path"]);
    assert!(p["obsidian"].as_str().unwrap().starts_with("obsidian://"));
    let b = e.json(&["memory", "briefing", "--game", "boat-race"]);
    assert!(
        b["briefing"]
            .as_str()
            .unwrap()
            .contains("Game memory: Boat Race"),
        "{b}"
    );
    let s = e.json(&["memory", "sync", "--rebuild"]);
    assert!(s["added"].as_u64().unwrap() >= 2, "{s}");
}

#[test]
fn scan_maps_modules_and_keeps_user_text() {
    let e = Env::new();
    let src = e.root.path().join("Boat Race/code/src");
    write(
        &src.join("server/Boats.server.luau"),
        "local Util = require(game.ReplicatedStorage.Shared.Util)\nlocal Data = require(script.Parent.Data)\n",
    );
    write(
        &src.join("server/Data.luau"),
        "-- require(nope)\nreturn {}\n",
    );
    write(&src.join("shared/Util.luau"), "return {}\n");
    let r = e.json(&["memory", "scan", "--game", "boat-race"]);
    assert_eq!(r[0]["modules"], 3, "{r}");
    assert_eq!(r[0]["links"], 2, "{r}");
    let n = e.json(&["memory", "show", "boat-race/modules/Util"]);
    assert!(
        n["backlinks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b["path"] == "boat-race/modules/Boats"),
        "{n}"
    );
    assert_eq!(n["generated"], true);

    // Text the user adds below the scan block survives a rescan; a vanished module with
    // user text is kept and marked missing.
    let f = e.vault().join("boat-race/modules/Data.md");
    let t = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, format!("{t}\nKeep saves under 4 MB.\n")).unwrap();
    std::fs::remove_file(src.join("server/Data.luau")).unwrap();
    std::fs::remove_file(src.join("shared/Util.luau")).unwrap();
    let r = e.json(&["memory", "scan", "--all"]);
    let boat = r
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["game"] == "boat-race")
        .unwrap();
    assert_eq!(boat["removed"], 1, "{r}");
    assert_eq!(boat["missing"], 1, "{r}");
    let t = std::fs::read_to_string(&f).unwrap();
    assert!(
        t.contains("Keep saves under 4 MB.") && t.contains("missing: true"),
        "{t}"
    );
    assert!(!e.vault().join("boat-race/modules/Util.md").exists());
    let mods = std::fs::read_to_string(e.vault().join("boat-race/Modules.md")).unwrap();
    assert!(mods.contains("Boats"), "{mods}");
}

#[test]
fn emojis_of_the_notes() {
    use std::os::unix::fs::PermissionsExt;
    let e = Env::new();
    for (t, kind) in [("Shop", "system"), ("Saves", "system"), ("Odd", "lesson")] {
        e.json(&[
            "memory",
            "write",
            t,
            "--game",
            "boat-race",
            "--kind",
            kind,
            "--body",
            "Text.",
        ]);
    }
    // Answers by the number each title has in the question; nothing usable for « Odd ».
    let claude = e.home.path().join("claude");
    write(
        &claude,
        "#!/bin/sh\necho \"$@\" > \"$0.args\"\nn() { echo \"$2\" | sed -n \"s/^\\([0-9]*\\)\\. $1 (.*/\\1/p\" | grep . || echo 0; }\n\
         echo \"[[$(n Shop \"$2\"),\\\"🛒\\\"],[$(n Saves \"$2\"),\\\"💾\\\"],[$(n Odd \"$2\"),\\\"odd\\\"]]\"\n",
    );
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    let icons = |args: &[&str]| -> serde_json::Value {
        let out = Command::new(env!("CARGO_BIN_EXE_rovibe"))
            .env("ROVIBE_HOME", e.home.path())
            .env("ROVIBE_CLAUDE", &claude)
            .args(["memory", "icons", "--json"])
            .args(args)
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&out.stderr)))
    };
    // The user's pick comes first and stays.
    let r = icons(&["--note", "boat-race/Saves", "--emoji", "🐷"]);
    assert_eq!(r["emoji"], "🐷");
    let r = icons(&["--game", "boat-race"]);
    assert_eq!((&r["picked"], &r["waiting"]), (&1.into(), &0.into()), "{r}");
    let args = std::fs::read_to_string(e.home.path().join("claude.args")).unwrap();
    assert!(args.contains("--model haiku"), "{args}");
    let kept: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(e.vault().join(".rovibe-icons.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(kept["boat-race/Shop"]["emoji"], "🛒");
    assert_eq!(kept["boat-race/Saves"]["emoji"], "🐷");
    // No idea is an answer too: the note is not asked about again.
    assert_eq!(kept["boat-race/Odd"]["by"], "none");
    std::fs::remove_file(e.home.path().join("claude.args")).unwrap();
    assert_eq!(icons(&["--game", "boat-race"])["picked"], 0);
    assert!(!e.home.path().join("claude.args").exists());
}

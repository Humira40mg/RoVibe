//! End-to-end runs of the `rovibe` binary in a throw-away ROVIBE_HOME.

use std::process::Command;

fn rovibe(home: &std::path::Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_rovibe"))
        .env("ROVIBE_HOME", home)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

fn json(home: &std::path::Path, args: &[&str]) -> serde_json::Value {
    let mut a = args.to_vec();
    a.push("--json");
    let (ok, out, err) = rovibe(home, &a);
    assert!(ok, "rovibe {args:?} failed: {err}{out}");
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad json from {args:?}: {e}\n{out}"))
}

#[test]
fn environments_and_games() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for g in ["Survive The Night !", "Rhythm Fest", "_shared"] {
        std::fs::create_dir(root.path().join(g)).unwrap();
    }
    let h = home.path();

    let (ok, _, err) = rovibe(h, &["game", "add", "X"]);
    assert!(!ok && err.contains("rovibe env add"), "{err}");

    let env = json(h, &["env", "add", "roblox", root.path().to_str().unwrap()]);
    assert_eq!(env["active"], true);
    let env = json(h, &["env", "set-folder", "roblox", "code", "{game}/src"]);
    assert_eq!(env["folders"]["code"], "{game}/src");

    let imp = json(h, &["game", "import", root.path().to_str().unwrap()]);
    let slugs: Vec<_> = imp["added"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["slug"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        slugs,
        ["rhythm-fest", "survive-the-night"],
        "folders starting with _ are skipped"
    );

    let g = json(
        h,
        &[
            "game",
            "edit",
            "rhythm-fest",
            "--universe",
            "123",
            "--place",
            "456",
        ],
    );
    assert_eq!(g["game"]["universe_id"], 123);
    assert!(
        g["folders"]["code"]
            .as_str()
            .unwrap()
            .ends_with("Rhythm Fest/src")
    );

    let list = json(h, &["game", "list"]);
    assert_eq!(list.as_array().unwrap().len(), 2);

    let (ok, _, err) = rovibe(h, &["game", "rm", "rhythm-fest"]);
    assert!(!ok && err.contains("--yes"));
    json(h, &["game", "rm", "rhythm-fest", "--yes"]);

    let j = json(h, &["journal"]);
    assert_eq!(
        j.as_array().unwrap().len(),
        4,
        "2 adds, 1 edit, 1 remove: {j}"
    );

    let (ok, out, _) = rovibe(h, &["game", "show", "nope", "--json"]);
    assert!(!ok);
    assert!(out.contains("\"error\""));

    let cfg = std::fs::read_to_string(h.join("config/config.toml")).unwrap();
    assert!(
        cfg.contains("[[environment]]") && cfg.contains("active_environment = \"roblox\""),
        "{cfg}"
    );
}

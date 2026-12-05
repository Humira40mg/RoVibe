//! End-to-end runs of the `rovibe` binary in a throw-away ROVIBE_HOME.

use std::process::Command;

fn rovibe(home: &std::path::Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_rovibe"))
        .env("ROVIBE_HOME", home)
        .env("ROVIBE_NO_TIMERS", "1")
        .env_remove("ROVIBE_AGENT_LABEL")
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

#[test]
fn locks_from_the_command_line() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    // Owners are real processes: two sleepers stand in for two agent sessions.
    let mut a = Command::new("sleep").arg("60").spawn().unwrap();
    let mut b = Command::new("sleep").arg("60").spawn().unwrap();
    let (pa, pb) = (a.id().to_string(), b.id().to_string());

    let r = json(
        h,
        &[
            "lock",
            "acquire",
            "studio",
            "--ttl",
            "10m",
            "--owner-pid",
            &pa,
            "--as",
            "boat-ui",
        ],
    );
    assert_eq!(r["outcome"], "acquired");
    assert_eq!(r["lock"]["holder_label"], "agent:boat-ui");
    let (ok, _, err) = rovibe(h, &["lock", "acquire", "studio", "--owner-pid", &pb]);
    assert!(!ok && err.contains("held by agent:boat-ui"), "{err}");
    let (ok, _, err) = rovibe(h, &["lock", "release", "studio", "--owner-pid", &pb]);
    assert!(!ok && err.contains("only its holder"), "{err}");

    // b waits in the queue while a dies: b gets the lock within its wait.
    let waiter = Command::new(env!("CARGO_BIN_EXE_rovibe"))
        .env("ROVIBE_HOME", h)
        .env("ROVIBE_NO_TIMERS", "1")
        .args([
            "lock",
            "acquire",
            "studio",
            "--wait",
            "20s",
            "--owner-pid",
            &pb,
            "--json",
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    let s = json(h, &["lock", "status"]);
    assert_eq!(s["queue"].as_array().unwrap().len(), 1, "{s}");
    a.kill().unwrap();
    a.wait().unwrap();
    let out = waiter.wait_with_output().unwrap();
    let r: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["outcome"], "acquired", "{r}");

    let r = json(
        h,
        &["lock", "renew", "studio", "--ttl", "5m", "--owner-pid", &pb],
    );
    assert!(r["expires_at"].as_i64().unwrap() > 0);
    // `break` is for people at a terminal: refused here (stdin is not a TTY).
    let (ok, _, err) = rovibe(h, &["lock", "break", "studio", "--i-am-human"]);
    assert!(!ok && err.contains("for people"), "{err}");

    b.kill().unwrap();
    b.wait().unwrap();
    let s = json(h, &["lock", "status"]);
    assert!(
        s["locks"].as_array().unwrap().is_empty(),
        "dead owner reaped: {s}"
    );
    let j = json(h, &["journal"]);
    let actions: Vec<&str> = j
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    for a in [
        "lock.acquired",
        "lock.queued",
        "lock.reaped",
        "lock.renewed",
    ] {
        assert!(actions.contains(&a), "{a} missing in {actions:?}");
    }
}

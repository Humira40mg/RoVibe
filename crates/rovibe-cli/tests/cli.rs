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
    assert!(!ok && err.contains("only a holder"), "{err}");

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

    // Two at once: a third process gets a place next to b, and the status shows both.
    assert_eq!(json(h, &["lock", "holders", "studio"])["holders"], 1);
    assert_eq!(json(h, &["lock", "holders", "studio", "2"])["holders"], 2);
    let (ok, _, err) = rovibe(h, &["lock", "holders", "gpu", "9"]);
    assert!(!ok && err.contains("between 1 and 8"), "{err}");
    let mut c = Command::new("sleep").arg("60").spawn().unwrap();
    let pc = c.id().to_string();
    let r = json(h, &["lock", "acquire", "studio", "--owner-pid", &pc]);
    assert_eq!(r["outcome"], "acquired", "{r}");
    let s = json(h, &["lock", "status"]);
    assert_eq!(s["locks"].as_array().unwrap().len(), 2, "{s}");
    assert_eq!(s["holders_allowed"]["studio"], 2, "{s}");
    let r = json(h, &["lock", "release", "studio", "--owner-pid", &pc]);
    assert_eq!(r["lock"]["owner_pid"].as_u64(), Some(c.id() as u64), "{r}");
    c.kill().unwrap();
    c.wait().unwrap();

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

#[test]
fn import_a_studio_place_as_a_luau_game() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let h = home.path();
    json(h, &["env", "add", "roblox", root.path().to_str().unwrap()]);
    let place = root.path().join("legacy.rbxlx");
    std::fs::write(
        &place,
        r#"<roblox version="4">
  <Item class="ServerScriptService" referent="RBX1">
    <Properties><string name="Name">ServerScriptService</string></Properties>
    <Item class="Script" referent="RBX2">
      <Properties>
        <string name="Name">Main</string>
        <ProtectedString name="Source"><![CDATA[print("hello")]]></ProtectedString>
      </Properties>
    </Item>
  </Item>
  <Item class="Workspace" referent="RBX3">
    <Properties><string name="Name">Workspace</string></Properties>
    <Item class="Part" referent="RBX4">
      <Properties><string name="Name">Lava</string></Properties>
      <Item class="Script" referent="RBX5">
        <Properties>
          <string name="Name">Kill</string>
          <ProtectedString name="Source"><![CDATA[-- kill]]></ProtectedString>
        </Properties>
      </Item>
    </Item>
  </Item>
</roblox>"#,
    )
    .unwrap();
    let before = std::fs::read(&place).unwrap();
    let r = json(
        h,
        &[
            "game",
            "import-place",
            place.to_str().unwrap(),
            "--name",
            "Old Obby",
        ],
    );
    assert_eq!(r["game"]["language"], "luau");
    assert_eq!(r["report"]["scripts_extracted"], 1);
    let code = root.path().join("Old Obby/code");
    assert_eq!(
        std::fs::read_to_string(code.join("src/ServerScriptService/Main.server.luau")).unwrap(),
        "print(\"hello\")"
    );
    assert!(code.join(".claude/skills/luau-rojo/SKILL.md").exists());
    assert!(!code.join(".claude/skills/roblox-ts").exists());
    assert!(
        std::fs::read_to_string(code.join("CLAUDE.md"))
            .unwrap()
            .contains("Never use roblox-ts")
    );
    assert!(
        std::fs::read_to_string(code.join("IMPORT.md"))
            .unwrap()
            .contains("Lava")
    );
    assert!(
        root.path().join("Old Obby/worlds/world.rbxlx").exists()
            || root.path().join("Old Obby/worlds/world.rbxl").exists()
    );
    assert_eq!(std::fs::read(&place).unwrap(), before, "original untouched");

    // A second import with the same name is refused and leaves no half-registered game.
    let (ok, _, _) = rovibe(
        h,
        &[
            "game",
            "import-place",
            place.to_str().unwrap(),
            "--name",
            "Old Obby",
        ],
    );
    assert!(!ok);
    let list = json(h, &["game", "list"]);
    assert_eq!(list.as_array().unwrap().len(), 1);

    // Into a game added before with only its ids: the game keeps its ids and gets the code.
    json(
        h,
        &[
            "game",
            "add",
            "Linked",
            "--place",
            "7654321098",
            "--universe",
            "1234567890",
        ],
    );
    let r = json(
        h,
        &[
            "game",
            "import-place",
            place.to_str().unwrap(),
            "--into",
            "linked",
        ],
    );
    assert_eq!(r["game"]["slug"], "linked");
    assert_eq!(r["game"]["place_id"], 7654321098_i64);
    assert!(
        root.path()
            .join("Linked/code/src/ServerScriptService/Main.server.luau")
            .exists()
    );
    // Again: refused (it has code now), and the game stays.
    let (ok, _, _) = rovibe(
        h,
        &[
            "game",
            "import-place",
            place.to_str().unwrap(),
            "--into",
            "linked",
        ],
    );
    assert!(!ok);
    assert_eq!(json(h, &["game", "list"]).as_array().unwrap().len(), 2);

    let r = json(h, &["game", "set-language", "old-obby", "roblox-ts"]);
    assert_eq!(r["game"]["language"], "roblox-ts");
    assert!(code.join(".claude/skills/roblox-ts/SKILL.md").exists());
}

/// A game made from nothing is in TypeScript unless the user picks Luau; one that comes with files keeps
/// the language of its code.
#[test]
fn new_games_start_in_typescript() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    let h = home.path();
    json(h, &["env", "add", "roblox", root.path().to_str().unwrap()]);

    json(h, &["game", "add", "Boat Race"]);
    let shown = json(h, &["game", "show", "boat-race"]);
    assert_eq!(shown["game"]["language"], "roblox-ts", "{shown}");
    let code = root.path().join("Boat Race/code");
    assert!(code.join("src/server/main.server.ts").is_file());
    let md = std::fs::read_to_string(code.join("CLAUDE.md")).unwrap();
    assert!(md.contains("written in TypeScript"));

    json(h, &["game", "add", "Obby", "--language", "luau"]);
    let shown = json(h, &["game", "show", "obby"]);
    assert_eq!(shown["game"]["language"], "luau");
    assert!(!root.path().join("Obby/code/package.json").exists());

    let old = root.path().join("Old Game");
    std::fs::create_dir_all(old.join("code/src")).unwrap();
    std::fs::write(old.join("code/src/Main.server.luau"), "print(1)\n").unwrap();
    json(
        h,
        &["game", "add", "Old Game", "--folder", old.to_str().unwrap()],
    );
    let shown = json(h, &["game", "show", "old-game"]);
    assert!(shown["game"]["language"].is_null(), "{shown}");
    assert!(!old.join("code/package.json").exists());

    let (ok, _, _) = rovibe(h, &["game", "add", "X", "--language", "kotlin"]);
    assert!(!ok);
}

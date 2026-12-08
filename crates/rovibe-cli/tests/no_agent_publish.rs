//! Only the human publishes (plan §8). Agents reach RoVibe through the `rovibe` binary (CLI, `rovibe mcp`,
//! `rovibe gateway`): none of it may be able to give a version to players.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

const KEY: &str = "save-key-0123456789abcdef";

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

/// Every Rust source of the crates linked into `rovibe`.
fn agent_sources() -> Vec<(String, String)> {
    let mut out = vec![];
    for c in ["rovibe-core", "rovibe-cli", "rovibe-mcp"] {
        let mut stack = vec![root().join(c).join("src")];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push((
                        p.display().to_string(),
                        std::fs::read_to_string(&p).unwrap(),
                    ));
                }
            }
        }
    }
    out
}

#[test]
fn rovibe_does_not_depend_on_the_window() {
    for c in ["rovibe-core", "rovibe-cli", "rovibe-mcp"] {
        let toml = std::fs::read_to_string(root().join(c).join("Cargo.toml")).unwrap();
        assert!(
            !toml.contains("rovibe-gtk"),
            "{c} depends on rovibe-gtk, which holds the live publish code"
        );
    }
    // The resolved graph too (catches a path through another crate).
    let out = Command::new(env!("CARGO"))
        .args([
            "tree",
            "-p",
            "rovibe-cli",
            "-e",
            "normal",
            "--prefix",
            "none",
            "--offline",
        ])
        .current_dir(root())
        .output()
        .unwrap();
    if out.status.success() {
        let tree = String::from_utf8_lossy(&out.stdout);
        assert!(!tree.contains("rovibe-gtk"), "{tree}");
    }
}

#[test]
fn only_saved_versions_exist_in_agent_code() {
    for (file, src) in agent_sources() {
        for (i, line) in src.lines().enumerate() {
            let l = line.trim();
            if l.starts_with("//") {
                continue;
            }
            if l.starts_with("impl") && l.contains("VersionKind for") {
                assert!(
                    l.contains("VersionKind for Saved"),
                    "{file}:{}: a version kind other than Saved: {l}",
                    i + 1
                );
            }
            assert!(
                !l.contains("PUBLISHED: bool = true"),
                "{file}:{}: {l}",
                i + 1
            );
            for bad in [
                "versionType=Published",
                "\"published\": true",
                "\"published\":true",
            ] {
                assert!(!l.contains(bad), "{file}:{}: {l}", i + 1);
            }
        }
    }
    let bin = std::fs::read(env!("CARGO_BIN_EXE_rovibe")).unwrap();
    for bad in [&b"\"published\":true"[..], b"versionType=Published"] {
        assert!(
            !bin.windows(bad.len()).any(|w| w == bad),
            "the rovibe binary contains {}",
            String::from_utf8_lossy(bad)
        );
    }
}

#[test]
fn no_cli_command_publishes() {
    let out = Command::new(env!("CARGO_BIN_EXE_rovibe"))
        .arg("--help")
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&out.stdout);
    let cmds: Vec<&str> = help
        .lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .collect();
    assert!(cmds.contains(&"publish-saved"), "{cmds:?}");
    for c in &cmds {
        assert!(
            !c.contains("publish") || *c == "publish-saved",
            "command {c}"
        );
    }
    let out = Command::new(env!("CARGO_BIN_EXE_rovibe"))
        .args(["publish-saved", "--help"])
        .output()
        .unwrap();
    let help = String::from_utf8_lossy(&out.stdout).to_lowercase();
    for bad in ["--published", "--version-type", "--live"] {
        assert!(!help.contains(bad), "{help}");
    }
}

/// One request seen by the fake server: method, path, API key, body.
type Seen = Arc<Mutex<Vec<(String, String, String, Vec<u8>)>>>;

/// Answers like `apis.roblox.com/assets/v1`: records each request.
fn fake_assets() -> (String, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let s = seen.clone();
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
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("").to_string();
            let path = parts.next().unwrap_or("").to_string();
            s.lock()
                .unwrap()
                .push((method.clone(), path.clone(), key.clone(), body));
            let (code, answer) = if key != KEY {
                (401, r#"{"message":"Invalid API Key"}"#.to_string())
            } else if method == "PATCH" && path == "/assets/v1/assets/777" {
                (
                    200,
                    r#"{"path":"operations/op-1","done":false}"#.to_string(),
                )
            } else if method == "GET" && path == "/assets/v1/operations/op-1" {
                (
                    200,
                    r#"{"path":"operations/op-1","done":true,"response":{"path":"assets/777","revisionId":"12","isPublished":false}}"#
                        .to_string(),
                )
            } else {
                (404, r#"{"message":"not found"}"#.to_string())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    (base, seen)
}

#[test]
fn publish_saved_sends_a_saved_version() {
    let (base, seen) = fake_assets();
    let home = tempfile::tempdir().unwrap();
    let root_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root_dir.path().join("Boat Race")).unwrap();
    let world = root_dir.path().join("world.rbxlx");
    std::fs::write(&world, place_xml("Main", "print('boat')")).unwrap();
    let run = |args: &[&str], key: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_ROBLOX_API", &base)
            .env_remove("ROVIBE_KEY_AGENT_SAVE")
            .env_remove("ROVIBE_AGENT_LABEL");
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
        if let Some(k) = key {
            c.env("ROVIBE_KEY_AGENT_SAVE", k);
        }
        let out = c.args(args).stdin(Stdio::null()).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    let r = root_dir.path().to_str().unwrap();
    assert!(run(&["env", "add", "main", r], None).0);
    assert!(run(&["game", "import", r], None).0);
    let w = world.to_str().unwrap();
    assert!(
        run(
            &["game", "edit", "boat-race", "--place", "777", "--world", w],
            None
        )
        .0
    );

    // No key: a clear message, nothing sent.
    let (ok, _, err) = run(&["publish-saved", "--game", "boat-race"], None);
    assert!(!ok && err.contains("agent-save"), "{err}");
    assert!(seen.lock().unwrap().is_empty());

    let (ok, out, err) = run(
        &["publish-saved", "--game", "boat-race", "--json"],
        Some(KEY),
    );
    assert!(ok, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["version"], "12");
    assert_eq!(v["published"], false);
    // The check for work only in the cloud asks for the versions first (here: not answered).
    let reqs: Vec<_> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|r| !r.1.contains("/versions"))
        .cloned()
        .collect();
    assert_eq!(reqs[0].0, "PATCH");
    assert_eq!(reqs[0].1, "/assets/v1/assets/777");
    let body = String::from_utf8_lossy(&reqs[0].3);
    assert!(body.contains(r#""published":false"#), "{body}");
    assert!(!body.contains(r#""published":true"#));
    assert!(body.contains(r#""assetType":"Place""#) && body.contains("print('boat')"));
    assert!(body.contains("application/xml"));
    assert_eq!(v["scripts"], 1);
    assert_eq!(reqs[1].1, "/assets/v1/operations/op-1");

    // Recorded in the journal, never as a publish.
    let (_, j, _) = run(&["journal", "--game", "boat-race", "--json"], None);
    assert!(j.contains("place.saved"), "{j}");

    // Not a place file: refused before anything is sent.
    let txt = root_dir.path().join("notes.txt");
    std::fs::write(&txt, "x").unwrap();
    let n = seen.lock().unwrap().len();
    let (ok, _, err) = run(
        &[
            "publish-saved",
            "--game",
            "boat-race",
            "--file",
            txt.to_str().unwrap(),
        ],
        Some(KEY),
    );
    assert!(!ok && err.contains("not a place file"), "{err}");
    assert_eq!(seen.lock().unwrap().len(), n);

    // A place without any script: refused before anything is sent.
    let empty = root_dir.path().join("empty.rbxlx");
    std::fs::write(
        &empty,
        r#"<roblox version="4"><Item class="Workspace" referent="A"><Properties><string name="Name">Workspace</string></Properties></Item></roblox>"#,
    )
    .unwrap();
    let (ok, _, err) = run(
        &[
            "publish-saved",
            "--game",
            "boat-race",
            "--file",
            empty.to_str().unwrap(),
        ],
        Some(KEY),
    );
    assert!(!ok && err.contains("has no scripts"), "{err}");
    assert_eq!(seen.lock().unwrap().len(), n);
}

/// A place with one script in ServerScriptService and a part in Workspace.
/// A stand-in for `rojo build`: writes Main from code/src.
const ROJO: &str = r#"#!/bin/sh
# rojo build <project> --output <out>
[ "$1" = build ] && [ "$3" = --output ] || exit 2
src=$(cat "$(dirname "$2")/src/ServerScriptService/Main.server.luau") || exit 1
cat > "$4" <<END
<roblox version="4"><Item class="ServerScriptService" referent="A"><Properties><string name="Name">ServerScriptService</string></Properties><Item class="Script" referent="B"><Properties><string name="Name">Main</string><ProtectedString name="Source"><![CDATA[$src]]></ProtectedString></Properties></Item></Item></roblox>
END
"#;

fn place_xml(name: &str, source: &str) -> String {
    format!(
        r#"<roblox version="4">
  <Item class="ServerScriptService" referent="RBX1">
    <Properties><string name="Name">ServerScriptService</string></Properties>
    <Item class="Script" referent="RBX2">
      <Properties>
        <string name="Name">{name}</string>
        <ProtectedString name="Source"><![CDATA[{source}]]></ProtectedString>
      </Properties>
    </Item>
  </Item>
  <Item class="Workspace" referent="RBX3">
    <Properties><string name="Name">Workspace</string></Properties>
    <Item class="Part" referent="RBX4">
      <Properties><string name="Name">Lava</string></Properties>
    </Item>
  </Item>
</roblox>"#
    )
}

/// An imported place keeps its code in code/src and a world without it: every upload puts the code back
/// (rojo build, here a stand-in that writes Main from code/src), and reuses the result while nothing changed.
#[cfg(unix)]
#[test]
fn imported_place_uploads_with_its_code() {
    use std::os::unix::fs::PermissionsExt;
    let (base, seen) = fake_assets();
    let home = tempfile::tempdir().unwrap();
    let root_dir = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let rojo = bin.path().join("rojo");
    std::fs::write(&rojo, ROJO).unwrap();
    std::fs::set_permissions(&rojo, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        bin.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let run = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_ROBLOX_API", &base)
            .env("ROVIBE_KEY_AGENT_SAVE", KEY)
            .env("PATH", &path)
            .env_remove("ROVIBE_AGENT_LABEL");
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
        let out = c.args(args).stdin(Stdio::null()).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    let r = root_dir.path().to_str().unwrap();
    assert!(run(&["env", "add", "main", r]).0);
    let place = root_dir.path().join("legacy.rbxlx");
    std::fs::write(&place, place_xml("Main", "print('hello')")).unwrap();
    let (ok, _, err) = run(&[
        "game",
        "import-place",
        place.to_str().unwrap(),
        "--name",
        "Old Obby",
    ]);
    assert!(ok, "{err}");
    let (ok, _, err) = run(&["game", "edit", "old-obby", "--place", "777"]);
    assert!(ok, "{err}");
    let code = root_dir.path().join("Old Obby/code");
    assert!(code.join("default.project.json").exists());

    let send = || {
        let (ok, out, err) = run(&["publish-saved", "--game", "old-obby", "--json"]);
        assert!(ok, "{err}");
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let reqs = seen.lock().unwrap();
        let patch = reqs.iter().rev().find(|r| r.0 == "PATCH").unwrap();
        (v, String::from_utf8_lossy(&patch.3).to_string())
    };
    let (v, body) = send();
    assert_eq!(v["scripts"], 1, "{v}");
    assert_eq!(v["reused"], false);
    assert!(
        v["code"]
            .as_str()
            .unwrap()
            .ends_with("default.project.json")
    );
    assert!(body.contains("print('hello')"), "the code is in the upload");
    assert!(body.contains("Lava"), "and so is the world");
    let worlds = root_dir.path().join("Old Obby/worlds");
    for e in std::fs::read_dir(&worlds).unwrap().flatten() {
        if e.path().is_file() {
            let w = std::fs::read(e.path()).unwrap();
            assert!(
                !String::from_utf8_lossy(&w).contains("print('hello')"),
                "the world file itself is left as it is"
            );
        }
    }

    // Same game, nothing changed: the assembled place is reused, not rebuilt (no Rojo needed).
    std::fs::remove_file(&rojo).unwrap();
    let (v, body) = send();
    assert_eq!(v["reused"], true, "{v}");
    assert!(body.contains("print('hello')"));

    // The code changed: rebuilt, which needs Rojo; without it nothing is sent.
    std::fs::write(
        code.join("src/ServerScriptService/Main.server.luau"),
        "print('changed!')",
    )
    .unwrap();
    let n = seen.lock().unwrap().len();
    let (ok, _, err) = run(&["publish-saved", "--game", "old-obby"]);
    assert!(!ok && err.contains("Rojo"), "{err}");
    assert_eq!(seen.lock().unwrap().len(), n, "nothing sent");

    std::fs::write(&rojo, ROJO).unwrap();
    std::fs::set_permissions(&rojo, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The code can be put into the world itself (as RoVibe does when it opens it), backed up first;
    // done once, then nothing to do.
    let (ok, out, err) = run(&["game", "inject-code", "old-obby", "--json"]);
    assert!(ok, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["injected"]["scripts_changed"], 1, "{v}");
    let world = std::path::PathBuf::from(v["injected"]["world"].as_str().unwrap());
    let dom = rovibe_core::place_import::read_place(&world).unwrap();
    assert!(dom.descendants().any(|i| i.name == "Lava"));
    assert_eq!(rovibe_core::place_build::count_scripts(&dom), 1);
    assert!(
        dom.descendants().any(
            |i| i.name == "Main" && format!("{:?}", i.properties).contains("print('changed!')")
        )
    );
    assert!(std::path::Path::new(v["injected"]["backup"].as_str().unwrap()).is_file());
    let (ok, out, _) = run(&["game", "inject-code", "old-obby", "--json"]);
    assert!(ok);
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(v["injected"].is_null(), "{out}");
}

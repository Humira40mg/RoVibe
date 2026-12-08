//! Work saved only in the place on Roblox is never erased by an upload without the user's say-so
//! (`rovibe_core::drift`): versions RoVibe did not make are found, downloaded and compared with what
//! the upload would send.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

const KEY: &str = "save-key-0123456789abcdef";

fn place_xml(extra: &str) -> String {
    format!(
        r#"<roblox version="4">
  <Item class="ServerScriptService" referent="RBX1">
    <Properties><string name="Name">ServerScriptService</string></Properties>
    <Item class="Script" referent="RBX2">
      <Properties>
        <string name="Name">Main</string>
        <ProtectedString name="Source"><![CDATA[print('boat')]]></ProtectedString>
      </Properties>
    </Item>
  </Item>
  <Item class="Workspace" referent="RBX3">
    <Properties><string name="Name">Workspace</string></Properties>
    <Item class="Part" referent="RBX4">
      <Properties><string name="Name">Dock</string></Properties>
    </Item>
    {extra}
  </Item>
</roblox>"#
    )
}

const SKINS: &str = r#"<Item class="Folder" referent="RBX5">
      <Properties><string name="Name">BoatSkins</string></Properties>
      <Item class="Part" referent="RBX6"><Properties><string name="Name">Hull</string></Properties></Item>
    </Item>"#;

/// A fake Roblox: uploads (version = latest + 1), the version list, and downloads of versions 1–19
/// (v14 holds work done in the cloud: BoatSkins).
fn fake(latest: Arc<AtomicI64>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let me = base.clone();
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            if r.read_line(&mut first).is_err() {
                continue;
            }
            let mut len = 0;
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                let (k, v) = h.split_once(':').unwrap_or((h, ""));
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let mut parts = first.split_whitespace();
            let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
            let n = latest.load(Ordering::SeqCst);
            let (code, answer) = if method == "PATCH" && path == "/assets/v1/assets/777" {
                latest.store(n + 1, Ordering::SeqCst);
                (
                    200,
                    format!(
                        r#"{{"path":"operations/x","done":true,"response":{{"path":"assets/777","revisionId":"{}","isPublished":false}}}}"#,
                        n + 1
                    ),
                )
            } else if path.starts_with("/assets/v1/assets/777/versions") {
                let list: Vec<String> = (1..=n)
                    .rev()
                    .map(|v| {
                        format!(
                            r#"{{"path":"assets/777/versions/{v}","createTime":"2026-12-08T13:0{}:00Z","creationContext":{{"creator":{{"userId":"42"}}}}}}"#,
                            v % 10
                        )
                    })
                    .collect();
                (200, format!(r#"{{"assetVersions":[{}]}}"#, list.join(",")))
            } else if let Some(v) = path.strip_prefix("/asset-delivery-api/v1/assetId/777/version/")
            {
                (200, format!(r#"{{"location":"{me}/cdn/{v}"}}"#))
            } else if let Some(v) = path.strip_prefix("/cdn/") {
                let v: i64 = v.parse().unwrap_or(0);
                (200, place_xml(if v >= 14 { SKINS } else { "" }))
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
    base
}

#[test]
fn uploads_never_erase_cloud_work_silently() {
    let latest = Arc::new(AtomicI64::new(11));
    let base = fake(latest.clone());
    let home = tempfile::tempdir().unwrap();
    let root_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root_dir.path().join("Boat Race")).unwrap();
    let world = root_dir.path().join("world.rbxlx");
    std::fs::write(&world, place_xml("")).unwrap();
    let run = |args: &[&str], agent: Option<&str>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_ROBLOX_API", &base)
            .env("ROVIBE_KEY_AGENT_SAVE", KEY)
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
        if let Some(a) = agent {
            c.env("ROVIBE_AGENT_LABEL", a);
        }
        let out = c.args(args).stdin(Stdio::null()).output().unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        // With --json, errors come as {"error": …} on stdout.
        let err = serde_json::from_str::<serde_json::Value>(&stdout)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_string))
            .unwrap_or_else(|| String::from_utf8_lossy(&out.stderr).to_string());
        (out.status.success(), stdout, err)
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
    let save = |extra: &[&str], agent: Option<&str>| {
        let mut a = vec!["publish-saved", "--game", "boat-race", "--json"];
        a.extend_from_slice(extra);
        run(&a, agent)
    };

    // First upload: RoVibe has no version of its own yet, nothing was done in the cloud.
    let (ok, out, err) = save(&[], None);
    assert!(ok, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["version"], "12");
    assert_eq!(v["cloud"]["blocked"], false, "{v}");

    // Nothing saved since: in step.
    let (ok, out, err) = save(&[], None);
    assert!(ok, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["version"], "13");
    assert!(
        v["cloud"]["summary"].as_str().unwrap().contains("in step"),
        "{v}"
    );

    // Someone saves twice in Studio on the cloud place (v14, v15), adding BoatSkins.
    latest.store(15, Ordering::SeqCst);
    let (ok, out, err) = run(&["cloud", "check", "--game", "boat-race", "--json"], None);
    assert!(ok, "{err}");
    let c: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(c["blocked"], true, "{c}");
    assert_eq!(c["foreign"].as_array().unwrap().len(), 2);
    assert_eq!(c["lost"][0]["path"], "Workspace/BoatSkins", "{c}");
    assert_eq!(c["lost"][0]["instances"], 2);

    // The upload is refused, saying what would be lost; nothing is sent.
    let (ok, out, err) = save(&[], None);
    assert!(!ok, "ok={ok} out={out} err={err}");
    assert!(
        err.contains("Workspace/BoatSkins") && err.contains("world file"),
        "{err}"
    );
    assert_eq!(latest.load(Ordering::SeqCst), 15);

    // Agents can neither overwrite nor accept.
    let (ok, _, err) = save(&["--overwrite-cloud"], Some("boat-race-1"));
    assert!(!ok && err.contains("only the user"), "{err}");
    let (ok, _, err) = run(
        &["cloud", "accept", "--game", "boat-race"],
        Some("boat-race-1"),
    );
    assert!(!ok && err.contains("only the user"), "{err}");

    // Once the world has the work too, nothing would be lost.
    std::fs::write(&world, place_xml(SKINS)).unwrap();
    let (ok, out, _) = run(&["cloud", "check", "--game", "boat-race", "--json"], None);
    assert!(ok);
    let c: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(c["blocked"], false, "{c}");
    std::fs::write(&world, place_xml("")).unwrap();

    // The user can erase it on purpose; the journal says so.
    let (ok, out, err) = save(&["--overwrite-cloud"], None);
    assert!(ok, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["version"], "16");
    assert_eq!(v["overwrote_cloud"], true, "{v}");
    let (_, j, _) = run(&["journal", "--game", "boat-race", "--json"], None);
    assert!(j.contains("overwrote_cloud"), "{j}");

    // A version made elsewhere that adds nothing (here v17 is like v16) does not block.
    latest.store(17, Ordering::SeqCst);
    let (ok, out, err) = save(&[], None);
    assert!(ok, "{err}");
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["version"], "18");
    assert_eq!(v["cloud"]["foreign"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(v["cloud"]["blocked"], false, "{v}");

    // `cloud accept` records the newest version: the next check is in step.
    latest.store(30, Ordering::SeqCst);
    let (ok, _, err) = run(&["cloud", "accept", "--game", "boat-race"], None);
    assert!(ok, "{err}");
    let (ok, out, _) = run(&["cloud", "check", "--game", "boat-race", "--json"], None);
    assert!(ok);
    let c: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(c["accepted_version"], 30, "{c}");
    assert_eq!(c["blocked"], false, "{c}");
}

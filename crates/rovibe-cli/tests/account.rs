//! `rovibe account …` against fake users / thumbnails / api-keys servers, in a throw-away ROVIBE_HOME.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nfake";

/// One server for every host (`/users/…`, `/thumbnails/…`, `/api-keys/…`, `/cdn/…`); records paths.
fn fake_roblox() -> (String, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(vec![]));
    let (s, b) = (seen.clone(), base.clone());
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            let mut len = 0usize;
            loop {
                let mut h = String::new();
                r.read_line(&mut h).unwrap();
                let h = h.trim_end();
                if h.is_empty() {
                    break;
                }
                match h.split_once(':') {
                    Some((k, v)) if k.eq_ignore_ascii_case("content-length") => {
                        len = v.trim().parse().unwrap()
                    }
                    _ => {}
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).unwrap();
            let req: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
            let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
            s.lock().unwrap().push(path.clone());
            let user = |id: i64, name: &str| serde_json::json!({"id": id, "name": name, "displayName": format!("{name} Display")});
            let (code, ctype, out): (u16, &str, Vec<u8>) = if path == "/users/v1/usernames/users" {
                let asked = req["usernames"][0].as_str().unwrap_or("");
                let data = if asked.eq_ignore_ascii_case("builderman") {
                    vec![user(156, "builderman")]
                } else {
                    vec![]
                };
                (
                    200,
                    "application/json",
                    serde_json::json!({"data": data}).to_string().into(),
                )
            } else if let Some(id) = path.strip_prefix("/users/v1/users/") {
                let id: i64 = id.parse().unwrap();
                let name = if id == 156 { "builderman" } else { "KeyOwner" };
                (200, "application/json", user(id, name).to_string().into())
            } else if path.starts_with("/thumbnails/v1/users/avatar-headshot") {
                assert!(path.contains("size=150x150"), "{path}");
                let id = path
                    .split("userIds=")
                    .nth(1)
                    .unwrap()
                    .split('&')
                    .next()
                    .unwrap();
                let v = serde_json::json!({"data": [{"targetId": id.parse::<i64>().unwrap(),
                    "state": "Completed", "imageUrl": format!("{b}/cdn/{id}.png")}]});
                (200, "application/json", v.to_string().into())
            } else if path.starts_with("/cdn/") {
                (200, "image/png", PNG.to_vec())
            } else if path.ends_with("/api-keys/v1/introspect") {
                let v = serde_json::json!({"name": "RoVibe", "authorizedUserId": 4242, "scopes": [],
                    "enabled": true, "expired": false});
                (200, "application/json", v.to_string().into())
            } else {
                (404, "application/json", b"{}".to_vec())
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {code} X\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                out.len()
            );
            let _ = stream.write_all(&out);
        }
    });
    (base, seen)
}

fn rovibe(
    home: &std::path::Path,
    base: &str,
    key: Option<&str>,
    args: &[&str],
) -> (bool, String, String) {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
    c.env("ROVIBE_HOME", home)
        .env("ROVIBE_NO_TIMERS", "1")
        .env("ROVIBE_ROBLOX_API", base)
        .env("ROVIBE_ROBLOX_WEB", base)
        .env_remove("ROVIBE_AGENT_LABEL")
        .env_remove("ROVIBE_AGENT_ID");
    for n in [
        "ANALYTICS",
        "LIVE",
        "DATASTORE",
        "AGENT_SAVE",
        "AGENT_CLOUD",
    ] {
        c.env_remove(format!("ROVIBE_KEY_{n}"));
    }
    if let Some(k) = key {
        c.env("ROVIBE_KEY_ANALYTICS", k);
    }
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
    let out = c.args(args).output().unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into(),
        String::from_utf8_lossy(&out.stderr).into(),
    )
}

#[test]
fn account_from_key_then_setting() {
    let (base, seen) = fake_roblox();
    let home = tempfile::tempdir().unwrap();
    let h = home.path();

    // Nothing configured: no account, no network call.
    let (ok, out, err) = rovibe(h, &base, None, &["--json", "account", "show"]);
    assert!(ok, "{err}");
    assert_eq!(out.trim(), "null");
    assert!(seen.lock().unwrap().is_empty());

    // An API key: its owner, with the headshot downloaded.
    let (ok, out, err) = rovibe(h, &base, Some("k"), &["--json", "account", "show"]);
    assert!(ok, "{err}");
    let a: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(a["id"], 4242);
    assert_eq!(a["display_name"], "KeyOwner Display");
    assert_eq!(a["source"], "key:analytics");
    let shot = a["headshot"].as_str().unwrap().to_string();
    assert_eq!(std::fs::read(&shot).unwrap(), PNG);

    // Cached: no new request.
    let before = seen.lock().unwrap().len();
    let (ok, _, err) = rovibe(h, &base, Some("k"), &["--json", "account", "show"]);
    assert!(ok, "{err}");
    assert_eq!(seen.lock().unwrap().len(), before);

    // An unknown username is refused and the config is left alone.
    let (ok, _, err) = rovibe(h, &base, Some("k"), &["account", "set", "nobody_here"]);
    assert!(!ok);
    assert!(err.contains("nobody_here"), "{err}");
    assert!(
        !std::fs::read_to_string(h.join("config/config.toml"))
            .unwrap_or_default()
            .contains("[roblox]")
    );

    // A username wins over the key.
    let (ok, out, err) = rovibe(
        h,
        &base,
        Some("k"),
        &["--json", "account", "set", "@Builderman"],
    );
    assert!(ok, "{err}");
    let a: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(a["id"], 156);
    assert_eq!(a["name"], "builderman");
    assert_eq!(a["source"], "config");
    let cfg = std::fs::read_to_string(h.join("config/config.toml")).unwrap();
    assert!(
        cfg.contains("[roblox]") && cfg.contains("account = \"Builderman\""),
        "{cfg}"
    );

    // Cleared: back to the key's owner.
    let (ok, out, err) = rovibe(h, &base, Some("k"), &["--json", "account", "clear"]);
    assert!(ok, "{err}");
    let a: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(a["id"], 4242);
    let (ok, out, _) = rovibe(h, &base, Some("k"), &["account", "show"]);
    assert!(ok);
    assert!(
        out.contains("KeyOwner Display (@KeyOwner) id 4242"),
        "{out}"
    );
    assert!(
        out.contains("https://www.roblox.com/users/4242/profile"),
        "{out}"
    );
}

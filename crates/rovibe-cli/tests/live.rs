//! `rovibe live …` against a fake Open Cloud memory store / data store, in a throw-away ROVIBE_HOME.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

const KEY: &str = "test-live-key-0123456789";

#[derive(Default)]
struct Fake {
    /// Queue items not yet read (JSON text, as the game encodes them).
    queue: Vec<String>,
    /// Items read and waiting for their discard, by read id.
    reads: Vec<(String, Vec<String>)>,
    /// Data store entries (id → JSON text).
    store: Vec<(String, String)>,
    consumer: Option<Value>,
    log: Vec<String>,
}

fn fake_roblox(state: Arc<Mutex<Fake>>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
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
            let req: Value = serde_json::from_slice(&body).unwrap_or_default();
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("").to_string();
            let url = parts.next().unwrap_or("").to_string();
            let path = url.split('?').next().unwrap_or("").to_string();
            let mut st = state.lock().unwrap();
            st.log.push(format!("{method} {path}"));
            let base = "/cloud/v2/universes/42/";
            let (code, answer) = if key != KEY {
                (
                    401,
                    json!({"code": "UNAUTHENTICATED", "message": "Invalid API Key"}),
                )
            } else if !path.starts_with(base) {
                (
                    404,
                    json!({"code": "NOT_FOUND", "message": "no such universe"}),
                )
            } else {
                let rest = &path[base.len()..];
                match (method.as_str(), rest) {
                    ("PATCH", "memory-store/sorted-maps/RoVibeLive/items/consumer") => {
                        st.consumer = Some(req.clone());
                        (200, json!({"id": "consumer", "value": req["value"]}))
                    }
                    ("GET", "memory-store/queues/RoVibeLive/items:read") => {
                        let items: Vec<String> = std::mem::take(&mut st.queue);
                        let id = format!("read-{}", st.reads.len() + 1);
                        st.reads.push((id.clone(), items.clone()));
                        // The live API's shape (not its schema's): queueItems + id.
                        let q: Vec<Value> = items.iter().map(|d| json!({"data": d})).collect();
                        (200, json!({"queueItems": q, "id": id}))
                    }
                    ("POST", "memory-store/queues/RoVibeLive/items:discard") => {
                        let id = req["readId"].as_str().unwrap_or("").to_string();
                        st.reads.retain(|r| r.0 != id);
                        (200, json!({}))
                    }
                    ("GET", "data-stores/RoVibeLive/entries") => {
                        let e: Vec<Value> =
                            st.store.iter().map(|(id, _)| json!({"id": id})).collect();
                        (200, json!({"dataStoreEntries": e}))
                    }
                    ("GET", r) if r.starts_with("data-stores/RoVibeLive/entries/") => {
                        let id = r.rsplit('/').next().unwrap();
                        match st.store.iter().find(|e| e.0 == id) {
                            Some((_, v)) => (200, json!({"id": id, "value": v})),
                            None => (404, json!({"code": "NOT_FOUND", "message": "no entry"})),
                        }
                    }
                    ("DELETE", r) if r.starts_with("data-stores/RoVibeLive/entries/") => {
                        let id = r.rsplit('/').next().unwrap().to_string();
                        st.store.retain(|e| e.0 != id);
                        (200, json!({}))
                    }
                    _ => (404, json!({"code": "NOT_FOUND", "message": rest})),
                }
            };
            drop(st);
            let text = answer.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    base
}

struct Env {
    home: tempfile::TempDir,
    root: tempfile::TempDir,
    base: String,
}

impl Env {
    fn cmd(&self, args: &[&str], key: Option<&str>) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", self.home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_ROBLOX_API", &self.base)
            // Local time is always around noon: the test's minutes never cross midnight.
            .env(
                "ROVIBE_TZ_OFFSET",
                (43200 - now() as i64 % 86400).to_string(),
            )
            .env_remove("ROVIBE_KEY_ANALYTICS")
            .env_remove("ROVIBE_KEY_LIVE")
            .env_remove("ROVIBE_AGENT_LABEL")
            .env_remove("ROVIBE_AGENT_ID");
        if let Some(k) = key {
            c.env("ROVIBE_KEY_LIVE", k);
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
        c.args(args);
        c
    }

    fn run(&self, args: &[&str], key: Option<&str>) -> (bool, String, String) {
        let out = self.cmd(args, key).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into(),
            String::from_utf8_lossy(&out.stderr).into(),
        )
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut a = args.to_vec();
        a.push("--json");
        let (ok, out, err) = self.run(&a, Some(KEY));
        assert!(ok, "rovibe {args:?} failed: {err}{out}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad json from {args:?}: {e}\n{out}"))
    }
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

#[test]
fn poll_queue_and_backlog() {
    let state = Arc::new(Mutex::new(Fake::default()));
    let e = Env {
        home: tempfile::tempdir().unwrap(),
        root: tempfile::tempdir().unwrap(),
        base: fake_roblox(state.clone()),
    };
    std::fs::create_dir_all(e.root.path().join("Boat Race")).unwrap();
    e.json(&["env", "add", "main", e.root.path().to_str().unwrap()]);
    e.json(&["game", "import", e.root.path().to_str().unwrap()]);

    // No key: says which permissions it needs.
    let (ok, _, err) = e.run(&["live", "poll"], None);
    assert!(!ok && err.contains("memory-store.queue:dequeue"), "{err}");
    // No universe id: said so.
    let (ok, _, err) = e.run(&["live", "poll", "--game", "boat-race"], Some(KEY));
    assert!(!ok && err.contains("universe"), "{err}");
    e.json(&["game", "edit", "boat-race", "--universe", "42"]);

    // A server sent two batches to the queue; while RoVibe was away, another saved its batches in
    // the data store. The first queue batch was also saved in the backlog (a retry): stored once.
    let t = (now() / 10.0).floor() * 10.0 - 120.0;
    let b1 = json!({"v": 1, "s": "job-a", "n": 1, "t": t, "p": 2, "e": [
        ["s", t - 50.0, 101], ["s", t - 40.0, 102], ["o", t - 39.0, 102, 1, "Joined"]]});
    let b2 = json!({"v": 1, "s": "job-a", "n": 2, "t": t + 100.0, "p": 1, "e": [
        ["e", t + 95.0, 102, t - 40.0], ["c", t + 96.0, 101, "RoundWon", 1]]});
    let b3 = json!({"v": 1, "s": "job-b", "n": 7, "t": t - 30.0, "p": 1, "e": [
        ["s", t - 35.0, 103], ["e", t - 31.0, 103, t - 35.0]]});
    {
        let mut st = state.lock().unwrap();
        st.queue = vec![b1.to_string(), b2.to_string()];
        st.store = vec![(
            format!("b-{}-jobb-7", t as i64),
            serde_json::to_string(&json!([b3, b1])).unwrap(),
        )];
    }
    let r = e.json(&["live", "poll"]);
    assert_eq!(r[0]["game"], "boat-race");
    assert!(r[0]["error"].is_null(), "{r}");
    assert_eq!(r[0]["batches"], 3, "{r}");
    assert_eq!(r[0]["backlog"], 1);
    {
        let st = state.lock().unwrap();
        assert!(st.reads.is_empty(), "the read was not discarded");
        assert!(st.store.is_empty(), "the backlog entry was not deleted");
        let c = st.consumer.as_ref().unwrap();
        assert!(c["value"].as_f64().unwrap() > t);
        assert_eq!(c["ttl"], "1209600s");
    }
    let s = e.json(&["live", "show", "--game", "boat-race"]);
    let s = &s["snapshot"];
    assert_eq!(s["online"], 1, "{s}");
    assert_eq!(s["new_today"], 3, "{s}");
    assert_eq!(s["sessions_today"], 3, "{s}");
    assert_eq!(s["events"][0]["name"], "RoundWon");
    let (ok, out, _) = e.run(&["live", "show", "--game", "boat-race"], Some(KEY));
    assert!(ok && out.contains("Online now: 1 on 1 server"), "{out}");

    // A key without the permissions: the reason, in words.
    let (ok, _, err) = e.run(&["live", "poll", "--game", "boat-race"], Some("other-key"));
    assert!(!ok && err.contains("refused the key"), "{err}");
}

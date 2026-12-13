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
    /// Requests still to refuse with a 429 (Roblox's rate limit), before answering.
    throttle: u32,
    /// Data store writes refused (a key without the update permission).
    refuse_writes: bool,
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
            let query = url.split_once('?').map(|q| q.1).unwrap_or("").to_string();
            let param = |name: &str| {
                query
                    .split('&')
                    .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
                    .map(str::to_string)
            };
            let mut st = state.lock().unwrap();
            st.log.push(format!("{method} {path}"));
            let base = "/cloud/v2/universes/42/";
            let mut extra = String::new();
            let (code, answer) = if st.throttle > 0 {
                st.throttle -= 1;
                extra = "retry-after: 0\r\n".into();
                (
                    429,
                    json!({"code": "RESOURCE_EXHAUSTED", "message": "Too many requests"}),
                )
            } else if key != KEY {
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
                        // Like Roblox: 1 item by default, and a count over 100 is refused.
                        let count: usize = param("count").and_then(|c| c.parse().ok()).unwrap_or(1);
                        if !(1..=100).contains(&count) {
                            drop(st);
                            let text = json!({"code": "INVALID_ARGUMENT",
                                "message": "The field count must be between 1 and 100."})
                            .to_string();
                            let _ = write!(
                                stream,
                                "HTTP/1.1 400 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                                text.len()
                            );
                            continue;
                        }
                        if st.queue.is_empty() {
                            // Like Roblox: an empty queue is a 404, not an empty list.
                            drop(st);
                            let text =
                                json!({"code": "NOT_FOUND", "message": "Queue items not found."})
                                    .to_string();
                            let _ = write!(
                                stream,
                                "HTTP/1.1 404 X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                                text.len()
                            );
                            continue;
                        }
                        let n = count.min(st.queue.len());
                        let items: Vec<String> = st.queue.drain(..n).collect();
                        let id = format!("read-{}", st.log.len());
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
                        // Like Roblox: without a scope, ids come as `global/<key>` (no URL takes them).
                        let e: Vec<Value> = st
                            .store
                            .iter()
                            .map(|(id, _)| json!({"id": format!("global/{id}")}))
                            .collect();
                        (200, json!({"dataStoreEntries": e}))
                    }
                    ("GET", "data-stores/RoVibeLive/scopes/global/entries") => {
                        // One entry a page (Roblox may send fewer than asked), with base64-like tokens
                        // that only read right when percent-encoded.
                        let from = match param("pageToken") {
                            None => Some(0),
                            Some(t) => percent_decode(&t)
                                .split_once("#global/pg+/")
                                .map(|x| x.1)
                                .and_then(|x| x.strip_suffix("=="))
                                .and_then(|n| n.parse::<usize>().ok()),
                        };
                        match from {
                            Some(i) => {
                                let e: Vec<Value> = st
                                    .store
                                    .iter()
                                    .skip(i)
                                    .take(1)
                                    .map(|(id, _)| json!({"id": id}))
                                    .collect();
                                let next = if i + 1 < st.store.len() {
                                    format!("{}#global/pg+/{}==", i + 1, i + 1)
                                } else {
                                    String::new()
                                };
                                (200, json!({"dataStoreEntries": e, "nextPageToken": next}))
                            }
                            None => (
                                400,
                                json!({"code": "INVALID_ARGUMENT", "message": "Invalid page token."}),
                            ),
                        }
                    }
                    ("GET", r) if r.starts_with("data-stores/RoVibeLive/entries/") => {
                        let id = r.rsplit('/').next().unwrap();
                        match st.store.iter().find(|e| e.0 == id) {
                            Some((_, v)) => (200, json!({"id": id, "value": v})),
                            None => (404, json!({"code": "NOT_FOUND", "message": "no entry"})),
                        }
                    }
                    ("PATCH", r) if r.starts_with("data-stores/RoVibeLive/entries/") => {
                        // A reply to a player: the whole list written back (allowMissing creates it).
                        let id = r.rsplit('/').next().unwrap().to_string();
                        if st.refuse_writes {
                            (
                                403,
                                json!({"code": "PERMISSION_DENIED", "message": "Insufficient scope."}),
                            )
                        } else if param("allowMissing").as_deref() != Some("true")
                            && !st.store.iter().any(|e| e.0 == id)
                        {
                            (404, json!({"code": "NOT_FOUND", "message": "no entry"}))
                        } else {
                            let v = req["value"].to_string();
                            st.store.retain(|e| e.0 != id);
                            st.store.push((id.clone(), v));
                            (200, json!({"id": id, "value": req["value"]}))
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
                "HTTP/1.1 {code} X\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            );
        }
    });
    base
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(if b[i] == b'+' { b' ' } else { b[i] });
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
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

/// `h-<UTC hour>-s<shard>-p0`, as the Live module names its entries.
fn hour_key(t: f64, shard: u32) -> String {
    let secs = t as i64;
    let days = secs.div_euclid(86400);
    let hour = secs.rem_euclid(86400) / 3600;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("h-{y:04}{m:02}{d:02}{hour:02}-s{shard}-p0")
}

fn now() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64()
}

#[test]
fn poll_queue_and_record() {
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

    // RoVibe was closed: the servers kept their record in the data store, one entry per hour and shard
    // (one batch per line). An hour three hours ago is finished; the current hour is still written to.
    // RoVibe just opened, so a server also sent its last two batches to the queue: the first is in the
    // current hour's entry too, and is stored once.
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
        st.store = vec![
            (hour_key(t - 3.0 * 3600.0, 2), b3.to_string()),
            (
                hour_key(t, 5),
                format!(
                    "{b1}\n{}",
                    json!({"v": 1, "s": "job-a", "n": 0, "t": t - 60.0, "p": 2, "e": []})
                ),
            ),
        ];
    }
    let r = e.json(&["live", "poll"]);
    assert_eq!(r[0]["game"], "boat-race");
    assert!(r[0]["error"].is_null(), "{r}");
    assert_eq!(r[0]["batches"], 4, "{r}");
    assert_eq!(r[0]["record"], 2);
    {
        let st = state.lock().unwrap();
        assert!(st.reads.is_empty(), "the read was not discarded");
        // The finished hour is deleted once read; the current one stays (servers still append to it).
        assert_eq!(st.store.len(), 1);
        assert_eq!(st.store[0].0, hour_key(t, 5));
        let c = st.consumer.as_ref().unwrap();
        assert!(c["value"].as_f64().unwrap() > t);
        assert_eq!(c["ttl"], "1209600s");
    }
    // The next round reads the current hour again: nothing is stored twice.
    let r = e.json(&["live", "poll"]);
    assert_eq!(
        (r[0]["batches"].as_u64(), r[0]["record"].as_u64()),
        (Some(0), Some(1)),
        "{r}"
    );
    let s = e.json(&["live", "show", "--game", "boat-race"]);
    let s = &s["snapshot"];
    assert_eq!(s["online"], 1, "{s}");
    assert_eq!(s["new_today"], 3, "{s}");
    assert_eq!(s["sessions_today"], 3, "{s}");
    assert_eq!(s["events"][0]["name"], "RoundWon");
    let (ok, out, _) = e.run(&["live", "show", "--game", "boat-race"], Some(KEY));
    assert!(ok && out.contains("Online now: 1 on 1 server"), "{out}");

    // A busy game: 150 batches wait in the queue, read 100 at a time (Roblox refuses more), and the
    // first request is rate-limited (429): it is sent again after the wait Roblox asks.
    {
        let mut st = state.lock().unwrap();
        st.queue = (0..150)
            .map(|n| json!({"v": 1, "s": "job-c", "n": n, "t": t, "p": 0, "e": []}).to_string())
            .collect();
        st.throttle = 1;
        st.log.clear();
        st.reads.clear(); // the empty reads of the rounds above (nothing to discard)
    }
    let r = e.json(&["live", "poll", "--queue-only"]);
    assert!(r[0]["error"].is_null(), "{r}");
    assert_eq!(r[0]["batches"], 150, "{r}");
    {
        let st = state.lock().unwrap();
        assert!(st.queue.is_empty() && st.reads.is_empty(), "{:?}", st.log);
        let reads = st.log.iter().filter(|l| l.ends_with("items:read")).count();
        assert_eq!(reads, 2, "{:?}", st.log);
    }

    // A key without the permissions: the reason, in words.
    let (ok, _, err) = e.run(&["live", "poll", "--game", "boat-race"], Some("other-key"));
    assert!(!ok && err.contains("refused the key"), "{err}");
}

#[test]
fn feedback_reply_and_reward() {
    let state = Arc::new(Mutex::new(Fake::default()));
    let e = Env {
        home: tempfile::tempdir().unwrap(),
        root: tempfile::tempdir().unwrap(),
        base: fake_roblox(state.clone()),
    };
    std::fs::create_dir_all(e.root.path().join("Boat Race")).unwrap();
    e.json(&["env", "add", "main", e.root.path().to_str().unwrap()]);
    e.json(&["game", "import", e.root.path().to_str().unwrap()]);
    e.json(&["game", "edit", "boat-race", "--universe", "42"]);

    // A player reports a bug; the game says what replies may give.
    let t = (now() / 10.0).floor() * 10.0 - 60.0;
    let b = json!({"v": 2, "s": "job-a", "n": 1, "t": t, "p": 1, "e": [
        ["fr", t - 9.0, 0, r#"[{"name":"Coins","max":100,"description":"soft currency"}]"#],
        ["fb", t - 5.0, 555, "f00d", "bug", "my boat falls through the dock", "Sam"],
        ["fb", t - 4.0, 556, "beef", "praise", "great game", "Ana"]]});
    state.lock().unwrap().queue = vec![b.to_string()];
    let r = e.json(&["live", "poll", "--queue-only"]);
    assert_eq!(r[0]["events"], 3, "{r}");
    let list = e.json(&["feedback", "list", "--game", "boat-race"]);
    assert_eq!(list.as_array().unwrap().len(), 2, "{list}");
    let bug = list
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "bug")
        .unwrap()["id"]
        .as_i64()
        .unwrap()
        .to_string();
    let rewards = e.json(&["feedback", "rewards", "--game", "boat-race"]);
    assert_eq!(rewards[0]["max"], 100.0);

    // An agent sorts it.
    let f = e.json(&[
        "feedback",
        "triage",
        &bug,
        "--summary",
        "Boat falls through the dock",
        "--priority",
        "1",
    ]);
    assert_eq!(f["status"], "read");

    // Over the max: refused before anything is sent.
    let (ok, _, err) = e.run(
        &[
            "feedback", "reply", &bug, "Thanks!", "--reward", "Coins", "--amount", "500",
        ],
        Some(KEY),
    );
    assert!(!ok && err.contains("at most 100"), "{err}");
    // A key without the write permission: said so.
    state.lock().unwrap().refuse_writes = true;
    let (ok, _, err) = e.run(&["feedback", "reply", &bug, "Thanks!"], Some(KEY));
    assert!(!ok && err.contains("Update entry"), "{err}");
    state.lock().unwrap().refuse_writes = false;

    let a = e.json(&[
        "feedback",
        "reply",
        &bug,
        "Thanks Sam, we are fixing it!",
        "--reward",
        "coins",
        "--amount",
        "50",
    ]);
    assert_eq!(a["sent"], true, "{a}");
    let reply_id = a["feedback"]["reply_id"].clone();
    {
        let st = state.lock().unwrap();
        let (_, v) = st
            .store
            .iter()
            .find(|e| e.0 == "fb-555")
            .expect("no reply entry");
        let v: Value = serde_json::from_str(v).unwrap();
        assert_eq!(v[0]["text"], "Thanks Sam, we are fixing it!");
        assert_eq!(v[0]["reward"], json!({"name": "Coins", "amount": 50.0}));
        assert_eq!(v[0]["kind"], "bug");
    }
    // A second reply is appended to what the player has not received yet.
    e.json(&["feedback", "reply", &bug, "Fixed in the next update."]);
    let reply2 = e.json(&["feedback", "show", &bug])["reply_id"].clone();
    {
        let st = state.lock().unwrap();
        let (_, v) = st.store.iter().find(|e| e.0 == "fb-555").unwrap();
        let v: Value = serde_json::from_str(v).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 2, "{v}");
    }
    let _ = reply_id;

    // The player's server hands it over and says so.
    let b = json!({"v": 2, "s": "job-a", "n": 2, "t": t + 10.0, "p": 1, "e": [
        ["fd", t + 9.0, 555, reply2]]});
    state.lock().unwrap().queue = vec![b.to_string()];
    e.json(&["live", "poll", "--queue-only"]);
    let f = e.json(&["feedback", "show", &bug]);
    assert_eq!(f["status"], "replied");
    assert!(f["delivered_at"].as_f64().is_some(), "{f}");
    let c = e.json(&["feedback", "count"]);
    assert_eq!(
        (c["open"].as_i64(), c["total"].as_i64()),
        (Some(1), Some(2)),
        "{c}"
    );
}

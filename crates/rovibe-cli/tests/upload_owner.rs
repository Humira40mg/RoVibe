//! An agent's upload goes in the name of the game's owner: the hook asks Roblox (a fake one) once, refuses
//! another name, and waits when Roblox does not answer.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

/// Roblox, saying that a group owns experience 555 while `up`.
fn fake(up: Arc<Mutex<bool>>) -> (String, Arc<Mutex<usize>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for stream in l.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut r = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            r.read_line(&mut first).unwrap();
            let mut h = String::new();
            while r.read_line(&mut h).unwrap() > 2 {
                h.clear();
            }
            let known = *up.lock().unwrap() && first.starts_with("GET /v1/universes/555 ");
            let (code, answer) = if known {
                *count.lock().unwrap() += 1;
                (
                    200,
                    r#"{"id":555,"creatorType":"Group","creatorTargetId":42}"#,
                )
            } else {
                (503, "{}")
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {code} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
                answer.len()
            );
        }
    });
    (base, asked)
}

#[test]
fn the_hook_refuses_an_upload_in_another_name() {
    let up = Arc::new(Mutex::new(false));
    let (base, asked) = fake(up.clone());
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("Boat Race")).unwrap();
    let cmd = |args: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_ROBLOX_API", &base)
            .env_remove("ROVIBE_AGENT_LABEL")
            .env_remove("ROVIBE_AGENT_ID")
            .args(args);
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
        c
    };
    let r = root.path().to_str().unwrap();
    for args in [
        vec!["env", "add", "main", r],
        vec!["game", "import", r],
        vec![
            "game",
            "edit",
            "boat-race",
            "--place",
            "777",
            "--universe",
            "555",
        ],
    ] {
        let o = cmd(&args).output().unwrap();
        assert!(o.status.success(), "{args:?}: {o:?}");
    }
    let db = rovibe_core::db::open(&rovibe_core::Paths::under(home.path()).db_file()).unwrap();
    db.execute(
        "INSERT INTO agent (game_id, name, state, claude_session_id) VALUES (1, 'a', 'working', 's-1')",
        [],
    )
    .unwrap();
    // The agent holds the studio lock: only the name on the upload is judged.
    let now = rovibe_core::util::now();
    db.execute(
        "INSERT INTO lock (resource, holder_agent, holder_label, owner_pid, owner_starttime, acquired_at, \
         expires_at, max_until) VALUES ('studio', 1, 'agent:a', 1, 1, ?1, ?1 + 3600, ?1 + 3600)",
        [now],
    )
    .unwrap();
    let hook = |creator: Value| -> String {
        let mut c = cmd(&["agent", "hook", "--agent", "1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let input = json!({ "hook_event_name": "PreToolUse", "session_id": "s-1",
            "tool_name": "mcp__roblox-studio__open_cloud_invoke",
            "tool_input": { "method": "POST", "endpoint": "/assets/v1/assets",
                "body": json!({ "request": { "creationContext": { "creator": creator } } }).to_string() } });
        c.stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        let o = c.wait_with_output().unwrap();
        assert!(o.status.success());
        String::from_utf8_lossy(&o.stdout).into()
    };
    // Roblox does not answer: nothing leaves in a name nobody checked.
    let out = hook(json!({ "groupId": "42" }));
    assert!(
        out.contains("deny") && out.contains("could not ask"),
        "{out}"
    );
    *up.lock().unwrap() = true;
    assert_eq!(hook(json!({ "groupId": "42" })), "");
    let out = hook(json!({ "userId": "7" }));
    assert!(
        out.contains("deny") && out.contains("the group 42"),
        "{out}"
    );
    // Asked once: the owner is kept, also when Roblox is down again.
    *up.lock().unwrap() = false;
    assert_eq!(hook(json!({ "groupId": "42" })), "");
    assert_eq!(*asked.lock().unwrap(), 1);
    let show = |link: bool| -> Value {
        if link {
            let o = cmd(&["game", "edit", "boat-race", "--universe", "556"]);
            assert!({ o }.output().unwrap().status.success());
        }
        let o = cmd(&["game", "show", "boat-race", "--json"])
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&o.stdout).unwrap();
        if v["game"].is_object() {
            v["game"]["owner"].clone()
        } else {
            v["owner"].clone()
        }
    };
    assert_eq!(show(false), json!({ "type": "group", "id": 42 }));
    // Linked to another experience: its owner is asked again.
    assert_eq!(show(true), Value::Null);
    let denied: i64 = db
        .query_row(
            "SELECT count(*) FROM journal WHERE action = 'assets.upload_denied'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(denied, 2);
}

//! Employees writing to each other through the real `rovibe mcp` server, with a fake `claude`: a
//! colleague on a break is woken, their last words come back as the answer.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

const FAKE_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_DIR/calls.log"
env | grep '^CLAUDECODE' >> "$FAKE_DIR/calls.log"
case "$1" in
  --bg)
    [ -f "$FAKE_DIR/broken" ] && { echo "no network" >&2; exit 1; }
    echo "backgrounded · bg-1 · x" ;;
  agents) echo "claude agents is off in this test" >&2; exit 1 ;;
esac
"#;

struct Env {
    dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        let e = Env {
            dir: tempfile::tempdir().unwrap(),
        };
        let root = e.dir.path().join("games");
        std::fs::create_dir_all(root.join("Boat Race/code")).unwrap();
        let bin = e.dir.path().join("claude");
        std::fs::write(&bin, FAKE_CLAUDE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let root = root.to_str().unwrap();
        e.run(&["env", "add", "main", root]);
        e.run(&["env", "set-folder", "main", "code", "{game}/code"]);
        e.run(&["game", "import", root]);
        for n in ["Lea", "Noe"] {
            e.run(&["team", "hire", n, "--expect", "Be neat"]);
        }
        e
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", self.dir.path().join("home"))
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_CLAUDE", self.dir.path().join("claude"))
            .env("FAKE_DIR", self.dir.path())
            .env("CLAUDE_CONFIG_DIR", self.dir.path().join("cfg"))
            .env("CLAUDECODE", "1")
            .env_remove("ROVIBE_AGENT_ID")
            .args(args);
        c
    }

    fn run(&self, args: &[&str]) -> String {
        let out = self.cmd(args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into()
    }

    fn json(&self, args: &[&str]) -> Value {
        let mut a = args.to_vec();
        a.push("--json");
        serde_json::from_str(&self.run(&a)).unwrap()
    }

    fn hook(&self, cmd: &[&str], agent: i64, input: Value) -> String {
        let id = agent.to_string();
        let mut args = cmd.to_vec();
        args.extend(["--agent", &id]);
        let mut c = self
            .cmd(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = c.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success());
        String::from_utf8_lossy(&out.stdout).into()
    }

    fn start(&self, who: &str, task: &str) -> i64 {
        self.json(&[
            "agent",
            "start",
            "--game",
            "boat-race",
            "--employee",
            who,
            "--task",
            task,
        ])["id"]
            .as_i64()
            .unwrap()
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("calls.log")).unwrap_or_default()
    }

    fn messages(&self) -> Vec<Value> {
        self.json(&["team", "messages"]).as_array().unwrap().clone()
    }

    /// Waits until `f` finds something (the other side runs in its own process).
    fn until<T>(&self, what: &str, f: impl Fn() -> Option<T>) -> T {
        for _ in 0..100 {
            if let Some(v) = f() {
                return v;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("never happened: {what}\n{}", self.calls());
    }
}

/// An employee's session as the MCP server sees it.
struct Mcp {
    child: Child,
    stdin: ChildStdin,
    out: Receiver<Value>,
    n: i64,
}

impl Mcp {
    fn new(e: &Env, slug: &str, agent: i64) -> Mcp {
        let mut child = e
            .cmd(&["mcp"])
            .env("ROVIBE_EMPLOYEE", slug)
            .env("ROVIBE_GAME", "boat-race")
            .env("ROVIBE_AGENT_ID", agent.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            for l in out.lines().map_while(Result::ok) {
                if let Ok(v) = serde_json::from_str(&l) {
                    let _ = tx.send(v);
                }
            }
        });
        let mut m = Mcp {
            child,
            stdin,
            out: rx,
            n: 0,
        };
        m.send(json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-06-18",
            "capabilities":{},"clientInfo":{"name":"test","version":"1"}}}));
        m.out.recv_timeout(Duration::from_secs(10)).unwrap();
        m.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        m
    }

    fn send(&mut self, v: Value) {
        writeln!(self.stdin, "{v}").unwrap();
    }

    fn call(&mut self, tool: &str, args: Value) {
        self.n += 1;
        let v = json!({"jsonrpc":"2.0","id":self.n,"method":"tools/call","params":{"name":tool,"arguments":args}});
        self.send(v);
    }

    /// The result of the last call: whether it worked, and its text.
    fn result(&self) -> (bool, String) {
        loop {
            let v = self
                .out
                .recv_timeout(Duration::from_secs(20))
                .expect("no answer from the tool");
            if v["id"] == self.n {
                let r = &v["result"];
                return (
                    r["isError"] != true,
                    r["content"][0]["text"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string(),
                );
            }
        }
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn a_colleague_on_a_break_is_woken_and_answers() {
    let e = Env::new();
    let lea = e.start("lea", "Build the dock");
    // Noé's coffee break runs too: it holds nothing back.
    std::fs::write(
        e.dir
            .path()
            .join("games/_memory/_equipe/noe/.pause-cafe.lock"),
        "1",
    )
    .unwrap();
    let mut mcp = Mcp::new(&e, "lea", lea);
    mcp.call("team_list", json!({}));
    let (ok, t) = mcp.result();
    assert!(ok && t.contains("on a break"), "{t}");

    mcp.call(
        "team_message",
        json!({"to": "Noe", "message": "Where is the shop?"}),
    );
    let noe = e.until("Noé wakes up", || {
        e.messages().first().and_then(|m| m["to_agent"].as_i64())
    });
    let calls = e.calls();
    assert!(calls.contains("Where is the shop?") && calls.contains("fresh conversation"));
    assert!(
        !calls.contains("CLAUDECODE"),
        "a session of its own: {calls}"
    );
    let a = e.json(&["agent", "show", &noe.to_string()]);
    assert_eq!(a["employee"], "noe");
    assert_eq!(a["mission"], Value::Null);
    assert_eq!(a["task"], "Lea: Where is the shop?");

    let prompt = calls
        .split_once("📨 Question")
        .map(|(_, r)| format!("📨 Question{r}"))
        .unwrap();
    let hook = |v| e.hook(&["agent", "hook"], noe, v);
    hook(json!({"hook_event_name":"UserPromptSubmit","session_id":"s-noe","prompt":prompt}));
    hook(
        json!({"hook_event_name":"Stop","session_id":"s-noe","last_assistant_message":"In src/Shop.luau"}),
    );
    let (ok, t) = mcp.result();
    assert!(
        ok && t.contains("noe answered") && t.contains("In src/Shop.luau"),
        "{t}"
    );
    // Between colleagues: no report on the user's pile.
    assert_eq!(e.json(&["team", "show", "noe"])["reports"], json!([]));

    // Noé's turn just ended: a second question goes on in the same conversation.
    e.hook(
        &["agent", "hook"],
        noe,
        json!({"hook_event_name":"SessionStart","session_id":"s-noe","source":"resume"}),
    );
    e.hook(
        &["agent", "hook"],
        noe,
        json!({"hook_event_name":"Stop","session_id":"s-noe"}),
    );
    mcp.call(
        "team_message",
        json!({"to": "noe", "message": "Thanks!", "expect_answer": false}),
    );
    let (ok, t) = mcp.result();
    assert!(ok && t.contains("reads it now"), "{t}");
    assert!(e.calls().contains("--resume s-noe"), "{}", e.calls());
    assert_eq!(e.messages()[1]["to_agent"], noe);
}

#[test]
fn at_work_they_read_it_with_a_tool_call_and_two_who_ask_each_other_go_on() {
    let e = Env::new();
    let (lea, noe) = (
        e.start("lea", "Build the dock"),
        e.start("noe", "Build the shop"),
    );
    let started = e.calls().matches("--bg").count();
    let (mut l, mut n) = (Mcp::new(&e, "lea", lea), Mcp::new(&e, "noe", noe));
    l.call(
        "team_message",
        json!({"to": "noe", "message": "Which colour?"}),
    );
    e.until("the question is written", || e.messages().first().cloned());
    // An intern's tool call does not get it, Noé's does.
    let post = json!({"hook_event_name":"PostToolUse","tool_name":"Read"});
    let mut sub = post.clone();
    sub["agent_id"] = json!("intern-1");
    assert_eq!(e.hook(&["team", "inbox"], noe, sub), "");
    let out: Value = serde_json::from_str(&e.hook(&["team", "inbox"], noe, post)).unwrap();
    let t = out["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        t.contains("Which colour?") && t.contains("answer_to: 1"),
        "{t}"
    );

    // Noé asks back before he answers: Léa's wait ends with his question.
    n.call(
        "team_message",
        json!({"to": "lea", "message": "For which boat?"}),
    );
    let (ok, t) = l.result();
    assert!(
        ok && t.contains("For which boat?") && t.contains("answer_to: 2"),
        "{t}"
    );
    l.call(
        "team_message",
        json!({"answer_to": 2, "message": "The red one"}),
    );
    let (ok, t) = l.result();
    assert!(ok, "{t}");
    let (ok, t) = n.result();
    assert!(ok && t.contains("The red one"), "{t}");
    n.call(
        "team_message",
        json!({"answer_to": 1, "message": "Mustard"}),
    );
    assert!(n.result().0);
    // Léa works: the answer comes with her next tool call. Nobody was interrupted.
    let out = e.hook(
        &["team", "inbox"],
        lea,
        json!({"hook_event_name":"PostToolUse"}),
    );
    assert!(out.contains("Mustard"), "{out}");
    assert_eq!(e.calls().matches("--bg").count(), started);
}

#[test]
fn a_colleague_who_cannot_wake_is_said_once() {
    let e = Env::new();
    let lea = e.start("lea", "Build the dock");
    std::fs::write(e.dir.path().join("broken"), "").unwrap();
    let mut mcp = Mcp::new(&e, "lea", lea);
    mcp.call("team_message", json!({"to": "noe", "message": "Hello?"}));
    let (ok, t) = mcp.result();
    assert!(!ok && t.contains("no network"), "{t}");
    let tries = e.calls().matches("--bg").count();
    e.run(&["team", "deliver"]);
    assert_eq!(e.calls().matches("--bg").count(), tries, "not tried again");
}

/// Léa works in auto mode, Noé in one that asks for everything: they talk, and each keeps their own mode.
#[test]
fn they_talk_across_permission_modes_and_each_keeps_theirs() {
    let e = Env::new();
    let (lea, noe) = (
        e.start("lea", "Build the dock"),
        e.start("noe", "Build the shop"),
    );
    let hook = |agent: i64, v: Value| e.hook(&["agent", "hook"], agent, v);
    let turn = |agent: i64, sid: &str, mode: &str| {
        hook(
            agent,
            json!({"hook_event_name":"SessionStart","session_id":sid,"source":"startup"}),
        );
        hook(
            agent,
            json!({"hook_event_name":"UserPromptSubmit","session_id":sid,"permission_mode":mode,"prompt":"Go"}),
        );
        // A sub-agent's mode is not the session's.
        hook(
            agent,
            json!({"hook_event_name":"PostToolUse","session_id":sid,"tool_name":"Read","agent_id":"intern-1",
                "permission_mode":"bypassPermissions"}),
        );
        hook(
            agent,
            json!({"hook_event_name":"Stop","session_id":sid,"permission_mode":mode,"last_assistant_message":"Done"}),
        );
    };
    let last_call = || e.calls().rsplit("--bg").next().unwrap().to_string();
    let mut l = Mcp::new(&e, "lea", lea);
    let mut n = Mcp::new(&e, "noe", noe);

    turn(noe, "s-noe", "default");
    l.call(
        "team_message",
        json!({"to": "noe", "message": "The shop is yours", "expect_answer": false}),
    );
    assert!(l.result().0);
    let c = last_call();
    assert!(
        c.contains("--resume s-noe") && c.contains("--permission-mode manual"),
        "{c}"
    );

    turn(lea, "s-lea", "auto");
    n.call(
        "team_message",
        json!({"to": "lea", "message": "Thanks", "expect_answer": false}),
    );
    assert!(n.result().0);
    let c = last_call();
    assert!(
        c.contains("--resume s-lea") && c.contains("--permission-mode auto"),
        "{c}"
    );

    // Claude Code's own message would stay unread: refused, with the way that works.
    let out = hook(
        lea,
        json!({"hook_event_name":"PreToolUse","session_id":"s-lea","tool_name":"SendMessage",
            "tool_input":{"to":"noe","message":"Hi"}}),
    );
    let out: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(out["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(out.to_string().contains("team_message"), "{out}");
}

#[test]
fn a_new_conversation_keeps_the_mode_and_a_colleague_before_a_permission_is_not_waited_for() {
    let e = Env::new();
    let (lea, noe) = (
        e.start("lea", "Build the dock"),
        e.start("noe", "Build the shop"),
    );
    let db = rusqlite::Connection::open(e.dir.path().join("home/data/rovibe.db")).unwrap();
    let mut l = Mcp::new(&e, "lea", lea);
    // Noé's conversation went cold: a new one starts, in its mode, unless it skipped every permission.
    let mut open = noe;
    for (mode, kept) in [("plan", true), ("bypassPermissions", false)] {
        e.hook(
            &["agent", "hook"],
            open,
            json!({"hook_event_name":"Stop","session_id":format!("s-{mode}"),"permission_mode":mode,
                "last_assistant_message":"Done"}),
        );
        db.execute(
            "UPDATE agent SET updated_at = updated_at - 7200 WHERE id = ?1",
            [open],
        )
        .unwrap();
        l.call(
            "team_message",
            json!({"to": "noe", "message": "The shop is yours", "expect_answer": false}),
        );
        assert!(l.result().0);
        let c = e.calls().rsplit("--bg").next().unwrap().to_string();
        assert!(c.contains("fresh conversation"), "{c}");
        assert_eq!(
            c.contains(&format!("--permission-mode {mode}")),
            kept,
            "{c}"
        );
        open = e.messages().last().unwrap()["to_agent"].as_i64().unwrap();
        assert_ne!(open, noe);
    }

    // He asks the user for a permission and nobody is there: Léa goes on.
    db.execute(
        "UPDATE agent SET state = 'waiting', waiting_for = 'Bash', updated_at = updated_at - 600 WHERE id = ?1",
        [open],
    )
    .unwrap();
    l.call("team_message", json!({"to": "noe", "message": "Done?"}));
    let (ok, t) = l.result();
    assert!(ok && t.contains("noe waits for the user (Bash)"), "{t}");
}

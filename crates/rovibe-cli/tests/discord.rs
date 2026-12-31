//! The Discord bot end to end: the real `rovibe discord run` against a stand-in for Discord (HTTP and
//! gateway), a fake `claude`, and this test playing RoVibe's window at the other end of the pipe.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const OWNER: &str = "123456789012345678";

/// Background sessions get their ids in order; an orchestrator turn (`-p`) answers one line.
const FAKE_CLAUDE: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$FAKE_DIR/calls.log"
case "$1" in
  --bg) echo "backgrounded · bg-$$ · x"; exit 0 ;;
  agents) exit 1 ;;
  stop) exit 0 ;;
esac
case " $* " in
  *" -p "*)
    cat >> "$FAKE_DIR/orchestrator.log"
    echo '{"type":"result","subtype":"success","is_error":false,"result":"From the orchestrator","session_id":"orch-1"}' ;;
esac
"#;

/// A request the bot made: method and path, body.
type Request = (String, Value);

struct Discord {
    requests: Arc<Mutex<Vec<Request>>>,
    events: Sender<Value>,
    api: String,
    gateway: String,
    n: u64,
}

fn serve(l: TcpListener, requests: Arc<Mutex<Vec<Request>>>) {
    let mut n = 0;
    for s in l.incoming().map_while(Result::ok) {
        n += 1;
        let requests = requests.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(s);
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let mut what = line.split_whitespace();
                let (method, path) = (what.next().unwrap_or(""), what.next().unwrap_or(""));
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let body = serde_json::from_slice(&body)
                    .unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)));
                let mut seen = requests.lock().unwrap();
                seen.push((format!("{method} {path}"), body));
                let answer = match path {
                    "/users/@me" => json!({"id":"999","username":"rovibe-bot"}),
                    "/users/@me/channels" => json!({"id":"dm"}),
                    // The id of a message says which request made it.
                    _ => json!({"id": format!("m{}", seen.len() - 1)}),
                }
                .to_string();
                drop(seen);
                let _ = write!(
                    r.get_mut(),
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{answer}",
                    answer.len()
                );
            }
        });
        assert!(n < 1000, "the bot asks Discord without end");
    }
}

/// Says hello, waits for the bot to identify, then sends what the test wants.
fn gateway(l: TcpListener, events: Receiver<Value>) {
    use tungstenite::Message;
    let (s, _) = l.accept().unwrap();
    let mut ws = tungstenite::accept(s).unwrap();
    let mut send = |v: Value| ws.send(Message::text(v.to_string()));
    send(json!({"op":10,"d":{"heartbeat_interval":3_600_000}})).unwrap();
    send(
        json!({"op":0,"s":1,"t":"READY","d":{"session_id":"s","resume_gateway_url":"",
        "user":{"id":"999","username":"rovibe-bot"},"application":{"id":"app"}}}),
    )
    .unwrap();
    for (n, e) in events.iter().enumerate() {
        if send(json!({"op":0,"s":n + 2,"t":e["t"],"d":e["d"]})).is_err() {
            return;
        }
    }
}

impl Discord {
    fn new() -> Discord {
        let (http, ws) = (
            TcpListener::bind("127.0.0.1:0").unwrap(),
            TcpListener::bind("127.0.0.1:0").unwrap(),
        );
        let requests = Arc::new(Mutex::new(vec![]));
        let (tx, rx) = channel();
        let d = Discord {
            requests: requests.clone(),
            events: tx,
            api: format!("http://{}", http.local_addr().unwrap()),
            gateway: format!("ws://{}", ws.local_addr().unwrap()),
            n: 0,
        };
        std::thread::spawn(move || serve(http, requests));
        std::thread::spawn(move || gateway(ws, rx));
        d
    }

    fn event(&self, t: &str, d: Value) {
        self.events.send(json!({"t": t, "d": d})).unwrap();
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    /// The first request after `from` that `f` accepts: its number and body.
    fn wait(&self, what: &str, from: usize, f: impl Fn(&str, &Value) -> bool) -> (usize, Value) {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            let r = self.requests.lock().unwrap();
            if let Some(i) = (from..r.len()).find(|&i| f(&r[i].0, &r[i].1)) {
                return (i, r[i].1.clone());
            }
            drop(r);
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!(
            "never happened: {what}\n{:#?}",
            &self.requests.lock().unwrap()[from..]
        );
    }

    /// Uses the bot as `user`; gives the token its answers carry.
    fn interact(&mut self, user: &str, kind: u64, data: Value) -> String {
        self.n += 1;
        let t = format!("itok{}", self.n);
        self.event(
            "INTERACTION_CREATE",
            json!({"id": format!("i{}", self.n), "token": t, "application_id": "app", "type": kind,
                "channel_id": "dm", "user": {"id": user}, "data": data,
                "message": {"content": "before"}}),
        );
        t
    }

    fn command(&mut self, name: &str, options: Value) -> String {
        let options: Vec<Value> = options
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| json!({"name": k, "value": v}))
            .collect();
        self.interact(OWNER, 2, json!({"name": name, "options": options}))
    }

    /// What the bot finally shows for an interaction.
    fn answer(&self, itoken: &str) -> (usize, Value) {
        let path = format!("PATCH /webhooks/app/{itoken}/messages/@original");
        self.wait(&path, 0, |p, _| p == path)
    }

    /// The bot's first reaction to an interaction (within Discord's 3 seconds).
    fn callback(&self, itoken: &str) -> Value {
        let end = format!("/{itoken}/callback");
        self.wait(&end, 0, |p, _| p.ends_with(&end)).1
    }

    fn message(&mut self, content: &str, reply_to: Option<&str>) {
        self.n += 1;
        self.event(
            "MESSAGE_CREATE",
            json!({"id": format!("u{}", self.n), "channel_id": "dm", "content": content,
                "author": {"id": OWNER}, "attachments": [],
                "message_reference": reply_to.map(|r| json!({"message_id": r}))}),
        );
    }

    /// A message the bot posts in the direct messages that contains `text`: its id.
    fn posted(&self, from: usize, text: &str) -> String {
        let (n, _) = self.wait(text, from, |p, b| {
            p == "POST /channels/dm/messages"
                && b["content"].as_str().is_some_and(|c| c.contains(text))
        });
        format!("m{n}")
    }
}

struct Env {
    dir: tempfile::TempDir,
    discord: Discord,
    bot: Child,
    stdin: ChildStdin,
    /// What the bot asks the window.
    asked: Receiver<Value>,
}

impl Env {
    fn new() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let discord = Discord::new();
        let root = dir.path().join("games");
        std::fs::create_dir_all(root.join("Boat Race/code")).unwrap();
        let bin = dir.path().join("claude");
        std::fs::write(&bin, FAKE_CLAUDE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let cmd = |args: &[&str]| cmd(dir.path(), &discord, args);
        let root = root.to_str().unwrap();
        for args in [
            &["env", "add", "main", root][..],
            &["env", "set-folder", "main", "code", "{game}/code"],
            &["game", "import", root],
            &["team", "hire", "Lea", "--expect", "Be neat"],
            &["team", "hire", "Noe", "--expect", "Be neat"],
        ] {
            assert!(cmd(args).output().unwrap().status.success(), "{args:?}");
        }
        let config = dir.path().join("home/config/config.toml");
        let c = std::fs::read_to_string(&config).unwrap();
        let owned = c.replace(
            "\nowner_id = \"\"\n",
            &format!("\nowner_id = \"{OWNER}\"\n"),
        );
        assert_ne!(c, owned);
        std::fs::write(&config, owned).unwrap();
        let mut bot = cmd(&[
            "discord",
            "run",
            "--window",
            &std::process::id().to_string(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(std::fs::File::create(dir.path().join("bot.log")).unwrap())
        .spawn()
        .unwrap();
        let out = BufReader::new(bot.stdout.take().unwrap());
        let (tx, asked) = channel();
        std::thread::spawn(move || {
            for l in out.lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&l).expect("one JSON object per line"));
            }
        });
        Env {
            stdin: bot.stdin.take().unwrap(),
            bot,
            asked,
            discord,
            dir,
        }
    }

    fn hook(&self, agent: i64, input: Value) {
        let id = agent.to_string();
        let mut c = cmd(
            self.dir.path(),
            &self.discord,
            &["agent", "hook", "--agent", &id],
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
        c.stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        assert!(c.wait().unwrap().success());
    }

    /// The agent's turn: it reads `prompt` and ends with `answer`.
    fn turn(&self, agent: i64, prompt: &str, answer: &str) {
        // The fake `claude` answers faster than a real one: the bot must be done giving the message.
        let id = agent.to_string();
        let working = || {
            let args = ["agent", "show", &id, "--json"];
            let o = cmd(self.dir.path(), &self.discord, &args).output().unwrap();
            let a: Value = serde_json::from_slice(&o.stdout).unwrap_or_default();
            a["state"].as_str().is_some_and(|s| s != "done")
        };
        while !working() {
            std::thread::sleep(Duration::from_millis(50));
        }
        let s = format!("s-{agent}");
        self.hook(
            agent,
            json!({"hook_event_name":"SessionStart","session_id":s,"source":"startup"}),
        );
        self.hook(
            agent,
            json!({"hook_event_name":"UserPromptSubmit","session_id":s,"prompt":prompt}),
        );
        self.hook(
            agent,
            json!({"hook_event_name":"Stop","session_id":s,"last_assistant_message":answer}),
        );
    }

    fn log(&self, name: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(name)).unwrap_or_default()
    }

    /// Waits until the log `name` contains `text`.
    fn logged(&self, name: &str, text: &str) {
        for _ in 0..200 {
            if self.log(name).contains(text) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("« {text} » never came in {name}:\n{}", self.log(name));
    }

    /// Plays the window: checks what the bot asks and answers it.
    fn window(&mut self, expect: Value, answer: Value) {
        let mut q = self.asked.recv_timeout(Duration::from_secs(10)).unwrap();
        let mut answer = answer;
        answer["id"] = q["id"].take();
        q.as_object_mut().unwrap().remove("id");
        assert_eq!(q, expect);
        writeln!(self.stdin, "{answer}").unwrap();
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self.bot.kill();
        let _ = self.bot.wait();
        if std::thread::panicking() {
            eprintln!(
                "bot.log:\n{}\ncalls:\n{}",
                self.log("bot.log"),
                self.log("calls.log")
            );
        }
    }
}

fn cmd(dir: &std::path::Path, d: &Discord, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
    c.env("ROVIBE_HOME", dir.join("home"))
        .env("ROVIBE_NO_TIMERS", "1")
        .env("ROVIBE_CLAUDE", dir.join("claude"))
        .env("ROVIBE_DISCORD_API", &d.api)
        .env("ROVIBE_DISCORD_GATEWAY", &d.gateway)
        .env("ROVIBE_KEY_DISCORD_BOT", "test-token")
        .env("FAKE_DIR", dir)
        .env("CLAUDE_CONFIG_DIR", dir.join("cfg"))
        .env_remove("ROVIBE_AGENT_ID")
        .args(args);
    c
}

fn content(v: &Value) -> &str {
    v["content"].as_str().unwrap_or_default()
}

#[test]
fn the_owner_talks_to_an_agent_directly() {
    let mut e = Env::new();
    let (_, list) = e.discord.wait("commands registered", 0, |p, _| {
        p == "PUT /applications/app/commands"
    });
    let names: Vec<&str> = list
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["name"].as_str())
        .collect();
    for n in ["agents", "talk", "send", "read", "publish"] {
        assert!(names.contains(&n), "{names:?}");
    }

    // Anybody else gets nothing.
    let t = e.discord.interact("7", 2, json!({"name": "agents"}));
    let c = e.discord.callback(&t);
    assert_eq!(c["data"]["flags"], 64, "{c}");
    assert!(content(&c["data"]).contains("private"));

    let t = e.discord.command("agents", json!({}));
    assert_eq!(e.discord.callback(&t)["type"], 5);
    let (_, a) = e.discord.answer(&t);
    assert!(
        content(&a).contains("Lea") && content(&a).contains("Noe"),
        "{a}"
    );

    // One message to Léa: she starts, and her own words come back.
    let t = e.discord.command(
        "send",
        json!({"agent": "main/lea", "message": "Paint the dock"}),
    );
    let (said, a) = e.discord.answer(&t);
    assert!(content(&a).contains("Lea"), "{a}");
    e.logged("calls.log", "Paint the dock");
    e.turn(1, "Paint the dock", "The dock is blue.");
    let answer = e.discord.posted(said, "The dock is blue.");

    // Replying to her answer writes to her, not to the orchestrator.
    let from = e.discord.count();
    e.discord.message("Make it red", Some(&answer));
    e.logged("calls.log", "Make it red");
    e.turn(1, "Make it red", "Red now.");
    e.discord.posted(from, "Red now.");

    // `/talk`: every message of the channel goes to Noé, until `/talk` alone.
    let t = e.discord.command("talk", json!({"agent": "main/noe"}));
    e.discord.answer(&t);
    e.discord.message("Hello you", None);
    e.logged("calls.log", "Hello you");
    let t = e.discord.command("talk", json!({}));
    e.discord.answer(&t);
    assert_eq!(e.log("orchestrator.log"), "", "nothing went through it");
    let from = e.discord.count();
    e.discord.message("What is going on?", None);
    e.discord.posted(from, "From the orchestrator");

    // Their last message, and the form of the « Write » button.
    let t = e
        .discord
        .command("read", json!({"agent": "main/lea", "messages": 1}));
    assert!(content(&e.discord.answer(&t).1).contains("Red now."));
    let t = e
        .discord
        .interact(OWNER, 3, json!({"custom_id": "ag:say:main/lea"}));
    let form = e.discord.callback(&t);
    assert_eq!(form["type"], 9, "{form}");
    let id = form["data"]["custom_id"].clone();
    let t = e.discord.interact(
        OWNER,
        5,
        json!({"custom_id": id, "components": [{"type": 18, "component": {"type": 4, "value": "And the sail"}}]}),
    );
    assert!(content(&e.discord.answer(&t).1).contains("And the sail"));
    e.logged("calls.log", "And the sail");
}

#[test]
fn a_game_is_published_by_the_window_after_the_owner_presses_the_button() {
    let mut e = Env::new();
    let t = e.discord.command("publish", json!({"game": "boat-race"}));
    e.window(
        json!({"do": "check", "game": "boat-race"}),
        json!({"name": "Boat Race", "lines": ["Everything is ready."], "busy": false, "check": "c1"}),
    );
    let (_, a) = e.discord.answer(&t);
    assert!(content(&a).contains("Everything is ready."), "{a}");
    let ids: Vec<&str> = a["components"][0]["components"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["custom_id"].as_str())
        .collect();
    assert_eq!(ids, ["pub:go:c1", "pub:no:c1"]);

    // Somebody else's press asks the window nothing.
    let t = e
        .discord
        .interact("7", 3, json!({"custom_id": "pub:go:c1"}));
    assert_eq!(e.discord.callback(&t)["data"]["flags"], 64);
    assert!(e.asked.recv_timeout(Duration::from_millis(300)).is_err());

    let t = e
        .discord
        .interact(OWNER, 3, json!({"custom_id": "pub:go:c1"}));
    // The buttons go away at once: no second press.
    let c = e.discord.callback(&t);
    assert_eq!(
        (&c["type"], &c["data"]["components"]),
        (&json!(7), &json!([]))
    );
    e.window(
        json!({"do": "publish", "check": "c1"}),
        json!({"name": "Boat Race", "version": 12}),
    );
    assert!(content(&e.discord.answer(&t).1).contains("version 12"));

    // Something is wrong: no button.
    let t = e.discord.command("publish", json!({"game": "boat-race"}));
    e.window(
        json!({"do": "check", "game": "boat-race"}),
        json!({"name": "Boat Race", "lines": ["No API key."], "busy": false}),
    );
    let (_, a) = e.discord.answer(&t);
    assert!(content(&a).contains("cannot be published"), "{a}");
    assert_eq!(a["components"], json!([]));
}

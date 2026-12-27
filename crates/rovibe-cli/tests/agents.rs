//! `rovibe agent …` against a fake `claude` (ROVIBE_CLAUDE), in a throw-away ROVIBE_HOME.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

const FAKE_CLAUDE: &str = r#"#!/bin/sh
# Fake Claude Code: records its arguments, answers like `claude --bg` / `claude agents --json`.
log="$FAKE_DIR/calls.log"
printf '%s\n' "$*" >> "$log"
pwd >> "$log"
env | grep '^ROVIBE_' | sort >> "$log"
echo "--" >> "$log"
case "$1" in
  --bg)
    if [ -f "$FAKE_DIR/untrusted" ]; then
      echo "Workspace not trusted. Run \`claude\` in $(pwd) once and accept the trust prompt, then retry." >&2
      exit 1
    fi
    name=""; prev=""
    for a in "$@"; do [ "$prev" = "--name" ] && name="$a"; prev="$a"; done
    printf '\033[2mbackgrounded\033[0m · bg-%s · %s\n' "$name" "$name"
    ;;
  agents) cat "$FAKE_DIR/agents.json" ;;
  stop) echo "stopped $2" ;;
  rm) echo "removed $2" ;;
  attach) echo "attached $2" ;;
  -p)
    # The report of a day is asked for on the standard input; a coffee break reads files.
    cat > "$FAKE_DIR/stdin.txt"
    if [ -s "$FAKE_DIR/stdin.txt" ]; then
      cp "$FAKE_DIR/stdin.txt" "$FAKE_DIR/day.txt"
      cat "$FAKE_DIR/report.md" || exit 1
    fi
    ;;
esac
"#;

struct Env {
    home: tempfile::TempDir,
    fake: tempfile::TempDir,
    _root: tempfile::TempDir,
    claude_cfg: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let fake = tempfile::tempdir().unwrap();
        let claude_cfg = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("Boat Race/code")).unwrap();
        let bin = fake.path().join("claude");
        std::fs::write(&bin, FAKE_CLAUDE).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(fake.path().join("agents.json"), "[]").unwrap();
        let e = Env {
            home,
            fake,
            _root: root,
            claude_cfg,
        };
        e.json(&["env", "add", "main", e._root.path().to_str().unwrap()]);
        e.json(&["env", "set-folder", "main", "code", "{game}/code"]);
        e.json(&["game", "import", e._root.path().to_str().unwrap()]);
        e
    }

    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
        c.env("ROVIBE_HOME", self.home.path())
            .env("ROVIBE_NO_TIMERS", "1")
            .env("ROVIBE_CLAUDE", self.fake.path().join("claude"))
            .env("FAKE_DIR", self.fake.path())
            .env("CLAUDE_CONFIG_DIR", self.claude_cfg.path())
            .env_remove("ROVIBE_AGENT_LABEL")
            .env_remove("ROVIBE_AGENT_ID")
            .args(args);
        c
    }

    fn run(&self, args: &[&str]) -> (bool, String, String) {
        let out = self.cmd(args).output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into(),
            String::from_utf8_lossy(&out.stderr).into(),
        )
    }

    fn json(&self, args: &[&str]) -> serde_json::Value {
        let mut a = args.to_vec();
        a.push("--json");
        let (ok, out, err) = self.run(&a);
        assert!(ok, "rovibe {args:?} failed: {err}{out}");
        serde_json::from_str(&out).unwrap_or_else(|e| panic!("bad json from {args:?}: {e}\n{out}"))
    }

    /// Runs `rovibe agent hook`; returns what it printed (only SessionStart may print: the memory briefing).
    fn hook(&self, agent: Option<i64>, input: serde_json::Value) -> String {
        let id = agent.map(|i| i.to_string());
        let mut args = vec!["agent", "hook"];
        if let Some(i) = &id {
            args.extend(["--agent", i.as_str()]);
        }
        let mut c = self
            .cmd(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        let out = c.wait_with_output().unwrap();
        assert!(out.status.success(), "a hook must never fail");
        let studio_call = input["hook_event_name"] == "PreToolUse"
            && input["tool_name"]
                .as_str()
                .is_some_and(|t| t.contains("studio") && !t.starts_with("mcp__rovibe__"));
        if input["hook_event_name"] != "SessionStart" && !studio_call {
            assert!(out.stdout.is_empty(), "status hooks print nothing");
        }
        String::from_utf8_lossy(&out.stdout).into()
    }

    fn calls(&self) -> String {
        std::fs::read_to_string(self.fake.path().join("calls.log")).unwrap_or_default()
    }
}

#[test]
fn start_hooks_sync_stop_forget() {
    let e = Env::new();
    let a = e.json(&[
        "agent",
        "start",
        "--game",
        "boat-race",
        "--task",
        "Add a shop",
        "--model",
        "sonnet",
    ]);
    let id = a["id"].as_i64().unwrap();
    assert_eq!(a["name"], "boat-race-1");
    assert_eq!(a["state"], "working");
    assert_eq!(
        a["handle"], "bg-boat-race-1",
        "id parsed from the colored output"
    );
    assert!(
        a["session_id"].is_null(),
        "claude --bg picks the session id"
    );
    let sid = "4b1204b4-0000-4000-8000-000000000001".to_string();

    // What Claude was given.
    let calls = e.calls();
    let first = calls.lines().next().unwrap();
    assert!(first.starts_with("--bg "), "{first}");
    assert!(first.ends_with(" Add a shop"), "{first}");
    assert!(!first.contains("--session-id"));
    assert!(first.contains("--model sonnet") && first.contains("--agents {"));
    assert!(calls.contains("Boat Race/code"), "runs in the code folder");
    assert!(
        !calls.contains("ROVIBE_AGENT_ID=") && !calls.contains("ROVIBE_HOME="),
        "no RoVibe variable reaches the claude process (its daemon would pass it on): {calls}"
    );
    let settings = e
        .home
        .path()
        .join(format!("state/agents/{id}/settings.json"));
    let s: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(s["env"]["ROVIBE_AGENT_ID"], id.to_string());
    assert_eq!(s["env"]["ROVIBE_GAME"], "boat-race");
    assert_eq!(s["env"]["ROVIBE_HOME"], e.home.path().to_str().unwrap());
    assert!(
        s["hooks"]["SessionEnd"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .ends_with(&format!("agent hook --agent {id}"))
    );
    assert!(
        s["hooks"]["SessionEnd"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap()
            .starts_with("ROVIBE_HOME=")
    );
    // No `rovibe` server registered in this (empty) Claude config: it is passed on the command line.
    assert!(first.contains("--mcp-config "));

    // Hooks. SessionStart tells RoVibe the session id Claude chose, and briefs the
    // agent from the game memory (nothing yet: the hook prints nothing).
    let out = e.hook(
        Some(id),
        serde_json::json!({"hook_event_name":"SessionStart","session_id":sid,"cwd":"/x","source":"startup"}),
    );
    assert_eq!(out, "");
    e.json(&[
        "memory",
        "write",
        "Boats",
        "--game",
        "boat-race",
        "--kind",
        "system",
        "--body",
        "Boats spawn from BoatService.",
    ]);
    let out = e.hook(
        Some(id),
        serde_json::json!({"hook_event_name":"SessionStart","session_id":sid,"cwd":"/x","source":"clear"}),
    );
    let v: serde_json::Value = serde_json::from_str(&out).expect("SessionStart prints JSON");
    assert_eq!(v["hookSpecificOutput"]["hookEventName"], "SessionStart");
    let ctx = v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(ctx.contains("Boats"), "{ctx}");
    assert!(ctx.contains("memory_search"), "{ctx}");
    // A resumed session already has it.
    let out = e.hook(
        Some(id),
        serde_json::json!({"hook_event_name":"SessionStart","session_id":sid,"cwd":"/x","source":"resume"}),
    );
    assert_eq!(out, "");
    assert_eq!(
        e.json(&["agent", "show", "boat-race-1"])["session_id"],
        sid.as_str()
    );
    // Studio tools need the studio lock: refused (and journaled) without it; the hook is synchronous.
    let gate = s["hooks"]["PreToolUse"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["matcher"] == "^mcp__.*[sS]tudio")
        .unwrap();
    assert!(gate["hooks"][0].get("async").is_none(), "{gate}");
    let out = e.hook(
        Some(id),
        serde_json::json!({"hook_event_name":"PreToolUse","session_id":sid,"tool_name":"mcp__roblox-studio__run_code"}),
    );
    let v: serde_json::Value = serde_json::from_str(&out).expect("a refusal is JSON");
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(
        v["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("lock_acquire studio")
    );
    assert!(
        e.json(&["journal"])
            .to_string()
            .contains("lock.studio_denied")
    );
    e.hook(
        Some(id),
        serde_json::json!({"hook_event_name":"PermissionRequest","session_id":sid,"tool_name":"Bash"}),
    );
    let a = e.json(&["agent", "show", "boat-race-1"]);
    assert_eq!(a["state"], "waiting");
    assert_eq!(a["waiting_for"], "permission: Bash");
    e.hook(None, serde_json::json!({"hook_event_name":"Stop","session_id":sid,"last_assistant_message":"Shop added with 3 items."}));
    let a = e.json(&["agent", "show", &id.to_string()]);
    assert_eq!(a["state"], "done");
    assert_eq!(a["last_message"], "Shop added with 3 items.");
    // Garbage and unknown sessions are ignored silently.
    e.hook(
        None,
        serde_json::json!({"hook_event_name":"Stop","session_id":"other"}),
    );

    // Claude says it is blocked again.
    std::fs::write(
        e.fake.path().join("agents.json"),
        serde_json::json!([{"id": "bg-boat-race-1", "sessionId": sid, "state": "blocked", "waitingFor": "input needed", "kind": "background"}]).to_string(),
    )
    .unwrap();
    let list = e.json(&["agent", "list"]);
    assert_eq!(list[0]["state"], "waiting");
    assert_eq!(list[0]["waiting_for"], "input needed");

    let (ok, _, err) = e.run(&["agent", "forget", "boat-race-1"]);
    assert!(!ok && err.contains("stop it first"), "{err}");
    let a = e.json(&["agent", "stop", "boat-race-1"]);
    assert_eq!(a["state"], "stopped");
    assert!(e.calls().contains("stop bg-boat-race-1"));
    // Gone from Claude's list: stays stopped.
    std::fs::write(e.fake.path().join("agents.json"), "[]").unwrap();
    assert_eq!(e.json(&["agent", "sync"]), serde_json::json!([]));

    e.json(&["agent", "forget", "boat-race-1"]);
    assert!(!settings.exists());
    assert_eq!(e.json(&["agent", "list", "--all"]), serde_json::json!([]));
    let j = e.json(&["journal"]);
    let actions: Vec<_> = j
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["action"].as_str().unwrap().to_string())
        .collect();
    for want in ["agent.start", "agent.done", "agent.stop", "agent.forget"] {
        assert!(
            actions.iter().any(|a| a == want),
            "{want} missing from {actions:?}"
        );
    }
}

#[test]
fn archive_write_to_unarchive_then_delete() {
    let e = Env::new();
    let a = e.json(&[
        "agent",
        "start",
        "--game",
        "boat-race",
        "--task",
        "Add a shop",
    ]);
    let id = a["id"].as_i64().unwrap();
    let ids = |v: serde_json::Value| -> Vec<i64> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_i64().unwrap())
            .collect()
    };

    // Archiving a running agent stops it first, and takes it out of the list.
    let arch = e.json(&["agent", "archive", &id.to_string()]);
    assert_eq!(arch["state"], "stopped");
    assert!(arch["archived_at"].is_i64());
    assert!(e.calls().contains("stop bg-boat-race-1"));
    assert!(ids(e.json(&["agent", "list", "--no-sync"])).is_empty());
    assert_eq!(ids(e.json(&["agent", "list", "--archived"])), vec![id]);
    assert_eq!(
        ids(e.json(&["agent", "list", "--all", "--no-sync"])),
        vec![id]
    );

    // Writing to it (its session resumed) brings it back.
    e.hook(
        Some(id),
        serde_json::json!({"hook_event_name":"UserPromptSubmit","session_id":"s"}),
    );
    let back = e.json(&["agent", "show", &id.to_string()]);
    assert!(back["archived_at"].is_null());
    assert_eq!(back["state"], "working");

    // By hand both ways.
    e.json(&["agent", "stop", &id.to_string()]);
    e.json(&["agent", "archive", &id.to_string()]);
    let u = e.json(&["agent", "unarchive", &id.to_string()]);
    assert!(u["archived_at"].is_null());

    // Delete: off Claude's background list and out of RoVibe, files too.
    let d = e.json(&["agent", "delete", &id.to_string()]);
    assert_eq!(d["deleted"], id);
    assert!(e.calls().contains("rm bg-boat-race-1"));
    assert!(ids(e.json(&["agent", "list", "--all", "--no-sync"])).is_empty());
    assert!(!e.home.path().join(format!("state/agents/{id}")).exists());
    let (ok, _, _) = e.run(&["agent", "show", &id.to_string()]);
    assert!(!ok);
}

#[test]
fn untrusted_folder_is_explained() {
    let e = Env::new();
    std::fs::write(e.fake.path().join("untrusted"), "").unwrap();
    let (ok, _, err) = e.run(&["agent", "start", "--game", "boat-race", "--task", "x"]);
    assert!(!ok);
    assert!(err.contains("accept the trust prompt"), "{err}");
    let list = e.json(&["agent", "list"]);
    assert_eq!(list[0]["state"], "failed");
    assert!(
        list[0]["last_message"]
            .as_str()
            .unwrap()
            .contains("not trusted")
    );
}

#[test]
fn registered_servers_are_not_passed_again() {
    let e = Env::new();
    std::fs::write(
        e.claude_cfg.path().join(".claude.json"),
        r#"{"mcpServers":{"rovibe":{"command":"rovibe","args":["mcp"]}}}"#,
    )
    .unwrap();
    e.json(&["agent", "start", "--game", "boat-race", "--task", "x"]);
    assert!(!e.calls().contains("--mcp-config"));
}

#[test]
fn setup_hooks_merges_and_removes() {
    let e = Env::new();
    let f = e.claude_cfg.path().join("settings.json");
    let user = r#"{"theme":"dark","hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"mine.sh"}]}]}}"#;
    std::fs::write(&f, user).unwrap();
    let dry = e.json(&["setup", "hooks", "--dry-run"]);
    assert_eq!(dry["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
    assert_eq!(
        std::fs::read_to_string(&f).unwrap(),
        user,
        "dry run writes nothing"
    );
    let r = e.json(&["setup", "hooks"]);
    assert_eq!(r["changed"], true);
    assert!(Path::new(r["backup"].as_str().unwrap()).exists());
    assert_eq!(e.json(&["setup", "hooks"])["changed"], false, "idempotent");
    let r = e.json(&["setup", "hooks", "--remove"]);
    assert_eq!(r["changed"], true);
    let back: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    assert_eq!(
        back,
        serde_json::from_str::<serde_json::Value>(user).unwrap()
    );
    // Clean up the backups the test made.
    for entry in std::fs::read_dir(e.claude_cfg.path()).unwrap() {
        let p = entry.unwrap().path();
        assert!(
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("settings.json")
        );
    }
}

#[test]
fn an_agent_without_a_task_gets_the_start_prompt() {
    let e = Env::new();
    let a = e.json(&["agent", "start", "--game", "boat-race"]);
    assert!(a["id"].as_i64().is_some(), "{a}");
    assert!(e.calls().contains("without a task yet"), "{}", e.calls());
}

/// Another agent CLI (a profile of `[agents.clis]`) runs in tmux with RoVibe's MCP server and the brief.
#[test]
fn other_agent_cli_runs_in_tmux() {
    if Command::new("tmux").arg("-V").output().is_err() {
        eprintln!("tmux not installed: skipped");
        return;
    }
    let e = Env::new();
    let fake = e.fake.path().join("othercli");
    std::fs::write(
        &fake,
        "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done > \"$FAKE_DIR/othercli.args\"\nenv | grep '^ROVIBE_GAME' > \"$FAKE_DIR/othercli.env\"\nsleep 30\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cfg = e.home.path().join("config/config.toml");
    let mut text = std::fs::read_to_string(&cfg).unwrap();
    text.push_str(&format!(
        "\n[agents.clis.other]\ncommand = \"{}\"\nprompt = \"arg\"\nmcp = \"codex\"\n",
        fake.display()
    ));
    std::fs::write(&cfg, text).unwrap();
    // A private tmux server (TMUX_TMPDIR), so the test never touches the user's.
    let run = |args: &[&str]| {
        let out = e
            .cmd(args)
            .env("TMUX_TMPDIR", e.fake.path())
            .env_remove("TMUX")
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).to_string()
                + &String::from_utf8_lossy(&out.stderr),
        )
    };
    let (ok, out) = run(&[
        "agent",
        "start",
        "--game",
        "boat-race",
        "--cli",
        "other",
        "--task",
        "fix the shop",
        "--json",
    ]);
    assert!(ok, "{out}");
    let a: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(a["backend"], "other");
    let args_file = e.fake.path().join("othercli.args");
    for _ in 0..50 {
        if args_file.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let args = std::fs::read_to_string(&args_file).unwrap();
    assert!(args.contains("mcp_servers.rovibe.args=[\"mcp\"]"), "{args}");
    assert!(args.contains("Your task:\nfix the shop"), "{args}");
    let env = std::fs::read_to_string(e.fake.path().join("othercli.env")).unwrap();
    assert_eq!(env.trim(), "ROVIBE_GAME=boat-race");
    let (ok, out) = run(&["agent", "stop", a["name"].as_str().unwrap()]);
    assert!(ok, "{out}");
    let (ok, out) = run(&["agent", "start", "--game", "boat-race", "--cli", "nope"]);
    assert!(!ok && out.contains("unknown agent CLI"), "{out}");
}

#[test]
fn context_documents_reach_agents() {
    let e = Env::new();
    let src = tempfile::tempdir().unwrap();
    let gdd = src.path().join("GDD.md");
    std::fs::write(
        &gdd,
        "# Boat Race: game design\n\nThree laps, boats upgrade between races.",
    )
    .unwrap();
    let pitch = src.path().join("pitch.docx");
    std::fs::write(&pitch, b"PK").unwrap();

    // Nothing yet: `game docs` lists nothing, no briefing.
    assert_eq!(
        e.json(&["game", "docs", "boat-race"])["docs"],
        serde_json::json!([])
    );
    let v = e.json(&[
        "game",
        "docs",
        "boat-race",
        "--add",
        gdd.to_str().unwrap(),
        pitch.to_str().unwrap(),
    ]);
    let names: Vec<&str> = v["docs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["GDD.md", "pitch.docx"]);
    let folder = v["folder"].as_str().unwrap().to_string();
    assert!(folder.ends_with("Boat Race/docs"), "{folder}");
    assert!(gdd.exists(), "the original stays where it was");
    assert_eq!(
        e.json(&["game", "show", "boat-race"])["docs"][0]["name"],
        "GDD.md"
    );

    // An agent started now may read the folder, and is told about the documents.
    let a = e.json(&[
        "agent",
        "start",
        "--game",
        "boat-race",
        "--task",
        "Add laps",
    ]);
    let id = a["id"].as_i64().unwrap();
    let s: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(
            e.home
                .path()
                .join(format!("state/agents/{id}/settings.json")),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(
        s["permissions"]["additionalDirectories"][0],
        folder.as_str()
    );
    let out = e.hook(
        Some(id),
        serde_json::json!({"hook_event_name":"SessionStart","session_id":"s1","cwd":"/x","source":"startup"}),
    );
    let v: serde_json::Value = serde_json::from_str(&out).expect("SessionStart prints JSON");
    let ctx = v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(ctx.contains("Context documents of « Boat Race »"), "{ctx}");
    assert!(
        ctx.contains(&format!("{folder}/GDD.md")) && ctx.contains("Boat Race: game design"),
        "{ctx}"
    );
    assert!(
        ctx.contains("pitch.docx") && ctx.contains("convert it"),
        "{ctx}"
    );

    // Taken away: moved aside, no longer listed.
    let v = e.json(&["game", "docs", "boat-race", "--rm", "pitch.docx"]);
    assert_eq!(v["docs"].as_array().unwrap().len(), 1);
    assert!(Path::new(&folder).join(".rovibe-removed").is_dir());

    // At creation too.
    let g = e.json(&["game", "add", "Kart Race", "--doc", gdd.to_str().unwrap()]);
    assert_eq!(g["docs"][0]["name"], "GDD.md");
}

/// An employee given a task gets a mission; the session's briefing carries it; before a compaction the
/// session leaves its handover note, which the briefing after it (and a later session on the same
/// mission) reads.
#[test]
fn employee_missions_and_handover_notes() {
    let e = Env::new();
    let emp = e.json(&[
        "team",
        "hire",
        "Léa",
        "--expect",
        "Sois propre et explique tes choix.",
    ]);
    assert_eq!(emp["slug"], "lea", "{emp}");
    // A mission without an employee makes no sense.
    let (ok, _, _) = e.run(&["agent", "start", "--game", "boat-race", "--mission", "x"]);
    assert!(!ok);

    let a = e.json(&[
        "agent",
        "start",
        "--game",
        "boat-race",
        "--employee",
        "lea",
        "--task",
        "Ajoute une boutique de skins",
    ]);
    let mission = a["mission"].as_str().expect("a mission").to_string();
    assert!(
        mission.ends_with("ajoute-une-boutique-de-skins"),
        "{mission}"
    );
    let ms = e.json(&["team", "missions", "lea"]);
    assert_eq!(ms.as_array().unwrap().len(), 1, "{ms}");
    assert_eq!(ms[0]["state"], "open");
    let id = a["id"].as_i64().unwrap();
    let brief = e.hook(
        Some(id),
        serde_json::json!({"hook_event_name": "SessionStart", "session_id": "s-lea", "source": "startup"}),
    );
    assert!(brief.contains("Your mission"), "{brief}");
    assert!(brief.contains("Ajoute une boutique de skins"), "{brief}");
    assert!(!brief.contains("Handover note"), "{brief}");

    // Before the conversation is shortened: the handover note.
    let t = e.home.path().join("t.jsonl");
    std::fs::write(
        &t,
        [
            r#"{"type":"user","message":{"content":"Ajoute une boutique de skins"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Edit","input":{"file_path":"/w/src/Shop.luau"}}]}}"#,
            r#"{"type":"user","message":{"content":"Non, les prix en gemmes, pas en pièces"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Prix passés en gemmes ; reste l'écran d'achat."}]}}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    let out = e
        .cmd(&["agent", "hook", "--agent", &id.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .and_then(|mut c| {
            c.stdin.take().unwrap().write_all(
                serde_json::json!({"hook_event_name": "PreCompact", "session_id": "s-lea", "transcript_path": t})
                    .to_string()
                    .as_bytes(),
            )?;
            c.wait_with_output()
        })
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("When you summarise"));
    let ms = e.json(&["team", "missions", "lea"]);
    assert_eq!(ms[0]["has_relay"], true, "{ms}");
    let after = e.hook(
        Some(id),
        serde_json::json!({"hook_event_name": "SessionStart", "session_id": "s-lea", "source": "compact"}),
    );
    assert!(after.contains("Handover note"), "{after}");
    assert!(after.contains("les prix en gemmes"), "{after}");
    assert!(after.contains("reste l'écran d'achat"), "{after}");
    assert!(after.contains("/w/src/Shop.luau"), "{after}");

    // Later, a fresh session goes on with the same mission.
    let b = e.json(&[
        "agent",
        "start",
        "--game",
        "boat-race",
        "--employee",
        "lea",
        "--mission",
        &mission,
    ]);
    assert_eq!(b["mission"].as_str(), Some(mission.as_str()), "{b}");
    assert!(
        e.calls().contains("Go on with your mission"),
        "{}",
        e.calls()
    );
    assert_eq!(
        e.json(&["team", "missions", "lea"])
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // Talking to an employee without a task: a plain session, no mission.
    let c = e.json(&["agent", "start", "--game", "boat-race", "--employee", "lea"]);
    assert!(c["mission"].is_null(), "{c}");
    assert!(e.calls().contains("without a task yet"));
}

/// An employee who waits for an answer the user does not need to give: `team resolve` stops the session
/// (with `claude stop`), keeps the mission open and archives the conversation for the coffee break.
#[test]
fn a_waiting_conversation_is_resolved() {
    let e = Env::new();
    e.json(&["team", "hire", "Léa", "--expect", "Sois propre."]);
    let a = e.json(&[
        "agent",
        "start",
        "--game",
        "boat-race",
        "--employee",
        "lea",
        "--task",
        "Ajoute une boutique de skins",
    ]);
    let id = a["id"].as_i64().unwrap();
    let (name, mission) = (
        a["name"].as_str().unwrap().to_string(),
        a["mission"].as_str().unwrap().to_string(),
    );
    // Working: refused.
    let (ok, out, err) = e.run(&["team", "resolve", "lea"]);
    assert!(!ok && err.contains("is working"), "{out}{err}");
    let t = e.fake.path().join("s-lea.jsonl");
    std::fs::write(
        &t,
        [
            r#"{"type":"user","message":{"content":"Ajoute une boutique de skins"},"timestamp":"t1"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"La boutique est faite. Je fais aussi le menu ?"}]},"timestamp":"t2"}"#,
        ]
        .join("\n"),
    )
    .unwrap();
    e.hook(
        Some(id),
        serde_json::json!({"hook_event_name": "SessionStart", "session_id": "s-lea", "transcript_path": t, "source": "startup"}),
    );
    e.hook(
        Some(id),
        serde_json::json!({"hook_event_name": "Notification", "session_id": "s-lea", "transcript_path": t, "notification_type": "idle_prompt", "message": "Claude is waiting for your input"}),
    );
    assert_eq!(e.json(&["agent", "show", &name])["state"], "waiting");

    let r = e.json(&["team", "resolve", "lea"]);
    assert_eq!(r["agent"]["state"], "stopped", "{r}");
    let calls = std::fs::read_to_string(e.fake.path().join("calls.log")).unwrap();
    assert!(calls.contains(&format!("stop bg-{name}")), "{calls}");
    // The mission stays open; the conversation is in the archives, for the coffee break.
    let ms = e.json(&["team", "missions", "lea"]);
    assert_eq!(
        (ms[0]["id"].as_str(), ms[0]["state"].as_str()),
        (Some(mission.as_str()), Some("open")),
        "{ms}"
    );
    // Their coffee break starts at once (not due yet by the config) and reads the archived conversation.
    assert_eq!(r["coffee"], true, "{r}");
    let mut seen = String::new();
    for _ in 0..50 {
        seen = std::fs::read_to_string(e.fake.path().join("calls.log")).unwrap();
        if seen.lines().any(|l| l.starts_with("-p ")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let break_call = seen
        .split("\n--\n")
        .find(|c| c.starts_with("-p ") || c.contains("\n-p "))
        .unwrap_or("");
    assert!(
        break_call.contains("- archives/") && break_call.contains("s-lea"),
        "{seen}"
    );
    // Nothing waits any more.
    let (ok, _, err) = e.run(&["team", "resolve", "lea"]);
    assert!(!ok && err.contains("not waiting"), "{err}");
}

/// The report of a day of work: written once per day by the small model from the conversations, never by
/// copying an answer; the office shows who finished until the answer is seen.
#[test]
fn the_day_gets_one_report() {
    let e = Env::new();
    e.json(&["team", "hire", "Léa", "--expect", "Sois propre."]);
    let a = e.json(&[
        "agent",
        "start",
        "--game",
        "boat-race",
        "--employee",
        "lea",
        "--task",
        "Ajoute une boutique",
    ]);
    let id = a["id"].as_i64().unwrap();
    let t = e.fake.path().join("s-lea.jsonl");
    // An hour ago, as Claude Code writes it.
    let ago = |min: u64| {
        let out = Command::new("date")
            .args([
                "-u",
                "-d",
                &format!("{min} minutes ago"),
                "+%Y-%m-%dT%H:%M:%SZ",
            ])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let say = |role: &str, min: u64, text: &str| {
        let l =
            serde_json::json!({"type": role, "timestamp": ago(min), "message": {"content": text}});
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&t)
            .unwrap();
        writeln!(f, "{l}").unwrap();
    };
    say("user", 3, "Ajoute une boutique à 50 Robux");
    say("assistant", 2, "La boutique est faite.");
    for h in [
        serde_json::json!({"hook_event_name": "SessionStart", "session_id": "s-lea", "transcript_path": t, "source": "startup"}),
        serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": "s-lea", "transcript_path": t, "prompt": "ok"}),
    ] {
        e.hook(Some(id), h);
    }
    let unseen = e.home.path().join(format!("state/agents/{id}/unseen"));
    assert!(!unseen.exists());
    e.hook(
        Some(id),
        serde_json::json!({"hook_event_name": "Stop", "session_id": "s-lea", "transcript_path": t, "last_assistant_message": "La boutique est faite."}),
    );
    assert!(unseen.exists());
    let reports = || e.json(&["team", "reports", "lea"]);
    assert_eq!(
        reports(),
        serde_json::json!([]),
        "the answer is in the chat"
    );
    // Quiet for less than half an hour: nothing is due.
    assert_eq!(
        e.json(&["team", "pause-cafe", "--due"]),
        serde_json::json!([])
    );

    // The model fails: no report, and nothing is lost for the next try.
    let (ok, _, err) = e.run(&["team", "pause-cafe", "lea", "--report"]);
    assert!(!ok && err.contains("could not be written"), "{err}");
    assert_eq!(reports(), serde_json::json!([]));

    let md = e.fake.path().join("report.md");
    std::fs::write(
        &md,
        "# La boutique\n\nElle est en place.\n\n## Fait\n- 50 Robux\n",
    )
    .unwrap();
    let r = e.json(&["team", "pause-cafe", "lea", "--report"]);
    assert_eq!(r[0]["reports"].as_array().unwrap().len(), 1, "{r}");
    let asked = std::fs::read_to_string(e.fake.path().join("day.txt")).unwrap();
    assert!(
        asked.contains("USER:\nAjoute une boutique à 50 Robux") && asked.contains("LÉA:"),
        "{asked}"
    );
    let calls = e.calls();
    assert!(calls.contains("--model haiku") && calls.contains("You write the report"));
    let l = reports();
    assert_eq!(l.as_array().unwrap().len(), 1, "{l}");
    assert_eq!(l[0]["title"], "La boutique");
    assert_eq!(l[0]["about"][0], "Boat Race");
    assert_eq!(l[0]["read"], false);
    let file = l[0]["file"].as_str().unwrap().to_string();
    let text = e.json(&["team", "reports", "lea", &file]);
    assert!(text["text"].as_str().unwrap().contains("## Fait"), "{text}");
    assert_eq!(reports()[0]["read"], true);

    // Nothing new: the model is not asked again.
    std::fs::remove_file(e.fake.path().join("day.txt")).unwrap();
    let r = e.json(&["team", "pause-cafe", "lea", "--report"]);
    assert_eq!(r[0]["reports"], serde_json::json!([]));
    assert!(!e.fake.path().join("day.txt").exists());
}

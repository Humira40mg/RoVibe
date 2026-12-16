//! The asset reserve end to end, in a throw-away ROVIBE_HOME: an MCP tool's file captured by the
//! PostToolUse hook, the guard refusing that tool once it is known, the scan of a game's folders, and
//! the inventory's descriptions written by a fake `claude` (ROVIBE_CLAUDE).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::{Value, json};

fn rovibe(home: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
    c.env("ROVIBE_HOME", home)
        .env("ROVIBE_NO_TIMERS", "1")
        .env_remove("ROVIBE_AGENT_LABEL")
        .env_remove("ROVIBE_GAME")
        .args(args);
    c
}

fn run_json(home: &Path, args: &[&str]) -> Value {
    let mut a = args.to_vec();
    a.push("--json");
    let o = rovibe(home, &a).output().unwrap();
    assert!(
        o.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    serde_json::from_slice(&o.stdout).unwrap()
}

fn hook(home: &Path, args: &[&str], input: &Value) -> String {
    let mut c = rovibe(home, args)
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
    let o = c.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    String::from_utf8_lossy(&o.stdout).to_string()
}

/// A mono 16-bit WAV of `ms` milliseconds.
fn wav(path: &Path, ms: u32) {
    let rate = 8000u32;
    let n = rate * ms / 1000;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + n * 2).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(n * 2).to_le_bytes());
    for k in 0..n {
        let v = ((k as f32 / 6.0).sin() * 3000.0) as i16;
        b.extend_from_slice(&v.to_le_bytes());
    }
    std::fs::write(path, b).unwrap();
}

#[test]
fn capture_guard_scan_and_inventory() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let root = tempfile::tempdir().unwrap();
    run_json(h, &["env", "add", "main", root.path().to_str().unwrap()]);
    run_json(h, &["game", "add", "Harbor"]);
    let game = root.path().join("Harbor");
    let sfx = game.join("assets/sfx");
    std::fs::create_dir_all(&sfx).unwrap();

    // An MCP tool made a sound: the hook adds it and asks the agent to describe it.
    let f = sfx.join("cannon_fire.wav");
    wav(&f, 600);
    let tool = "mcp__mcpctl__sfx-gen__generate_sfx";
    let post = json!({
        "hook_event_name": "PostToolUse", "tool_name": tool, "cwd": game,
        "tool_input": {"prompt": "heavy cannon fire on a wooden ship"},
        "tool_response": [{"type": "text", "text": format!("Saved {}", f.display())}],
    });
    let out = hook(h, &["assets", "capture"], &post);
    let v: Value = serde_json::from_str(&out).unwrap();
    let ctx = v["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        ctx.contains("#1") && ctx.contains("assets_describe"),
        "{ctx}"
    );
    // Nothing new the second time: no output.
    assert_eq!(hook(h, &["assets", "capture"], &post), "");

    // The tool is watched now: a close request is refused, a different one goes through.
    let pre = |prompt: &str| json!({"hook_event_name": "PreToolUse", "tool_name": tool, "tool_input": {"prompt": prompt}});
    let out = hook(h, &["assets", "guard"], &pre("cannon fire wooden ship"));
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert_eq!(
        hook(h, &["assets", "guard"], &pre("gentle harp melody")),
        ""
    );
    let tools = run_json(h, &["assets", "tools"]);
    assert_eq!(tools[0]["tool"], tool);
    assert_eq!(tools[0]["kind"], "sfx");

    // The scan finds files nobody registered.
    std::fs::create_dir_all(game.join("assets/music")).unwrap();
    wav(&game.join("assets/music/sea_theme.wav"), 900);
    let dry = run_json(h, &["assets", "scan", "--dry-run"]);
    assert_eq!(dry["added"].as_array().unwrap().len(), 1, "{dry}");
    let r = run_json(h, &["assets", "scan", "--game", "harbor"]);
    assert_eq!(r["added"].as_array().unwrap().len(), 1, "{r}");

    // Describing by hand, then the inventory for what is left (a fake model answers).
    run_json(
        h,
        &[
            "assets",
            "edit",
            "1",
            "--description",
            "Heavy cannon shot",
            "--by",
            "agent",
            "--style",
            "Cartoon Pirate",
        ],
    );
    let fake = tempfile::tempdir().unwrap();
    let claude = fake.path().join("claude");
    std::fs::write(
        &claude,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$FAKE_DIR/args\"\n\
         echo '[{\"id\": 2, \"name\": \"Sea theme\", \"description\": \"Calm sea shanty loop.\", \
\"keywords\": \"mer, sea, shanty\", \"style\": \"cartoon-pirate\", \"mood\": \"calme\"}]'\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&claude, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The agent that made it gets a few minutes first: backdate the asset.
    let db = rusqlite::Connection::open(h.join("data/rovibe.db")).unwrap();
    db.execute("UPDATE asset SET created_at = created_at - 3600", [])
        .unwrap();
    drop(db);
    let o = rovibe(h, &["assets", "describe", "--json"])
        .env("ROVIBE_CLAUDE", &claude)
        .env("FAKE_DIR", fake.path())
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let r: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(r["described"], json!([2]), "{r}");
    let args = std::fs::read_to_string(fake.path().join("args")).unwrap();
    assert!(
        args.contains("haiku") && args.contains("cartoon-pirate (1)"),
        "{args}"
    );
    let a = run_json(h, &["assets", "get", "2"]);
    assert_eq!(a["name"], "Sea theme");
    assert_eq!(a["described_by"], "auto");
    assert_eq!(a["mood"], "calme");
    // Guessed descriptions wait to be read again; confirming takes them off that list.
    let review = run_json(h, &["assets", "search", "--to-review"]);
    assert_eq!(review.as_array().unwrap().len(), 1);
    run_json(h, &["assets", "edit", "2", "--confirm"]);
    assert!(
        run_json(h, &["assets", "search", "--to-review"])
            .as_array()
            .unwrap()
            .is_empty()
    );

    // Reuse.
    run_json(h, &["assets", "use", "2", "--game", "harbor"]);
    let s = run_json(h, &["assets", "stats"]);
    assert_eq!(s["reused"], 1);
    let styles = run_json(h, &["assets", "styles"]);
    assert_eq!(styles[0]["style"], "cartoon-pirate");
    assert_eq!(styles[0]["assets"], 2);
}

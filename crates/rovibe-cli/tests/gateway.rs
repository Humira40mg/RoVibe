//! `rovibe gateway` end to end, with a small generator MCP server written in Python (skipped when
//! python3 is missing): on-demand start, the `gpu` lock, the barrier, auto-registration, liberer_vram.
//! Also `rovibe assets guard` as Claude Code's PreToolUse hook.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{Value, json};

const FAKE_SERVER: &str = r#"
import json, os, sys, wave, struct, math, re
out = os.environ["FAKE_OUT"]
n = 0
def send(m):
    sys.stdout.write(json.dumps(m) + "\n"); sys.stdout.flush()
for line in sys.stdin:
    m = json.loads(line)
    if "id" not in m:
        continue
    meth, i = m.get("method"), m["id"]
    if meth == "initialize":
        send({"jsonrpc": "2.0", "id": i, "result": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
              "serverInfo": {"name": "fakegen", "version": "1"}, "instructions": "Fake generator."}})
    elif meth == "tools/list":
        send({"jsonrpc": "2.0", "id": i, "result": {"tools": [
            {"name": "make_sound", "description": "Makes a sound.", "inputSchema": {"type": "object",
             "properties": {"prompt": {"type": "string"}}, "required": ["prompt"]}},
            {"name": "echo", "description": "Echo.", "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}}}]}})
    elif meth == "tools/call":
        p = m["params"]; a = p.get("arguments", {})
        if p["name"] == "echo":
            send({"jsonrpc": "2.0", "id": i, "result": {"content": [{"type": "text", "text": a.get("text", "")}]}})
            continue
        if "force" in a or "justification" in a:
            send({"jsonrpc": "2.0", "id": i, "result": {"content": [{"type": "text", "text": "force leaked"}], "isError": True}})
            continue
        n += 1
        f = os.path.join(out, re.sub(r"\W+", "_", a["prompt"]) + "_%d.wav" % n)
        w = wave.open(f, "w"); w.setnchannels(1); w.setsampwidth(2); w.setframerate(8000)
        w.writeframes(b"".join(struct.pack("<h", int(3000 * math.sin(k * (n + 1) / 7.0))) for k in range(4000))); w.close()
        send({"jsonrpc": "2.0", "id": i, "result": {"content": [{"type": "text",
              "text": json.dumps({"files": [{"path": f}], "seed": 1234 + n})}]}})
"#;

fn rovibe(home: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_rovibe"));
    c.env("ROVIBE_HOME", home)
        .env("ROVIBE_NO_TIMERS", "1")
        .env_remove("ROVIBE_AGENT_LABEL")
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

struct Gateway {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: mpsc::Receiver<Value>,
    next: u64,
}

impl Gateway {
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        let id = self.next;
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        writeln!(self.stdin.as_mut().unwrap(), "{msg}").unwrap();
        loop {
            let m = self
                .rx
                .recv_timeout(Duration::from_secs(60))
                .expect("gateway answered");
            if m.get("id") == Some(&json!(id)) {
                return m;
            }
        }
    }

    fn notify(&mut self, method: &str) {
        writeln!(
            self.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc": "2.0", "method": method})
        )
        .unwrap();
    }

    fn call(&mut self, tool: &str, args: Value) -> Value {
        let r = self.request("tools/call", json!({"name": tool, "arguments": args}));
        r["result"].clone()
    }
}

fn text(result: &Value) -> String {
    result["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn gateway_barrier_registration_and_gpu_lock() {
    if Command::new("python3").arg("-V").output().is_err() {
        eprintln!("python3 missing: skipped");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let work = tempfile::tempdir().unwrap();
    let env = work.path().join("env");
    let out = work.path().join("out");
    let srv = work.path().join("fakegen");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::create_dir_all(&srv).unwrap();
    std::fs::write(srv.join("server.py"), FAKE_SERVER).unwrap();
    std::fs::write(
        srv.join("manifest.json"),
        json!({"name": "fakegen", "description": "fake", "command": "python3", "args": ["server.py"],
               "env": {"FAKE_OUT": out}, "vram_mb": 2000})
        .to_string(),
    )
    .unwrap();
    run_json(h, &["env", "add", "main", env.to_str().unwrap()]);
    let s = run_json(
        h,
        &[
            "mcp-servers",
            "add",
            srv.to_str().unwrap(),
            "--generators",
            "make_sound",
            "--kind",
            "sfx",
        ],
    );
    assert_eq!(s["gpu"], true);

    let mut child = rovibe(h, &["gateway"])
        .env("ROVIBE_GATEWAY_TICK_MS", "200")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&line) {
                let _ = tx.send(v);
            }
        }
    });
    let stdin = child.stdin.take();
    let mut g = Gateway {
        child,
        stdin,
        rx,
        next: 0,
    };

    let init = g.request("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}));
    assert_eq!(init["result"]["serverInfo"]["name"], "rovibe-gateway");
    g.notify("notifications/initialized");

    // Not started, not listed: only the meta tools.
    let tools = g.request("tools/list", json!({}));
    assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 5);

    // Calling a tool of a server that never ran starts it.
    assert_eq!(
        text(&g.call("fakegen__echo", json!({"text": "first"}))),
        "first"
    );
    let started = g.call("demarrer_mcp", json!({"name": "fakegen"}));
    assert!(text(&started).contains("fakegen__make_sound"), "{started}");
    let tools = g.request("tools/list", json!({}));
    let make = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "fakegen__make_sound")
        .unwrap()
        .clone();
    assert!(
        make["inputSchema"]["properties"]["force"].is_object(),
        "barrier adds force"
    );

    // The GPU-heavy server holds the gpu lock.
    let st = run_json(h, &["lock", "status"]);
    assert_eq!(st["locks"][0]["resource"], "gpu", "{st}");

    // A plain tool is relayed as is.
    assert_eq!(text(&g.call("fakegen__echo", json!({"text": "hi"}))), "hi");

    // First generation: nothing similar exists, the output is registered.
    let r = g.call(
        "fakegen__make_sound",
        json!({"prompt": "metal clang", "name": "boss_door_clang"}),
    );
    assert!(r.get("isError").is_none(), "{r}");
    assert!(text(&r).contains("registered as asset #1"), "{r}");
    let a = run_json(h, &["assets", "get", "1"]);
    assert_eq!(a["kind"], "sfx");
    assert_eq!(
        a["name"], "Boss door clang",
        "named after the `name` argument"
    );
    assert_eq!(
        a["origin_prompt"], "metal clang",
        "the prompt alone, not the name"
    );
    assert_eq!(a["origin_tool"], "fakegen__make_sound");
    assert_eq!(a["origin_seed"], "1235");
    assert!(a["file_path"].as_str().unwrap().contains("_library/sfx/"));

    // Same request again: the barrier answers with the existing asset.
    let r = g.call("fakegen__make_sound", json!({"prompt": "metal clang"}));
    assert_eq!(
        r["structuredContent"]["status"], "existing_assets_found",
        "{r}"
    );
    assert_eq!(r["structuredContent"]["candidates"][0]["id"], 1);

    // force needs a justification; with one, force/justification are not forwarded.
    let r = g.call(
        "fakegen__make_sound",
        json!({"prompt": "metal clang", "force": true}),
    );
    assert_eq!(r["isError"], true);
    let r = g.call(
        "fakegen__make_sound",
        json!({"prompt": "metal clang", "force": true, "justification": "need a heavier, lower clang for the boss door"}),
    );
    assert!(text(&r).contains("registered as asset #2"), "{r}");
    let a = run_json(h, &["assets", "get", "2"]);
    assert_eq!(
        a["recipe"]["justification"],
        "need a heavier, lower clang for the boss door"
    );

    // liberer_vram stops it and the gpu lock is released.
    let r = g.call("liberer_vram", json!({"scope": "mine"}));
    assert!(text(&r).contains("fakegen"), "{r}");
    let st = run_json(h, &["lock", "status"]);
    assert!(st["locks"].as_array().unwrap().is_empty(), "{st}");
    assert!(
        run_json(h, &["gateway", "status"])
            .as_array()
            .unwrap()
            .is_empty()
    );

    drop(g.stdin.take());
    let status = g.child.wait().unwrap();
    assert!(status.success());
}

#[test]
fn guard_hook_denies_when_similar_assets_exist() {
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let work = tempfile::tempdir().unwrap();
    run_json(
        h,
        &[
            "env",
            "add",
            "main",
            work.path().join("env").to_str().unwrap(),
        ],
    );
    let f = work.path().join("treasure_chest.obj");
    std::fs::write(&f, "v 0 0 0\n").unwrap();
    run_json(
        h,
        &[
            "assets",
            "import",
            f.to_str().unwrap(),
            "--description",
            "closed wooden treasure chest",
        ],
    );

    let guard = |input: Value| {
        let mut c = rovibe(h, &["assets", "guard"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        c.stdin
            .take()
            .unwrap()
            .write_all(input.to_string().as_bytes())
            .unwrap();
        let o = c.wait_with_output().unwrap();
        assert!(o.status.success());
        String::from_utf8_lossy(&o.stdout).to_string()
    };
    let hook = |prompt: &str| {
        json!({"hook_event_name": "PreToolUse", "tool_name": "mcp__blender__generate_3d",
               "tool_input": {"prompt": prompt}})
    };
    let out = guard(hook("wooden treasure chest"));
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
    assert!(
        v["hookSpecificOutput"]["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("#1")
    );
    assert_eq!(
        guard(hook("sci-fi laser rifle")),
        "",
        "nothing similar: no decision"
    );

    run_json(
        h,
        &[
            "assets",
            "override",
            "--tool",
            "generate_3d",
            "--justification",
            "the chest must be open for the ending",
        ],
    );
    assert_eq!(
        guard(hook("wooden treasure chest")),
        "",
        "the ticket lets one call through"
    );
    assert!(guard(hook("wooden treasure chest")).contains("deny"));
}

const TINY_SERVER: &str = r#"
# A FastMCP-shaped stub: answers initialize and tools/list.
import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("method") == "initialize":
        r = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "tiny", "version": "1"}}
    elif m.get("method") == "tools/list":
        r = {"tools": [{"name": "hello", "description": "Hi.", "inputSchema": {"type": "object"}}]}
    else:
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#;

/// Plan §3.5: a folder without manifest is detected, tested, then its manifest written and registered.
#[test]
fn add_server_from_a_folder() {
    if Command::new("python3").arg("-V").output().is_err() {
        eprintln!("python3 missing: skipped");
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let h = home.path();
    let work = tempfile::tempdir().unwrap();
    let srv = work.path().join("Tiny Tools");
    std::fs::create_dir_all(&srv).unwrap();
    std::fs::write(
        srv.join("server.py"),
        TINY_SERVER.replace("FastMCP-shaped", "FastMCP"),
    )
    .unwrap();
    let folder = srv.to_str().unwrap();

    // Without a manifest, add refuses unless asked to write the detected one.
    let o = rovibe(h, &["mcp-servers", "add", folder]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("--detect"));
    assert!(!srv.join("manifest.json").exists());

    let d = run_json(h, &["mcp-servers", "detect", folder]);
    assert_eq!(d["kind"], "python");
    assert_eq!(d["manifest"]["name"], "tiny-tools");
    assert_eq!(d["manifest"]["args"], json!(["server.py"]));
    assert!(!srv.join("manifest.json").exists(), "detect writes nothing");

    let s = run_json(h, &["mcp-servers", "add", folder, "--detect", "--test"]);
    assert_eq!(s["name"], "tiny-tools");
    assert_eq!(s["manifest_written"], true);
    assert_eq!(s["test"]["tools"][0]["name"], "hello");
    assert!(srv.join("manifest.json").exists());
    // The tools are cached: the gateway lists them without starting the server.
    let cache = h.join("state/gateway-cache/tiny-tools.json");
    let cached: Value = serde_json::from_str(&std::fs::read_to_string(&cache).unwrap()).unwrap();
    assert_eq!(cached["tools"][0]["name"], "hello");

    let t = run_json(h, &["mcp-servers", "test", "tiny-tools"]);
    assert_eq!(t["server"], "tiny 1");

    // A server that dies: the test fails with its stderr, and nothing is registered.
    let bad = work.path().join("bad");
    std::fs::create_dir_all(&bad).unwrap();
    std::fs::write(
        bad.join("server.py"),
        "# FastMCP\nimport sys\nprint('weights missing', file=sys.stderr)\nsys.exit(2)\n",
    )
    .unwrap();
    let o = rovibe(
        h,
        &[
            "mcp-servers",
            "add",
            bad.to_str().unwrap(),
            "--detect",
            "--test",
        ],
    )
    .output()
    .unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("weights missing"));
    assert!(!bad.join("manifest.json").exists());
    let list = run_json(h, &["mcp-servers", "list"]);
    assert_eq!(list.as_array().unwrap().len(), 1);

    // Removing only unregisters.
    run_json(h, &["mcp-servers", "remove", "tiny-tools"]);
    assert!(srv.join("manifest.json").exists() && srv.join("server.py").exists());
}

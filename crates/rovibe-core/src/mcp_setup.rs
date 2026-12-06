//! Adding an MCP server from a folder (plan §3.5): detect the project type and pre-fill a manifest, test
//! the server once (`initialize` + `tools/list`), write the manifest. Also the bits of the gateway the window
//! shows: tool cache, logs, GPU memory, stopping one running instance.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::Context;
use rusqlite::Connection;
use serde::Serialize;
use serde_json::{Value, json};

use crate::paths::Paths;
use crate::procs::ProcId;
use crate::servers::{Instance, Manifest, mark_stopped};
use crate::util::{expand_tilde, slugify};

/// MCP protocol version RoVibe speaks to the servers it starts.
pub const PROTOCOL: &str = "2025-06-18";
/// How long a test may take (plan §3.5).
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

// ------------------------------------------------------------------ detection

/// What [`detect`] found in a folder.
#[derive(Debug, Clone, Serialize)]
pub struct Detected {
    /// `manifest` (an existing `manifest.json`), `python`, `node`, `rust` or `unknown`.
    pub kind: &'static str,
    /// Pre-filled manifest to review. For `unknown`, only the name is filled.
    pub manifest: Manifest,
    /// What was found and what to check, in plain words.
    pub notes: Vec<String>,
}

fn read(p: &Path) -> Option<String> {
    std::fs::read_to_string(p).ok()
}

fn exists_note(folder: &Path, rel: &str, what: &str, notes: &mut Vec<String>) {
    if !folder.join(rel).exists() {
        notes.push(format!("{rel} does not exist yet: {what}"));
    }
}

/// True when a Python requirement string names the `mcp` package (`mcp`, `mcp[cli]>=1.2`, `fastmcp`…).
fn is_mcp_requirement(req: &str) -> bool {
    let name: String = req
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_' || *c == '.')
        .collect::<String>()
        .to_ascii_lowercase();
    name == "mcp" || name == "fastmcp"
}

fn python(folder: &Path, notes: &mut Vec<String>) -> Option<Manifest> {
    let venv_python = ".venv/bin/python";
    let mut name = None;
    let mut description = String::new();
    if let Some(text) = read(&folder.join("pyproject.toml")) {
        let t: toml::Value = toml::from_str(&text).ok()?;
        let project = t.get("project");
        let deps: Vec<&str> = project
            .and_then(|p| p.get("dependencies"))
            .and_then(|d| d.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str()).collect())
            .unwrap_or_default();
        if deps.iter().any(|d| is_mcp_requirement(d)) {
            name = project
                .and_then(|p| p.get("name"))
                .and_then(|n| n.as_str())
                .map(String::from);
            description = project
                .and_then(|p| p.get("description"))
                .and_then(|n| n.as_str())
                .unwrap_or_default()
                .to_string();
            let script = project
                .and_then(|p| p.get("scripts"))
                .and_then(|s| s.as_table())
                .and_then(|s| s.keys().next().cloned());
            if let Some(script) = script {
                let cmd = format!(".venv/bin/{script}");
                notes.push(format!(
                    "Python project with the mcp package; entry point « {script} » (pyproject.toml)"
                ));
                exists_note(
                    folder,
                    &cmd,
                    "create the virtual environment and install the project (uv sync, or python -m venv .venv && .venv/bin/pip install -e .)",
                    notes,
                );
                return Some(Manifest {
                    name: slugify(name.as_deref().unwrap_or_default()),
                    description,
                    command: cmd,
                    args: vec![],
                    env: Default::default(),
                    vram_mb: None,
                });
            }
        }
    }
    for file in ["server.py", "main.py", "app.py"] {
        let Some(src) = read(&folder.join(file)) else {
            continue;
        };
        if !src.contains("FastMCP") {
            continue;
        }
        notes.push(format!("Python server using FastMCP in {file}"));
        let command = if folder.join(venv_python).exists() {
            venv_python.to_string()
        } else {
            notes.push(
                ".venv/bin/python not found: the system python3 is used; it needs the mcp package"
                    .into(),
            );
            "python3".to_string()
        };
        return Some(Manifest {
            name: slugify(name.as_deref().unwrap_or_default()),
            description,
            command,
            args: vec![file.to_string()],
            env: Default::default(),
            vram_mb: None,
        });
    }
    None
}

fn node(folder: &Path, notes: &mut Vec<String>) -> Option<Manifest> {
    let v: Value = serde_json::from_str(&read(&folder.join("package.json"))?).ok()?;
    let uses_sdk = ["dependencies", "devDependencies"]
        .iter()
        .any(|k| v[k].get("@modelcontextprotocol/sdk").is_some());
    if !uses_sdk {
        return None;
    }
    let entry = match &v["bin"] {
        Value::String(s) => Some(s.clone()),
        Value::Object(o) => o.values().find_map(|x| x.as_str().map(String::from)),
        _ => None,
    }
    .or_else(|| v["main"].as_str().map(String::from))?;
    let entry = entry.trim_start_matches("./").to_string();
    notes.push(format!(
        "Node project with @modelcontextprotocol/sdk; entry {entry}"
    ));
    exists_note(
        folder,
        &entry,
        "build the project first (npm install && npm run build)",
        notes,
    );
    let name = v["name"].as_str().unwrap_or_default();
    Some(Manifest {
        name: slugify(name.rsplit('/').next().unwrap_or(name)),
        description: v["description"].as_str().unwrap_or_default().to_string(),
        command: "node".into(),
        args: vec![entry],
        env: Default::default(),
        vram_mb: None,
    })
}

/// The `target` folder of a crate: the workspace root's when the crate is a workspace member.
fn cargo_target(folder: &Path) -> PathBuf {
    let mut dir = folder.parent();
    while let Some(d) = dir {
        if let Some(t) =
            read(&d.join("Cargo.toml")).and_then(|t| toml::from_str::<toml::Value>(&t).ok())
            && t.get("workspace").is_some()
        {
            return d.join("target");
        }
        dir = d.parent();
    }
    folder.join("target")
}

fn rust(folder: &Path, notes: &mut Vec<String>) -> Option<Manifest> {
    let t: toml::Value = toml::from_str(&read(&folder.join("Cargo.toml"))?).ok()?;
    t.get("dependencies").and_then(|d| d.get("rmcp"))?;
    let package = t.get("package");
    let pname = package
        .and_then(|p| p.get("name"))
        .and_then(|n| n.as_str())
        .unwrap_or_default();
    // The binary: the first [[bin]], or the package itself when it has src/main.rs. A library has none.
    let bin = t
        .get("bin")
        .and_then(|b| b.as_array())
        .and_then(|a| a.first())
        .and_then(|b| b.get("name"))
        .and_then(|n| n.as_str())
        .or_else(|| folder.join("src/main.rs").is_file().then_some(pname))
        .filter(|b| !b.is_empty());
    let Some(bin) = bin else {
        notes.push(
            "Rust crate using rmcp, but it builds no binary (a library): fill in the command"
                .into(),
        );
        return None;
    };
    let target = cargo_target(folder);
    let cmd = if target == folder.join("target") {
        format!("target/release/{bin}")
    } else {
        target.join("release").join(bin).display().to_string()
    };
    notes.push(format!("Rust project using rmcp; binary « {bin} »"));
    if !Path::new(&cmd).is_absolute() {
        exists_note(
            folder,
            &cmd,
            "build it first (cargo build --release)",
            notes,
        );
    } else if !Path::new(&cmd).exists() {
        notes.push(format!(
            "{cmd} does not exist yet: build it first (cargo build --release)"
        ));
    }
    Some(Manifest {
        name: slugify(pname),
        description: package
            .and_then(|p| p.get("description"))
            .and_then(|n| n.as_str())
            .unwrap_or_default()
            .to_string(),
        command: cmd,
        args: vec![],
        env: Default::default(),
        vram_mb: None,
    })
}

/// Looks at a folder: an existing `manifest.json` wins; otherwise a Python, Node or Rust MCP project is
/// recognised and a manifest pre-filled. Nothing is written.
pub fn detect(folder: &Path) -> anyhow::Result<Detected> {
    if !folder.is_dir() {
        anyhow::bail!("{} is not a folder", folder.display());
    }
    let fallback_name = slugify(
        &folder
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    );
    if folder.join("manifest.json").exists() {
        let m = Manifest::load(folder)?;
        return Ok(Detected {
            kind: "manifest",
            notes: vec!["manifest.json found".into()],
            manifest: m,
        });
    }
    let mut notes = vec![];
    let found = python(folder, &mut notes)
        .map(|m| ("python", m))
        .or_else(|| node(folder, &mut notes).map(|m| ("node", m)))
        .or_else(|| rust(folder, &mut notes).map(|m| ("rust", m)));
    Ok(match found {
        Some((kind, mut m)) => {
            if m.name.is_empty() {
                m.name = fallback_name;
            }
            Detected {
                kind,
                manifest: m,
                notes,
            }
        }
        None => Detected {
            kind: "unknown",
            manifest: Manifest {
                name: fallback_name,
                description: String::new(),
                command: String::new(),
                args: vec![],
                env: Default::default(),
                vram_mb: None,
            },
            notes: {
                notes.push(
                    "No manifest.json and no known MCP project (Python with mcp, Node with \
                     @modelcontextprotocol/sdk, Rust with rmcp): fill in the command."
                        .into(),
                );
                notes
            },
        },
    })
}

/// Writes `manifest.json` into the folder (pretty-printed).
pub fn write_manifest(folder: &Path, m: &Manifest) -> anyhow::Result<PathBuf> {
    if m.name.trim().is_empty() || m.command.trim().is_empty() {
        anyhow::bail!("the manifest needs a name and a command");
    }
    let f = folder.join("manifest.json");
    let mut text = serde_json::to_string_pretty(m)?;
    text.push('\n');
    crate::util::write_atomic(&f, text.as_bytes())
        .with_context(|| format!("writing {}", f.display()))?;
    Ok(f)
}

// ------------------------------------------------------------------ test run

/// What a test run returned.
#[derive(Debug, Clone, Serialize)]
pub struct Probe {
    /// `serverInfo` name and version.
    pub server: String,
    pub tools: Vec<Value>,
    pub instructions: Option<String>,
    pub elapsed_ms: u64,
}

impl Probe {
    pub fn tool_names(&self) -> Vec<String> {
        self.tools
            .iter()
            .filter_map(|t| t["name"].as_str().map(String::from))
            .collect()
    }
}

/// A failed test: the reason and what the server wrote on stderr.
#[derive(Debug, Clone, Serialize)]
pub struct ProbeError {
    pub message: String,
    pub stderr: String,
}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)?;
        let tail: Vec<&str> = self.stderr.lines().rev().take(15).collect();
        if !tail.is_empty() {
            write!(f, "\n--- stderr (end) ---")?;
            for l in tail.into_iter().rev() {
                write!(f, "\n{l}")?;
            }
        }
        Ok(())
    }
}

impl std::error::Error for ProbeError {}

/// Starts the server once, runs `initialize` then `tools/list` (all pages) within `timeout`, and stops
/// it (with everything it started).
pub fn probe(folder: &Path, m: &Manifest, timeout: Duration) -> Result<Probe, ProbeError> {
    let started = Instant::now();
    let fail = |message: String| ProbeError {
        message,
        stderr: String::new(),
    };
    if m.command.trim().is_empty() {
        return Err(fail("the manifest has no command".into()));
    }
    let program = m.program(folder);
    let mut cmd = Command::new(&program);
    cmd.args(&m.args)
        .current_dir(folder)
        .env("ROVIBE_GATEWAY", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in &m.env {
        if v.starts_with("~/") {
            cmd.env(k, expand_tilde(v));
        } else {
            cmd.env(k, v);
        }
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| fail(format!("cannot start {}: {e}", program.display())))?;
    let pid = child.id();

    let stderr = Arc::new(Mutex::new(String::new()));
    if let Some(mut err) = child.stderr.take() {
        let buf = stderr.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = err.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut b = buf.lock().unwrap();
                b.push_str(&String::from_utf8_lossy(&chunk[..n]));
                if b.len() > 32 * 1024 {
                    let cut = b.len() - 16 * 1024;
                    let cut = (cut..b.len()).find(|i| b.is_char_boundary(*i)).unwrap_or(0);
                    b.drain(..cut);
                }
            }
        });
    }
    let (tx, rx) = mpsc::channel::<Value>();
    if let Some(out) = child.stdout.take() {
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines() {
                let Ok(line) = line else { break };
                if let Ok(v) = serde_json::from_str::<Value>(&line)
                    && tx.send(v).is_err()
                {
                    break;
                }
            }
        });
    }
    let mut stdin = child.stdin.take();
    let deadline = started + timeout;

    let mut send = |msg: Value| -> Result<(), String> {
        let s = stdin.as_mut().ok_or("stdin closed")?;
        let mut line = msg.to_string();
        line.push('\n');
        s.write_all(line.as_bytes())
            .and_then(|_| s.flush())
            .map_err(|e| format!("cannot write to the server: {e}"))
    };
    let call = |send: &mut dyn FnMut(Value) -> Result<(), String>,
                id: u64,
                method: &str,
                params: Value|
     -> Result<Value, String> {
        send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(format!(
                    "no answer to {method} within {} s",
                    timeout.as_secs()
                ));
            }
            match rx.recv_timeout(left) {
                Ok(msg) => {
                    if msg.get("method").is_some() {
                        // A request or notification from the server: answer pings, ignore the rest.
                        if msg["method"] == "ping"
                            && let Some(rid) = msg.get("id")
                        {
                            send(json!({"jsonrpc": "2.0", "id": rid, "result": {}}))?;
                        }
                        continue;
                    }
                    if msg["id"].as_u64() != Some(id) {
                        continue;
                    }
                    if let Some(e) = msg.get("error") {
                        return Err(format!(
                            "{method} failed: {}",
                            e["message"].as_str().unwrap_or("error")
                        ));
                    }
                    return Ok(msg["result"].clone());
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(format!("the server exited before answering {method}"));
                }
            }
        }
    };

    let result = (|| -> Result<Probe, String> {
        let init = call(
            &mut send,
            1,
            "initialize",
            json!({
                "protocolVersion": PROTOCOL,
                "capabilities": {},
                "clientInfo": {"name": "rovibe-test", "version": env!("CARGO_PKG_VERSION")}
            }),
        )?;
        send(json!({"jsonrpc": "2.0", "method": "notifications/initialized"}))?;
        let mut tools = vec![];
        let mut cursor: Option<Value> = None;
        for id in 2..22 {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let r = call(&mut send, id, "tools/list", params)?;
            if let Some(t) = r["tools"].as_array() {
                tools.extend(t.iter().cloned());
            }
            cursor = r.get("nextCursor").filter(|c| !c.is_null()).cloned();
            if cursor.is_none() {
                break;
            }
        }
        let info = &init["serverInfo"];
        Ok(Probe {
            server: format!(
                "{} {}",
                info["name"].as_str().unwrap_or("?"),
                info["version"].as_str().unwrap_or("")
            )
            .trim()
            .to_string(),
            tools,
            instructions: init["instructions"].as_str().map(String::from),
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    })();

    // Stop it: close stdin (most stdio servers exit), then terminate what is left of its tree.
    drop(stdin);
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end && matches!(child.try_wait(), Ok(None)) {
        std::thread::sleep(Duration::from_millis(50));
    }
    if matches!(child.try_wait(), Ok(None)) {
        let mut pids = crate::procs::tree(pid);
        if !pids.contains(&pid) {
            pids.push(pid);
        }
        crate::procs::terminate(&pids, Duration::from_secs(3));
    }
    let _ = child.wait();
    // Let the stderr reader drain what the process wrote last.
    std::thread::sleep(Duration::from_millis(50));
    result.map_err(|message| ProbeError {
        message,
        stderr: stderr.lock().unwrap().clone(),
    })
}

// ------------------------------------------------------------------ gateway state the window shows

/// Tool list cached by the gateway (so listing needs nothing running).
pub fn cache_file(paths: &Paths, server: &str) -> PathBuf {
    paths
        .state_dir
        .join("gateway-cache")
        .join(format!("{}.json", slugify(server)))
}

pub fn read_cache(paths: &Paths, server: &str) -> Option<Value> {
    std::fs::read_to_string(cache_file(paths, server))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

/// Cached tools of a server, if it was ever started (by the gateway or a test).
pub fn cached_tools(paths: &Paths, server: &str) -> Option<Vec<Value>> {
    read_cache(paths, server).and_then(|v| v["tools"].as_array().cloned())
}

pub fn write_cache(paths: &Paths, server: &str, tools: &[Value], instructions: Option<&str>) {
    let v = json!({ "tools": tools, "instructions": instructions });
    let f = cache_file(paths, server);
    let _ = std::fs::create_dir_all(f.parent().unwrap());
    let _ = crate::util::write_atomic(&f, v.to_string().as_bytes());
}

/// A server's stderr log.
pub fn log_file(paths: &Paths, server: &str) -> PathBuf {
    paths.logs_dir().join(format!("{}.log", slugify(server)))
}

/// The last `lines` lines of a log (reads at most its last 64 KB).
pub fn tail(f: &Path, lines: usize) -> Result<String, String> {
    use std::io::Seek;
    let mut file = std::fs::File::open(f).map_err(|_| format!("no log yet ({})", f.display()))?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(std::io::SeekFrom::Start(len.saturating_sub(64 * 1024)));
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let all: Vec<&str> = text.lines().collect();
    Ok(all[all.len().saturating_sub(lines)..].join("\n"))
}

/// Free and total GPU memory from `nvidia-smi`, when there is one.
pub fn gpu_memory() -> Value {
    let Some(smi) = crate::util::find_program("nvidia-smi") else {
        return json!("no nvidia-smi");
    };
    let out = Command::new(smi)
        .args([
            "--query-gpu=memory.total,memory.used",
            "--format=csv,noheader,nounits",
        ])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let s = String::from_utf8_lossy(&o.stdout);
            let mut it = s
                .lines()
                .next()
                .unwrap_or("")
                .split(',')
                .map(|x| x.trim().parse::<f64>().ok());
            match (it.next().flatten(), it.next().flatten()) {
                (Some(total), Some(used)) => json!({
                    "free_gb": ((total - used) / 102.4).round() / 10.0,
                    "total_gb": (total / 102.4).round() / 10.0,
                }),
                _ => json!("unreadable nvidia-smi output"),
            }
        }
        _ => json!("nvidia-smi failed"),
    }
}

/// Stops one running server process (and what it started). The gateway that owns it notices and
/// restarts it on the next call.
pub fn stop_instance(conn: &Connection, i: &Instance, now: i64) -> anyhow::Result<()> {
    if (ProcId {
        pid: i.pid,
        starttime: i.starttime,
    })
    .is_alive()
    {
        let mut pids = crate::procs::tree(i.pid);
        if !pids.contains(&i.pid) {
            pids.push(i.pid);
        }
        crate::procs::terminate(&pids, Duration::from_secs(5));
    }
    mark_stopped(conn, i.id, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_projects() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("py");
        std::fs::create_dir(&p).unwrap();
        std::fs::write(
            p.join("pyproject.toml"),
            "[project]\nname = \"Voice Gen\"\ndescription = \"Voices\"\ndependencies = [\"mcp[cli]>=1.2\", \"torch\"]\n[project.scripts]\nvoice-gen = \"voice:main\"\n",
        )
        .unwrap();
        let r = detect(&p).unwrap();
        assert_eq!(r.kind, "python");
        assert_eq!(r.manifest.name, "voice-gen");
        assert_eq!(r.manifest.command, ".venv/bin/voice-gen");
        assert!(r.notes.iter().any(|n| n.contains("does not exist yet")));

        let f = d.path().join("fast");
        std::fs::create_dir(&f).unwrap();
        std::fs::write(
            f.join("server.py"),
            "from mcp.server.fastmcp import FastMCP\n",
        )
        .unwrap();
        let r = detect(&f).unwrap();
        assert_eq!((r.kind, r.manifest.command.as_str()), ("python", "python3"));
        assert_eq!(r.manifest.args, vec!["server.py"]);
        assert_eq!(r.manifest.name, "fast");

        let n = d.path().join("node");
        std::fs::create_dir(&n).unwrap();
        std::fs::write(
            n.join("package.json"),
            r#"{"name":"@me/img-tool","bin":{"img":"./dist/index.js"},"dependencies":{"@modelcontextprotocol/sdk":"^1"}}"#,
        )
        .unwrap();
        let r = detect(&n).unwrap();
        assert_eq!(r.kind, "node");
        assert_eq!(r.manifest.name, "img-tool");
        assert_eq!(r.manifest.args, vec!["dist/index.js"]);

        let c = d.path().join("rs");
        std::fs::create_dir(&c).unwrap();
        std::fs::write(
            c.join("Cargo.toml"),
            "[package]\nname = \"mesh-gen\"\n[dependencies]\nrmcp = \"0.8\"\n",
        )
        .unwrap();
        // A library: no binary to run.
        assert_eq!(detect(&c).unwrap().kind, "unknown");
        std::fs::create_dir_all(c.join("src")).unwrap();
        std::fs::write(c.join("src/main.rs"), "fn main() {}\n").unwrap();
        let r = detect(&c).unwrap();
        assert_eq!(
            (r.kind, r.manifest.command.as_str()),
            ("rust", "target/release/mesh-gen")
        );
        // A workspace member builds into the workspace's target folder.
        let ws = d.path().join("ws");
        let member = ws.join("crates/tool");
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(
            ws.join("Cargo.toml"),
            "[workspace]\nmembers = [\"crates/tool\"]\n",
        )
        .unwrap();
        std::fs::write(
            member.join("Cargo.toml"),
            "[package]\nname = \"tool\"\n[dependencies]\nrmcp = \"0.8\"\n[[bin]]\nname = \"tool-mcp\"\npath = \"src/main.rs\"\n",
        )
        .unwrap();
        let r = detect(&member).unwrap();
        assert_eq!(
            r.manifest.command,
            ws.join("target/release/tool-mcp").display().to_string()
        );

        let u = d.path().join("Other Thing");
        std::fs::create_dir(&u).unwrap();
        std::fs::write(
            u.join("pyproject.toml"),
            "[project]\nname=\"x\"\ndependencies=[\"mcpx\"]\n",
        )
        .unwrap();
        let r = detect(&u).unwrap();
        assert_eq!(r.kind, "unknown");
        assert_eq!(r.manifest.name, "other-thing");
        assert!(r.manifest.command.is_empty());

        // An existing manifest wins, and write_manifest round-trips.
        let mut m = r.manifest.clone();
        m.command = "python3".into();
        write_manifest(&u, &m).unwrap();
        let r = detect(&u).unwrap();
        assert_eq!(r.kind, "manifest");
        assert_eq!(r.manifest, m);
    }

    #[test]
    fn probe_lists_tools_and_reports_failures() {
        if crate::util::find_program("python3").is_none() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("srv.py"),
            r#"import json, sys
for line in sys.stdin:
    m = json.loads(line)
    if m.get("method") == "initialize":
        r = {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}}, "serverInfo": {"name": "tiny", "version": "1.0"}}
    elif m.get("method") == "tools/list":
        r = {"tools": [{"name": "hello", "description": "Says hello", "inputSchema": {"type": "object"}}]}
    else:
        continue
    print(json.dumps({"jsonrpc": "2.0", "id": m["id"], "result": r}), flush=True)
"#,
        )
        .unwrap();
        let m = Manifest {
            name: "tiny".into(),
            description: String::new(),
            command: "python3".into(),
            args: vec!["srv.py".into()],
            env: Default::default(),
            vram_mb: None,
        };
        let p = probe(d.path(), &m, Duration::from_secs(10)).unwrap();
        assert_eq!(p.server, "tiny 1.0");
        assert_eq!(p.tool_names(), vec!["hello"]);

        std::fs::write(
            d.path().join("bad.py"),
            "import sys\nprint('model weights missing', file=sys.stderr)\nsys.exit(3)\n",
        )
        .unwrap();
        let bad = Manifest {
            args: vec!["bad.py".into()],
            ..m.clone()
        };
        let e = probe(d.path(), &bad, Duration::from_secs(10)).unwrap_err();
        assert!(e.message.contains("exited"), "{e}");
        assert!(e.stderr.contains("model weights missing"), "{e:?}");

        let silent = Manifest {
            command: "sleep".into(),
            args: vec!["30".into()],
            ..m
        };
        let t = Instant::now();
        let e = probe(d.path(), &silent, Duration::from_secs(1)).unwrap_err();
        assert!(e.message.contains("within 1 s"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(6));
    }
}

//! `rovibe gateway` (plan §6.4): one MCP connection (stdio, raw JSON-RPC) that serves the tools of the
//! MCP servers registered in RoVibe, as `<server>__<tool>`. Servers start on first use and stop after
//! being idle; their tool lists are cached so nothing has to run to list them.
//!
//! On top of a plain proxy:
//! - GPU-heavy servers take the shared `gpu` lock while they run (renewed, released when they stop),
//!   and every instance is recorded in the database so `liberer_vram` can stop them from any session;
//! - generator tools go through the anti-regeneration barrier (plan §6.3): the library is searched
//!   first, close assets are returned instead of generating unless `force` and a `justification` are
//!   given, and the files a generation produced are registered in the library.
//!
//! This is separate from any other MCP gateway on the machine: RoVibe never edits other tools' config.

use std::collections::{BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use rovibe_core::assets::{self, Class, Imported, NewAsset};
use rovibe_core::locks::{self, Acquire, Holder, Resource};
use rovibe_core::procs::{self, ProcId};
use rovibe_core::servers::{self, Server};
use rovibe_core::util::{display_path, expand_tilde, now};
use rovibe_core::{Ctx, Paths, journal};
use serde_json::{Map, Value, json};

use crate::ops;

pub const SELF_NAME: &str = "rovibe-gateway";
const DOWNSTREAM_PROTO: &str = "2025-06-18";
const HANDSHAKE: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
/// Claude shows tools as `mcp__rovibe-gateway__<name>`, at most 64 characters.
const MAX_NAME: usize = 64 - "mcp__rovibe-gateway__".len();
const INIT_TIMEOUT: Duration = Duration::from_secs(120);
const META: [&str; 5] = [
    "lister_mcp",
    "demarrer_mcp",
    "arreter_mcp",
    "logs_mcp",
    "liberer_vram",
];

fn log(msg: impl AsRef<str>) {
    eprintln!("[rovibe-gateway] {}", msg.as_ref());
}

/// `<server>__<tool>`, cleaned, shortened with a hash suffix when too long.
pub fn exposed_name(server: &str, tool: &str) -> String {
    let raw = format!("{server}__{tool}");
    let clean: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.len() <= MAX_NAME {
        return clean;
    }
    let h = raw.bytes().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x100000001b3)
    });
    format!("{}_{:04x}", &clean[..MAX_NAME - 5], h & 0xffff)
}

fn text_result(v: Result<Value, String>) -> Value {
    match v {
        Ok(Value::String(s)) => json!({ "content": [{ "type": "text", "text": s }] }),
        Ok(v) => {
            json!({ "content": [{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }] })
        }
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    }
}

// ------------------------------------------------------------------ a downstream server

enum Waiter {
    Client(Value),
    Internal(mpsc::Sender<Value>),
}

struct Child {
    server: Server,
    stdin: Mutex<Option<ChildStdin>>,
    proc_: Mutex<std::process::Child>,
    pending: Mutex<HashMap<u64, Waiter>>,
    next: AtomicU64,
    alive: AtomicBool,
    last_used: Mutex<Instant>,
    tools: Mutex<Vec<Value>>,
    instructions: Mutex<Option<String>>,
    instance_id: i64,
}

impl Child {
    fn name(&self) -> &str {
        &self.server.name
    }

    fn send(&self, msg: &Value) -> Result<(), String> {
        let mut g = self.stdin.lock().unwrap();
        let s = g
            .as_mut()
            .ok_or_else(|| format!("{} is stopped", self.name()))?;
        let mut line = msg.to_string();
        line.push('\n');
        s.write_all(line.as_bytes())
            .and_then(|_| s.flush())
            .map_err(|e| format!("cannot write to {}: {e}", self.name()))
    }

    fn request(&self, method: &str, params: Value, waiter: Waiter) -> Result<u64, String> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        self.pending.lock().unwrap().insert(id, waiter);
        let r =
            self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        if r.is_err() {
            self.pending.lock().unwrap().remove(&id);
        }
        r.map(|_| id)
    }

    fn wait(
        &self,
        id: u64,
        rx: mpsc::Receiver<Value>,
        method: &str,
        timeout: Duration,
    ) -> Result<Value, String> {
        match rx.recv_timeout(timeout) {
            Ok(msg) => match msg.get("error") {
                Some(e) => Err(format!(
                    "{}: {}",
                    self.name(),
                    e.get("message").and_then(Value::as_str).unwrap_or("error")
                )),
                None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
            },
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                Err(format!(
                    "{} did not answer {method} (stopped, or more than {} s)",
                    self.name(),
                    timeout.as_secs()
                ))
            }
        }
    }

    fn call(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let (tx, rx) = mpsc::channel();
        let id = self.request(method, params, Waiter::Internal(tx))?;
        self.wait(id, rx, method, timeout)
    }

    fn touch(&self) {
        *self.last_used.lock().unwrap() = Instant::now();
    }

    /// Closes stdin (the stdio convention for "stop"), waits 3 s, then kills.
    fn stop(&self) {
        self.stdin.lock().unwrap().take();
        let mut p = self.proc_.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = p.try_wait() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if !matches!(p.try_wait(), Ok(Some(_))) {
            let _ = p.kill();
            let _ = p.wait();
        }
        self.alive.store(false, Ordering::SeqCst);
    }
}

// ------------------------------------------------------------------ the gateway

struct Gpu {
    /// This gateway took the lock (it was not already held by its session).
    held_by_us: bool,
    last_renew: Instant,
}

struct Gw {
    ctx: Mutex<Ctx>,
    out: Mutex<std::io::Stdout>,
    children: Mutex<HashMap<String, Arc<Child>>>,
    starting: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    exposed: Mutex<BTreeSet<String>>,
    names: Mutex<HashMap<String, (String, String)>>,
    calls: Mutex<HashMap<String, (Arc<Child>, u64)>>,
    up: Mutex<HashMap<u64, (Arc<Child>, Value)>>,
    next_up: AtomicU64,
    client_caps: Mutex<Value>,
    initialized: AtomicBool,
    idle: Option<Duration>,
    holder: Holder,
    gpu: Mutex<Gpu>,
}

fn paths_of(ctx: &Mutex<Ctx>) -> Paths {
    ctx.lock().unwrap().paths.clone()
}

impl Gw {
    fn write(&self, v: &Value) {
        let mut out = self.out.lock().unwrap();
        let mut line = v.to_string();
        line.push('\n');
        let _ = out.write_all(line.as_bytes());
        let _ = out.flush();
    }

    fn respond(&self, id: &Value, result: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }

    fn respond_err(&self, id: &Value, code: i64, msg: &str) {
        self.write(
            &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": msg } }),
        );
    }

    fn notify_tools_changed(&self) {
        if self.initialized.load(Ordering::SeqCst) {
            self.write(&json!({ "jsonrpc": "2.0", "method": "notifications/tools/list_changed" }));
        }
    }

    /// Registered servers served here (not `direct`), and the folders that could not be read.
    fn servers(&self) -> (Vec<Server>, Vec<(String, String)>) {
        let c = self.ctx.lock().unwrap();
        let mut ok = vec![];
        let mut bad = vec![];
        for r in servers::all(&c.config) {
            match r {
                Ok(s) if s.mode != "direct" => ok.push(s),
                Ok(_) => {}
                Err(e) => bad.push(e),
            }
        }
        (ok, bad)
    }

    fn server(&self, name: &str) -> Option<Server> {
        self.servers().0.into_iter().find(|s| s.name == name)
    }

    fn alive(&self, name: &str) -> Option<Arc<Child>> {
        self.children
            .lock()
            .unwrap()
            .get(name)
            .filter(|c| c.alive.load(Ordering::SeqCst))
            .cloned()
    }

    // ---------------------------------------------------- tool cache

    fn cache_file(&self, name: &str) -> PathBuf {
        paths_of(&self.ctx)
            .state_dir
            .join("gateway-cache")
            .join(format!("{}.json", rovibe_core::util::slugify(name)))
    }

    fn read_cache(&self, name: &str) -> Option<Value> {
        std::fs::read_to_string(self.cache_file(name))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    fn write_cache(&self, ch: &Child) {
        let v = json!({ "tools": *ch.tools.lock().unwrap(), "instructions": *ch.instructions.lock().unwrap() });
        let _ =
            rovibe_core::util::write_atomic(&self.cache_file(ch.name()), v.to_string().as_bytes());
    }

    fn tools_of(&self, name: &str) -> Option<Vec<Value>> {
        if let Some(c) = self.alive(name) {
            return Some(c.tools.lock().unwrap().clone());
        }
        self.read_cache(name)
            .and_then(|v| v.get("tools").and_then(Value::as_array).cloned())
    }

    fn instructions_of(&self, name: &str) -> Option<String> {
        if let Some(c) = self.alive(name) {
            return c.instructions.lock().unwrap().clone();
        }
        self.read_cache(name).and_then(|v| {
            v.get("instructions")
                .and_then(Value::as_str)
                .map(String::from)
        })
    }

    // ---------------------------------------------------- GPU lock

    fn take_gpu(&self, server: &Server) -> Result<(), String> {
        let wait = Duration::from_secs(self.ctx.lock().unwrap().config.gateway.gpu_wait_s);
        let started = Instant::now();
        loop {
            let (outcome, reaped) = {
                let c = self.ctx.lock().unwrap();
                let req = locks::Request {
                    resource: Resource::Gpu,
                    holder: &self.holder,
                    game_id: None,
                    ttl_s: c.config.locks.default_ttl_min * 60,
                    max_hold_s: c.config.locks.max_hold_min * 60,
                };
                locks::try_acquire(&c.db, &req, now(), &|p| p.is_alive())
                    .map_err(|e| format!("{e:#}"))?
            };
            if !reaped.is_empty() {
                self.run_effects(reaped);
            }
            match outcome {
                Acquire::Acquired { lock } => {
                    let c = self.ctx.lock().unwrap();
                    let _ = locks::arm_timer(&c.db, &lock, now(), &ops::rovibe_bin());
                    let _ = journal::log(
                        &c.db,
                        &self.holder.label,
                        None,
                        "gpu.taken_by_gateway",
                        &json!({ "server": server.name }),
                    );
                    *self.gpu.lock().unwrap() = Gpu {
                        held_by_us: true,
                        last_renew: Instant::now(),
                    };
                    return Ok(());
                }
                Acquire::AlreadyHeld { .. } => return Ok(()),
                Acquire::Queued { position, held_by } => {
                    // Held by the same agent session (e.g. its `rovibe mcp` took it with lock_acquire).
                    let mine = held_by.as_ref().is_some_and(|l| {
                        let o = self.holder.owner.pid;
                        l.owner_pid == o
                            || procs::ancestors(l.owner_pid).iter().any(|(p, _)| *p == o)
                    });
                    if mine {
                        let c = self.ctx.lock().unwrap();
                        let _ = locks::leave_queue(&c.db, Resource::Gpu, self.holder.owner);
                        return Ok(());
                    }
                    if started.elapsed() >= wait {
                        let c = self.ctx.lock().unwrap();
                        let _ = locks::leave_queue(&c.db, Resource::Gpu, self.holder.owner);
                        let who = held_by
                            .map(|l| {
                                format!("{} (expires {})", l.holder_label, fmt_clock(l.expires_at))
                            })
                            .unwrap_or_else(|| "someone ahead in the queue".into());
                        return Err(format!(
                            "{} needs the GPU, which is in use by {who}; you were #{position} in the queue after \
                             waiting {} s. Try again later, or ask the user (lock_status shows who holds it).",
                            server.name,
                            wait.as_secs()
                        ));
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        }
    }

    fn gpu_children(&self) -> usize {
        self.children
            .lock()
            .unwrap()
            .values()
            .filter(|c| c.server.gpu && c.alive.load(Ordering::SeqCst))
            .count()
    }

    /// Releases the `gpu` lock this gateway took once no GPU-heavy server runs any more.
    fn release_gpu_if_idle(&self) {
        let mut g = self.gpu.lock().unwrap();
        if !g.held_by_us || self.gpu_children() > 0 {
            return;
        }
        g.held_by_us = false;
        let c = self.ctx.lock().unwrap();
        if let Ok(l) = locks::release(
            &c.db,
            Resource::Gpu,
            Some(self.holder.owner),
            &self.holder.label,
        ) {
            locks::disarm_timer(&l);
        }
    }

    fn renew_gpu(&self) {
        let mut g = self.gpu.lock().unwrap();
        if !g.held_by_us {
            return;
        }
        let c = self.ctx.lock().unwrap();
        let ttl = c.config.locks.default_ttl_min * 60;
        if g.last_renew.elapsed() < Duration::from_secs((ttl / 3).max(30) as u64) {
            return;
        }
        match locks::renew(&c.db, Resource::Gpu, self.holder.owner, ttl, now()) {
            Ok(l) => {
                let _ = locks::arm_timer(&c.db, &l, now(), &ops::rovibe_bin());
                g.last_renew = Instant::now();
            }
            // Lost (hard cap reached or broken by the user): its effects stop the servers.
            Err(_) => g.held_by_us = false,
        }
    }

    /// Effects of locks reaped while acquiring (Studio save/close, VRAM), run like `rovibe lock reap`.
    fn run_effects(&self, reaped: Vec<locks::Reaped>) {
        let paths = paths_of(&self.ctx);
        std::thread::spawn(move || {
            let Ok(ctx) = Ctx::open_with(paths) else {
                return;
            };
            let ctx = Mutex::new(ctx);
            if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                rt.block_on(ops::run_effects(&ctx, &reaped));
            }
        });
    }

    // ---------------------------------------------------- starting a server

    fn ensure(self: &Arc<Self>, name: &str) -> Result<Arc<Child>, String> {
        if let Some(c) = self.alive(name) {
            return Ok(c);
        }
        let lock = self
            .starting
            .lock()
            .unwrap()
            .entry(name.to_string())
            .or_default()
            .clone();
        let _g = lock.lock().unwrap();
        if let Some(c) = self.alive(name) {
            return Ok(c);
        }
        let s = self.server(name).ok_or_else(|| {
            format!("unknown MCP server « {name} ». Call lister_mcp to see the servers.")
        })?;
        let c = self.spawn(&s)?;
        self.children
            .lock()
            .unwrap()
            .insert(name.to_string(), c.clone());
        Ok(c)
    }

    fn log_file(&self, name: &str) -> PathBuf {
        paths_of(&self.ctx)
            .logs_dir()
            .join(format!("{}.log", rovibe_core::util::slugify(name)))
    }

    fn open_log(&self, name: &str) -> Result<std::fs::File, String> {
        let f = self.log_file(name);
        let max = self.ctx.lock().unwrap().config.gateway.log_max_mb * 1024 * 1024;
        let _ = std::fs::create_dir_all(f.parent().unwrap());
        if std::fs::metadata(&f).is_ok_and(|m| m.len() > max) {
            let _ = std::fs::rename(&f, f.with_extension("log.1"));
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&f)
            .map_err(|e| format!("{}: {e}", f.display()))?;
        let _ = writeln!(
            file,
            "\n==== {} · started by rovibe gateway (pid {})",
            fmt_clock(now()),
            std::process::id()
        );
        Ok(file)
    }

    fn spawn(self: &Arc<Self>, s: &Server) -> Result<Arc<Child>, String> {
        if s.gpu {
            self.take_gpu(s)?;
        }
        let res = self.spawn_inner(s);
        if res.is_err() {
            self.release_gpu_if_idle();
        }
        res
    }

    fn spawn_inner(self: &Arc<Self>, s: &Server) -> Result<Arc<Child>, String> {
        log(format!("starting {}", s.name));
        let program = s.manifest.program(&s.folder);
        let mut cmd = Command::new(&program);
        cmd.args(&s.manifest.args)
            .current_dir(&s.folder)
            .env("ROVIBE_GATEWAY", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(self.open_log(&s.name)?);
        for (k, v) in &s.manifest.env {
            if v.starts_with("~/") {
                cmd.env(k, expand_tilde(v));
            } else {
                cmd.env(k, v);
            }
        }
        let mut p = cmd
            .spawn()
            .map_err(|e| format!("cannot start {} ({}): {e}", s.name, program.display()))?;
        let pid = ProcId::of(p.id()).unwrap_or(ProcId {
            pid: p.id(),
            starttime: 0,
        });
        let stdin = p.stdin.take();
        let stdout = p.stdout.take().ok_or("no stdout")?;
        let vram = s.manifest.vram_mb.map(|v| v as i64).or(s.gpu.then_some(1));
        let instance_id = {
            let c = self.ctx.lock().unwrap();
            servers::record_instance(&c.db, &s.name, pid, if s.gpu { vram } else { None }, now())
                .unwrap_or(0)
        };
        let ch = Arc::new(Child {
            server: s.clone(),
            stdin: Mutex::new(stdin),
            proc_: Mutex::new(p),
            pending: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            alive: AtomicBool::new(true),
            last_used: Mutex::new(Instant::now()),
            tools: Mutex::new(Vec::new()),
            instructions: Mutex::new(None),
            instance_id,
        });
        {
            let gw = self.clone();
            let ch2 = ch.clone();
            std::thread::spawn(move || gw.reader(ch2, stdout));
        }
        let caps: Map<String, Value> = self
            .client_caps
            .lock()
            .unwrap()
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, _)| ["roots", "sampling", "elicitation"].contains(&k.as_str()))
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let init = ch.call(
            "initialize",
            json!({
                "protocolVersion": DOWNSTREAM_PROTO,
                "capabilities": caps,
                "clientInfo": { "name": "rovibe-gateway", "version": env!("CARGO_PKG_VERSION") }
            }),
            INIT_TIMEOUT,
        );
        let init = match init {
            Ok(v) => v,
            Err(e) => {
                self.stop_child(&ch);
                return Err(format!("{e}. Details: logs_mcp(name=\"{}\")", s.name));
            }
        };
        *ch.instructions.lock().unwrap() = init
            .get("instructions")
            .and_then(Value::as_str)
            .map(String::from);
        ch.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
        if let Err(e) = self.refresh_tools(&ch) {
            self.stop_child(&ch);
            return Err(e);
        }
        log(format!(
            "{} ready ({} tools)",
            s.name,
            ch.tools.lock().unwrap().len()
        ));
        Ok(ch)
    }

    fn stop_child(&self, ch: &Child) {
        ch.stop();
        let c = self.ctx.lock().unwrap();
        let _ = servers::mark_stopped(&c.db, ch.instance_id, now());
        drop(c);
        self.release_gpu_if_idle();
    }

    fn refresh_tools(&self, ch: &Child) -> Result<(), String> {
        let mut all = Vec::new();
        let mut cursor: Option<Value> = None;
        for _ in 0..20 {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let r = ch.call("tools/list", params, Duration::from_secs(60))?;
            if let Some(t) = r.get("tools").and_then(Value::as_array) {
                all.extend(t.iter().cloned());
            }
            cursor = r.get("nextCursor").filter(|c| !c.is_null()).cloned();
            if cursor.is_none() {
                break;
            }
        }
        *ch.tools.lock().unwrap() = all;
        self.write_cache(ch);
        Ok(())
    }

    /// Reads everything a server writes and routes it.
    fn reader(self: Arc<Self>, ch: Arc<Child>, stdout: ChildStdout) {
        for line in BufReader::new(stdout).lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            let Ok(mut msg) = serde_json::from_str::<Value>(&line) else {
                log(format!(
                    "{}: ignored a line that is not JSON: {}",
                    ch.name(),
                    line.chars().take(200).collect::<String>()
                ));
                continue;
            };
            let method = msg.get("method").and_then(Value::as_str).map(String::from);
            let id = msg.get("id").cloned();
            match (method, id) {
                (None, Some(id)) => {
                    let Some(n) = id.as_u64() else { continue };
                    let w = ch.pending.lock().unwrap().remove(&n);
                    ch.touch();
                    match w {
                        Some(Waiter::Client(cid)) => {
                            self.calls.lock().unwrap().remove(&cid.to_string());
                            msg["id"] = cid;
                            self.write(&msg);
                        }
                        Some(Waiter::Internal(tx)) => {
                            let _ = tx.send(msg);
                        }
                        None => {}
                    }
                }
                (Some(m), Some(id)) if m == "ping" => {
                    let _ = ch.send(&json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
                }
                (Some(_), Some(id)) => {
                    // A request from the server to the client (elicitation, sampling, roots…): relayed.
                    let g = self.next_up.fetch_add(1, Ordering::SeqCst);
                    self.up.lock().unwrap().insert(g, (ch.clone(), id));
                    msg["id"] = json!(g);
                    self.write(&msg);
                }
                (Some(m), None) if m == "notifications/tools/list_changed" => {
                    let gw = self.clone();
                    let ch2 = ch.clone();
                    std::thread::spawn(move || {
                        if gw.refresh_tools(&ch2).is_ok() {
                            gw.notify_tools_changed();
                        }
                    });
                }
                (Some(_), None) => self.write(&msg),
                (None, None) => {}
            }
        }
        // The server stopped.
        ch.alive.store(false, Ordering::SeqCst);
        ch.stdin.lock().unwrap().take();
        let pending: Vec<Waiter> = ch.pending.lock().unwrap().drain().map(|(_, w)| w).collect();
        for w in pending {
            match w {
                Waiter::Client(cid) => {
                    self.calls.lock().unwrap().remove(&cid.to_string());
                    self.respond(
                        &cid,
                        text_result(Err(format!(
                            "the MCP server {} stopped during the call. See logs_mcp(name=\"{}\").",
                            ch.name(),
                            ch.name()
                        ))),
                    );
                }
                Waiter::Internal(tx) => drop(tx),
            }
        }
        if let Ok(mut p) = ch.proc_.try_lock() {
            let _ = p.wait();
        }
        {
            let mut m = self.children.lock().unwrap();
            if m.get(ch.name()).is_some_and(|c| Arc::ptr_eq(c, &ch)) {
                m.remove(ch.name());
            }
        }
        if let Ok(c) = self.ctx.lock() {
            let _ = servers::mark_stopped(&c.db, ch.instance_id, now());
        }
        self.release_gpu_if_idle();
        log(format!("{} stopped", ch.name()));
    }

    // ---------------------------------------------------- tool list

    fn meta_tools() -> Vec<Value> {
        let name_arg = json!({ "type": "object", "properties": { "name": { "type": "string", "description": "server name (see lister_mcp)" } }, "required": ["name"] });
        vec![
            json!({
                "name": "lister_mcp",
                "description": "List the local MCP servers available through the RoVibe gateway: description, estimated VRAM, \
                    started or not, tools exposed or not, which ones are guarded generators, and the free GPU memory.",
                "inputSchema": { "type": "object", "properties": {} },
                "annotations": { "readOnlyHint": true, "openWorldHint": false }
            }),
            json!({
                "name": "demarrer_mcp",
                "description": "Start a local MCP server and add its tools (prefixed `<name>__`). Returns its tools and \
                    instructions. GPU-heavy servers take the shared `gpu` lock while they run.",
                "inputSchema": name_arg,
                "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false }
            }),
            json!({
                "name": "arreter_mcp",
                "description": "Stop a server started by this gateway (frees its RAM/VRAM). hide=true (default) also removes \
                    its tools from the list; with hide=false they stay and it restarts on the next call.",
                "inputSchema": { "type": "object", "properties": {
                    "name": { "type": "string" },
                    "hide": { "type": "boolean", "default": true }
                }, "required": ["name"] },
                "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false }
            }),
            json!({
                "name": "logs_mcp",
                "description": "Last lines of a server's log (its stderr): useful when a tool fails or a server does not start.",
                "inputSchema": { "type": "object", "properties": {
                    "name": { "type": "string" },
                    "lines": { "type": "integer", "default": 40, "minimum": 1, "maximum": 400 }
                }, "required": ["name"] },
                "annotations": { "readOnlyHint": true, "openWorldHint": false }
            }),
            json!({
                "name": "liberer_vram",
                "description": "Free GPU memory: stop the GPU-heavy servers of this session (scope=mine) or of every \
                    session on the machine (scope=all, default). Their tools stay listed and restart on the next call.",
                "inputSchema": { "type": "object", "properties": {
                    "scope": { "type": "string", "enum": ["all", "mine"], "default": "all" }
                } },
                "annotations": { "readOnlyHint": false, "destructiveHint": false, "openWorldHint": false }
            }),
        ]
    }

    fn build_tools(&self) -> Vec<Value> {
        let mut out = Self::meta_tools();
        let mut names = HashMap::new();
        let exposed: Vec<String> = self.exposed.lock().unwrap().iter().cloned().collect();
        let servers = self.servers().0;
        for name in exposed {
            let Some(s) = servers.iter().find(|s| s.name == name) else {
                continue;
            };
            for t in self.tools_of(&name).unwrap_or_default() {
                let Some(orig) = t.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let ex = exposed_name(&name, orig);
                let mut t2 = t.clone();
                t2["name"] = json!(ex);
                let desc = t.get("description").and_then(Value::as_str).unwrap_or("");
                if s.is_generator(orig) {
                    t2["description"] = json!(format!(
                        "[MCP {name}] {desc}\n\nRoVibe: the asset library is searched first. If similar assets exist, \
                         they are returned instead of generating: reuse one, or call again with force=true and a \
                         justification. What this tool produces is registered in the library."
                    ));
                    let mut schema = t
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or(json!({ "type": "object" }));
                    if !schema.get("properties").is_some_and(Value::is_object) {
                        schema["properties"] = json!({});
                    }
                    schema["properties"]["force"] = json!({
                        "type": "boolean",
                        "description": "Generate even though similar assets exist in the RoVibe library (needs justification)."
                    });
                    schema["properties"]["justification"] = json!({
                        "type": "string",
                        "description": "With force: why none of the existing assets fits (recorded, shown to the user)."
                    });
                    t2["inputSchema"] = schema;
                } else {
                    t2["description"] = json!(format!("[MCP {name}] {desc}"));
                }
                names.insert(ex, (name.clone(), orig.to_string()));
                out.push(t2);
            }
        }
        *self.names.lock().unwrap() = names;
        out
    }

    // ---------------------------------------------------- meta tools

    fn meta(self: &Arc<Self>, tool: &str, args: &Value) -> Result<Value, String> {
        let name = || {
            args.get("name")
                .or_else(|| args.get("nom"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or("missing argument « name »")
        };
        match tool {
            "lister_mcp" => {
                let (list, bad) = self.servers();
                let exposed = self.exposed.lock().unwrap().clone();
                let rows: Vec<Value> = list
                    .iter()
                    .map(|s| {
                        json!({
                            "name": s.name,
                            "description": s.manifest.description,
                            "vram_gb": s.manifest.vram_mb.map(|v| (v as f64 / 102.4).round() / 10.0),
                            "gpu_lock": s.gpu,
                            "started": self.alive(&s.name).is_some(),
                            "tools_exposed": exposed.contains(&s.name),
                            "tool_count": self.tools_of(&s.name).map(|t| t.len()),
                            "guarded_generators": s.generators,
                        })
                    })
                    .collect();
                let unreadable: Vec<Value> = bad
                    .iter()
                    .map(|(f, e)| json!({ "folder": f, "error": e }))
                    .collect();
                Ok(json!({ "servers": rows, "unreadable": unreadable, "gpu": gpu_memory() }))
            }
            "demarrer_mcp" => {
                let n = name()?.to_string();
                let already = self.alive(&n).is_some();
                let ch = self.ensure(&n)?;
                ch.touch();
                self.exposed.lock().unwrap().insert(n.clone());
                self.build_tools();
                self.notify_tools_changed();
                let mine: Vec<String> = self
                    .names
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|(_, (srv, _))| *srv == n)
                    .map(|(ex, _)| ex.clone())
                    .collect();
                Ok(json!({
                    "name": n,
                    "state": if already { "already running" } else { "started" },
                    "tools": mine,
                    "instructions": self.instructions_of(&n),
                    "note": "The tools are exposed with the prefix shown. If your client does not list them yet, they appear when it refreshes its tool list."
                }))
            }
            "arreter_mcp" => {
                let n = name()?.to_string();
                let hide = args.get("hide").and_then(Value::as_bool).unwrap_or(true);
                let ch = self.children.lock().unwrap().remove(&n);
                let was = ch.is_some();
                if let Some(c) = ch {
                    self.stop_child(&c);
                }
                if hide && self.exposed.lock().unwrap().remove(&n) {
                    self.build_tools();
                    self.notify_tools_changed();
                }
                Ok(json!({ "name": n, "stopped": was, "tools_hidden": hide }))
            }
            "logs_mcp" => {
                let n = name()?;
                let lines = args
                    .get("lines")
                    .and_then(Value::as_u64)
                    .unwrap_or(40)
                    .clamp(1, 400) as usize;
                Ok(json!(tail(&self.log_file(n), lines)?))
            }
            "liberer_vram" => {
                let all = args.get("scope").and_then(Value::as_str) != Some("mine");
                let mine: Vec<Arc<Child>> = self
                    .children
                    .lock()
                    .unwrap()
                    .values()
                    .filter(|c| c.server.gpu)
                    .cloned()
                    .collect();
                let mut stopped: Vec<String> = vec![];
                for c in mine {
                    self.children.lock().unwrap().remove(c.name());
                    self.stop_child(&c);
                    stopped.push(c.name().to_string());
                }
                if all {
                    let c = self.ctx.lock().unwrap();
                    let others =
                        servers::free_vram(&c.db, None, now()).map_err(|e| format!("{e:#}"))?;
                    stopped.extend(
                        others
                            .into_iter()
                            .map(|i| format!("{} (pid {})", i.server, i.pid)),
                    );
                    let _ = journal::log(
                        &c.db,
                        &self.holder.label,
                        None,
                        "gpu.free_vram",
                        &json!({ "stopped": stopped }),
                    );
                }
                Ok(json!({ "stopped": stopped, "gpu": gpu_memory() }))
            }
            _ => Err(format!("unknown tool: {tool}")),
        }
    }

    // ---------------------------------------------------- messages from the client

    fn handle(self: &Arc<Self>, msg: Value) {
        let method = msg.get("method").and_then(Value::as_str).map(String::from);
        let id = msg.get("id").cloned();
        let params = msg.get("params").cloned().unwrap_or(json!({}));
        match (method.as_deref(), id) {
            (None, Some(id)) => {
                // The client's answer to a relayed server request.
                let Some(g) = id.as_u64() else { return };
                if let Some((ch, orig)) = self.up.lock().unwrap().remove(&g) {
                    let mut m = msg.clone();
                    m["id"] = orig;
                    let _ = ch.send(&m);
                }
            }
            (Some("initialize"), Some(id)) => {
                *self.client_caps.lock().unwrap() =
                    params.get("capabilities").cloned().unwrap_or(json!({}));
                let asked = params
                    .get("protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let version = if HANDSHAKE.contains(&asked) {
                    asked
                } else {
                    DOWNSTREAM_PROTO
                };
                self.respond(
                    &id,
                    json!({
                        "protocolVersion": version,
                        "capabilities": { "tools": { "listChanged": true } },
                        "serverInfo": { "name": SELF_NAME, "title": "RoVibe MCP gateway", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": self.instructions()
                    }),
                );
            }
            (Some("notifications/initialized"), None) => {
                self.initialized.store(true, Ordering::SeqCst);
                // `auto` servers with no cached tool list are started once to learn it.
                let missing: Vec<String> = self
                    .exposed
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|n| self.read_cache(n).is_none())
                    .cloned()
                    .collect();
                if !missing.is_empty() {
                    let gw = self.clone();
                    std::thread::spawn(move || {
                        for n in missing {
                            if let Err(e) = gw.ensure(&n) {
                                log(format!("{n}: {e}"));
                            }
                        }
                        gw.build_tools();
                        gw.notify_tools_changed();
                    });
                }
            }
            (Some("ping"), Some(id)) => self.respond(&id, json!({})),
            (Some("tools/list"), Some(id)) => {
                let tools = self.build_tools();
                self.respond(&id, json!({ "tools": tools }));
            }
            (Some("tools/call"), Some(id)) => {
                let gw = self.clone();
                std::thread::spawn(move || gw.call_tool(id, params));
            }
            (Some("notifications/cancelled"), None) => {
                let rid = params
                    .get("requestId")
                    .map(|v| v.to_string())
                    .unwrap_or_default();
                if let Some((ch, did)) = self.calls.lock().unwrap().remove(&rid) {
                    let mut p = params.clone();
                    p["requestId"] = json!(did);
                    let _ = ch.send(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": p }));
                }
            }
            (Some("notifications/roots/list_changed"), None) => {
                let kids: Vec<Arc<Child>> =
                    self.children.lock().unwrap().values().cloned().collect();
                for c in kids {
                    let _ = c.send(&msg);
                }
            }
            (Some("logging/setLevel"), Some(id)) => self.respond(&id, json!({})),
            (Some("resources/list"), Some(id)) => self.respond(&id, json!({ "resources": [] })),
            (Some("resources/templates/list"), Some(id)) => {
                self.respond(&id, json!({ "resourceTemplates": [] }))
            }
            (Some("prompts/list"), Some(id)) => self.respond(&id, json!({ "prompts": [] })),
            (Some(m), Some(id)) => self.respond_err(
                &id,
                -32601,
                &format!("method not supported by the gateway: {m}"),
            ),
            _ => {}
        }
    }

    fn call_tool(self: Arc<Self>, id: Value, params: Value) {
        let name = params
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let args = params.get("arguments").cloned().unwrap_or(json!({}));
        if META.contains(&name.as_str()) {
            let r = self.meta(&name, &args);
            self.respond(&id, text_result(r));
            return;
        }
        let mut target = self.names.lock().unwrap().get(&name).cloned();
        if target.is_none() {
            self.build_tools();
            target = self.names.lock().unwrap().get(&name).cloned();
        }
        // A tool of a registered server that has not run yet (its tools are not known): start it.
        if target.is_none() {
            if let Some((server, _)) = name.split_once("__") {
                if self.server(server).is_some() && self.ensure(server).is_ok() {
                    self.exposed.lock().unwrap().insert(server.to_string());
                    self.build_tools();
                    self.notify_tools_changed();
                    target = self.names.lock().unwrap().get(&name).cloned();
                }
            }
        }
        let Some((server, tool)) = target else {
            self.respond(
                &id,
                text_result(Err(format!(
                    "unknown tool: {name}. Call lister_mcp / demarrer_mcp."
                ))),
            );
            return;
        };
        let Some(s) = self.server(&server) else {
            self.respond(
                &id,
                text_result(Err(format!("server « {server} » is no longer registered"))),
            );
            return;
        };
        if s.is_generator(&tool) {
            let r = self.call_generator(&id, &s, &name, &tool, params);
            self.respond(&id, r);
            return;
        }
        let ch = match self.ensure(&server) {
            Ok(c) => c,
            Err(e) => {
                self.respond(&id, text_result(Err(e)));
                return;
            }
        };
        ch.touch();
        let mut p = params.clone();
        p["name"] = json!(tool);
        match ch.request("tools/call", p, Waiter::Client(id.clone())) {
            Ok(did) => {
                self.calls.lock().unwrap().insert(id.to_string(), (ch, did));
            }
            Err(e) => self.respond(&id, text_result(Err(e))),
        }
    }

    /// The barrier (plan §6.3) around one generator call, then registration of what it produced.
    fn call_generator(
        self: &Arc<Self>,
        id: &Value,
        s: &Server,
        exposed: &str,
        tool: &str,
        params: Value,
    ) -> Value {
        let mut args = params.get("arguments").cloned().unwrap_or(json!({}));
        let force = args.get("force").and_then(Value::as_bool).unwrap_or(false);
        let justification = args
            .get("justification")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|j| !j.is_empty())
            .map(String::from);
        if let Some(o) = args.as_object_mut() {
            o.remove("force");
            o.remove("justification");
        }
        let query = query_text(&args);
        if !force {
            let found = {
                let c = self.ctx.lock().unwrap();
                assets::candidates(&c.db, &c.config, s.kind.as_deref(), &query)
            };
            match found {
                Ok(c) if !c.is_empty() => {
                    let ids: Vec<i64> = c.iter().map(|h| h.asset.id).collect();
                    if let Ok(cx) = self.ctx.lock() {
                        let _ = journal::log(
                            &cx.db,
                            &self.holder.label,
                            None,
                            "assets.generation_refused",
                            &json!({ "tool": exposed, "query": query, "candidates": ids }),
                        );
                    }
                    let msg = assets::candidates_message(
                        &c,
                        &format!("{exposed}(..., force=true, justification=\"…\")"),
                    );
                    return json!({
                        "content": [{ "type": "text", "text": msg }],
                        "structuredContent": {
                            "status": "existing_assets_found",
                            "candidates": c.iter().map(|h| json!({
                                "id": h.asset.id, "kind": h.asset.kind, "name": h.asset.name,
                                "file": h.asset.file_path, "previews": h.asset.preview_paths,
                                "duration_ms": h.asset.duration_ms, "coverage": h.coverage,
                                "roblox_asset_ids": h.asset.uploads.iter().map(|u| u.roblox_asset_id).collect::<Vec<_>>(),
                            })).collect::<Vec<_>>()
                        }
                    });
                }
                Ok(_) => {}
                Err(e) => log(format!("library search failed, generating anyway: {e:#}")),
            }
        } else if justification.as_deref().is_none_or(|j| j.len() < 10) {
            return text_result(Err(
                "force=true needs a justification: say why none of the existing assets fits."
                    .into(),
            ));
        }
        let ch = match self.ensure(&s.name) {
            Ok(c) => c,
            Err(e) => return text_result(Err(e)),
        };
        ch.touch();
        let mut p = params.clone();
        p["name"] = json!(tool);
        p["arguments"] = args.clone();
        let (tx, rx) = mpsc::channel();
        let did = match ch.request("tools/call", p, Waiter::Internal(tx)) {
            Ok(d) => d,
            Err(e) => return text_result(Err(e)),
        };
        self.calls
            .lock()
            .unwrap()
            .insert(id.to_string(), (ch.clone(), did));
        let timeout =
            Duration::from_secs(self.ctx.lock().unwrap().config.gateway.call_timeout_min * 60);
        let res = ch.wait(did, rx, "tools/call", timeout);
        self.calls.lock().unwrap().remove(&id.to_string());
        ch.touch();
        let mut result = match res {
            Ok(r) => r,
            Err(e) => return text_result(Err(e)),
        };
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            return result;
        }
        let lines = self.register_outputs(
            s,
            exposed,
            &query,
            &args,
            force,
            justification.as_deref(),
            &result,
        );
        if !lines.is_empty() {
            let note = format!("RoVibe library:\n{}", lines.join("\n"));
            match result.get_mut("content").and_then(Value::as_array_mut) {
                Some(c) => c.push(json!({ "type": "text", "text": note })),
                None => result["content"] = json!([{ "type": "text", "text": note }]),
            }
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn register_outputs(
        &self,
        s: &Server,
        exposed: &str,
        query: &str,
        args: &Value,
        force: bool,
        justification: Option<&str>,
        result: &Value,
    ) -> Vec<String> {
        let files = output_files(result);
        if files.is_empty() {
            return vec![];
        }
        let seed = find_key(result, "seed").map(|v| match v {
            Value::String(s) => s.clone(),
            o => o.to_string(),
        });
        let c = self.ctx.lock().unwrap();
        let mut lines = vec![];
        let mut ids = vec![];
        // The words that describe the content (not the file name) are the prompt; a `name` argument
        // names a single output.
        let prompt = arg_text(args, &["prompt", "description", "text", "texte", "query"])
            .unwrap_or_else(|| query.to_string());
        let name = (files.len() == 1)
            .then(|| arg_text(args, &["name", "nom", "title", "titre"]))
            .flatten()
            .map(|n| assets::humanize(&n));
        for f in files {
            let class = assets::classify(&f);
            let kind = s
                .kind
                .clone()
                .filter(|k| class.is_some_and(|c| kind_fits(k, c)));
            let new = NewAsset {
                kind,
                name: name.clone(),
                description: (!prompt.is_empty()).then(|| prompt.clone()),
                origin_tool: Some(exposed.to_string()),
                origin_prompt: (!prompt.is_empty()).then(|| prompt.clone()),
                origin_seed: seed.clone(),
                recipe: Some(json!({
                    "tool": exposed, "arguments": args, "forced": force, "justification": justification,
                })),
                ..Default::default()
            };
            match assets::import(&c.db, &c.config, &f, &new, now()) {
                Ok(Imported::Added { asset }) => {
                    ids.push(asset.id);
                    lines.push(format!(
                        "- registered as asset #{} [{}] {}",
                        asset.id, asset.kind, asset.file_path
                    ));
                }
                Ok(Imported::Duplicate { asset }) => {
                    lines.push(format!(
                        "- {} is identical to existing asset #{}",
                        display_path(&f),
                        asset.id
                    ));
                }
                Err(e) => lines.push(format!("- {} not registered: {e:#}", display_path(&f))),
            }
        }
        let _ = journal::log(
            &c.db,
            &self.holder.label,
            None,
            "assets.generated",
            &json!({ "tool": exposed, "query": query, "assets": ids, "forced": force, "justification": justification }),
        );
        lines
    }

    fn instructions(&self) -> String {
        let idle = match self.idle {
            Some(d) => format!("stopped after {} min unused", d.as_secs() / 60),
            None => "left running".into(),
        };
        let mut s = format!(
            "RoVibe gateway: the user's local MCP servers through one connection.\n\
             - Tools appear as <server>__<tool>. Servers start on the first call of one of their tools, then are {idle}.\n\
             - lister_mcp shows every server (including those whose tools are not listed yet) and free GPU memory; \
               demarrer_mcp(name) adds a server's tools; arreter_mcp(name) frees its memory; logs_mcp(name) shows its log.\n\
             - GPU-heavy servers take the shared `gpu` lock while they run; liberer_vram stops them.\n\
             - Generator tools search the RoVibe asset library first and return existing assets when close ones exist: \
               reuse them, or call again with force=true and a justification. Generated files are added to the library."
        );
        let exposed: Vec<String> = self.exposed.lock().unwrap().iter().cloned().collect();
        for n in exposed {
            if let Some(i) = self.instructions_of(&n).filter(|i| !i.trim().is_empty()) {
                let short: String = i.chars().take(2500).collect();
                s.push_str(&format!("\n\n## MCP {n}\n{short}"));
            }
        }
        s
    }

    fn maintenance(self: Arc<Self>) {
        loop {
            std::thread::sleep(tick());
            if let Some(idle) = self.idle {
                let kids: Vec<Arc<Child>> =
                    self.children.lock().unwrap().values().cloned().collect();
                for c in kids {
                    let busy = !c.pending.lock().unwrap().is_empty();
                    if !busy && c.last_used.lock().unwrap().elapsed() > idle {
                        log(format!(
                            "{} idle for {} s: stopping",
                            c.name(),
                            idle.as_secs()
                        ));
                        self.children.lock().unwrap().remove(c.name());
                        self.stop_child(&c);
                    }
                }
            }
            self.renew_gpu();
        }
    }
}

fn tick() -> Duration {
    std::env::var("ROVIBE_GATEWAY_TICK_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_secs(15))
}

fn kind_fits(kind: &str, class: Class) -> bool {
    matches!(
        (kind, class),
        ("sfx" | "music" | "voice", Class::Audio)
            | ("texture" | "image" | "vfx", Class::Image)
            | ("model" | "animation", Class::Model)
    )
}

/// The words that describe what is generated: prompt-like arguments, else every short string argument.
/// The first string argument whose name is one of `keys` (exactly, case-insensitive).
fn arg_text(args: &Value, keys: &[&str]) -> Option<String> {
    let o = args.as_object()?;
    keys.iter().find_map(|k| {
        o.iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .and_then(|(_, v)| v.as_str())
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(String::from)
    })
}

fn query_text(args: &Value) -> String {
    let Some(o) = args.as_object() else {
        return String::new();
    };
    const KEYS: [&str; 10] = [
        "prompt",
        "description",
        "text",
        "texte",
        "style",
        "title",
        "titre",
        "name",
        "nom",
        "query",
    ];
    let pick = |keys_only: bool| -> Vec<String> {
        o.iter()
            .filter(|(k, _)| !keys_only || KEYS.iter().any(|w| k.to_lowercase().contains(w)))
            .filter_map(|(_, v)| v.as_str())
            .filter(|v| v.len() <= 500 && !v.starts_with('/') && !v.starts_with("~/"))
            .map(String::from)
            .collect()
    };
    let mut v = pick(true);
    if v.is_empty() {
        v = pick(false);
    }
    v.join(" ")
}

/// Absolute paths of existing asset files mentioned anywhere in a tool result.
fn output_files(result: &Value) -> Vec<PathBuf> {
    let mut strings = vec![];
    collect_strings(result, &mut strings);
    let mut out: Vec<PathBuf> = vec![];
    for s in strings {
        if let Ok(v) = serde_json::from_str::<Value>(&s) {
            if v.is_object() || v.is_array() {
                let mut inner = vec![];
                collect_strings(&v, &mut inner);
                for i in inner {
                    push_path(&i, &mut out);
                }
                continue;
            }
        }
        push_path(&s, &mut out);
        for tok in
            s.split(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '`' || c == ',')
        {
            push_path(tok.trim_end_matches(['.', ')', ':']), &mut out);
        }
    }
    out
}

fn push_path(s: &str, out: &mut Vec<PathBuf>) {
    let s = s.trim();
    if !(s.starts_with('/') || s.starts_with("~/")) || s.len() > 4096 {
        return;
    }
    let p = expand_tilde(s);
    if p.is_file() && assets::classify(&p).is_some() && !out.contains(&p) {
        out.push(p);
    }
}

fn collect_strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        Value::Object(o) => o.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

fn find_key(v: &Value, key: &str) -> Option<Value> {
    match v {
        Value::Object(o) => o
            .get(key)
            .cloned()
            .or_else(|| o.values().find_map(|x| find_key(x, key))),
        Value::Array(a) => a.iter().find_map(|x| find_key(x, key)),
        Value::String(s) if s.contains(key) => serde_json::from_str::<Value>(s)
            .ok()
            .and_then(|x| find_key(&x, key)),
        _ => None,
    }
}

fn tail(f: &Path, lines: usize) -> Result<String, String> {
    let mut file = std::fs::File::open(f).map_err(|_| format!("no log yet ({})", f.display()))?;
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let _ = file.seek(SeekFrom::Start(len.saturating_sub(64 * 1024)));
    let mut buf = Vec::new();
    let _ = file.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let all: Vec<&str> = text.lines().collect();
    Ok(all[all.len().saturating_sub(lines)..].join("\n"))
}

fn fmt_clock(t: i64) -> String {
    let (y, m, d, h, mi, s) = rovibe_core::util::civil(t);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}:{s:02} UTC")
}

/// Free and total GPU memory from `nvidia-smi`, when there is one.
pub fn gpu_memory() -> Value {
    let Some(smi) = rovibe_core::util::find_program("nvidia-smi") else {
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

/// Runs the gateway on stdin/stdout until the client disconnects.
pub fn serve(ctx: Ctx) -> anyhow::Result<()> {
    let cfg = ctx.config.clone();
    let idle = match std::env::var("ROVIBE_GATEWAY_IDLE_S")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
    {
        Some(0) => None,
        Some(s) => Some(Duration::from_secs(s)),
        None if cfg.gateway.idle_min == 0 => None,
        None => Some(Duration::from_secs(cfg.gateway.idle_min * 60)),
    };
    let owner = procs::command_owner().unwrap_or_else(ProcId::current);
    let label = std::env::var("ROVIBE_AGENT_LABEL")
        .ok()
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.starts_with("agent:") {
                s
            } else {
                format!("agent:{s}")
            }
        })
        .unwrap_or_else(|| format!("agent:{}", owner.pid));
    let exposed: BTreeSet<String> = servers::all(&cfg)
        .into_iter()
        .flatten()
        .filter(|s| s.mode == "auto")
        .map(|s| s.name)
        .collect();
    log(format!(
        "ready · listed upfront: {exposed:?} · idle stop: {idle:?}"
    ));
    let gw = Arc::new(Gw {
        ctx: Mutex::new(ctx),
        out: Mutex::new(std::io::stdout()),
        children: Mutex::new(HashMap::new()),
        starting: Mutex::new(HashMap::new()),
        exposed: Mutex::new(exposed),
        names: Mutex::new(HashMap::new()),
        calls: Mutex::new(HashMap::new()),
        up: Mutex::new(HashMap::new()),
        next_up: AtomicU64::new(1),
        client_caps: Mutex::new(json!({})),
        initialized: AtomicBool::new(false),
        idle,
        holder: Holder {
            label,
            agent_id: std::env::var("ROVIBE_AGENT_ID")
                .ok()
                .and_then(|s| s.parse().ok()),
            owner,
        },
        gpu: Mutex::new(Gpu {
            held_by_us: false,
            last_renew: Instant::now(),
        }),
    });
    gw.build_tools();
    {
        let gw2 = gw.clone();
        std::thread::spawn(move || gw2.maintenance());
    }
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(&line) {
            Ok(Value::Array(batch)) => batch.into_iter().for_each(|m| gw.handle(m)),
            Ok(m) => gw.handle(m),
            Err(e) => {
                log(format!("unreadable message: {e}"));
                gw.write(&json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "invalid JSON" } }));
            }
        }
    }
    log("client disconnected, stopping the servers");
    let kids: Vec<Arc<Child>> = gw
        .children
        .lock()
        .unwrap()
        .drain()
        .map(|(_, c)| c)
        .collect();
    let handles: Vec<_> = kids
        .into_iter()
        .map(|c| {
            let gw = gw.clone();
            std::thread::spawn(move || gw.stop_child(&c))
        })
        .collect();
    for h in handles {
        let _ = h.join();
    }
    gw.release_gpu_if_idle();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_fit() {
        assert_eq!(
            exposed_name("sfx-gen", "generate_sfx"),
            "sfx-gen__generate_sfx"
        );
        let long = exposed_name("a-very-long-server-name", "an_even_longer_tool_name_here");
        assert!(long.len() <= MAX_NAME);
        assert_ne!(
            long,
            exposed_name("a-very-long-server-name", "an_even_longer_tool_name_herf")
        );
    }

    #[test]
    fn query_and_outputs() {
        let q = query_text(&json!({"prompt": "metal clang", "duration": 2, "out_dir": "/tmp/x"}));
        assert_eq!(q, "metal clang");
        let q = query_text(&json!({"voice": "narrator", "lang": "fr"}));
        assert!(q.contains("narrator"));

        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("a.wav");
        std::fs::write(&wav, b"x").unwrap();
        let other = dir.path().join("b.txt");
        std::fs::write(&other, b"x").unwrap();
        let inner = json!({"files": [{"path": wav, "json": other}], "seed": 7}).to_string();
        let r = json!({"content": [{"type": "text", "text": inner}, {"type": "text", "text": format!("saved to {}.", wav.display())}]});
        assert_eq!(output_files(&r), vec![wav.clone()]);
        assert_eq!(find_key(&r, "seed"), Some(json!(7)));
    }
}

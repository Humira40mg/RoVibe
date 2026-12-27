//! The bridge between RoVibe and its Studio plugin (`templates/studio-plugin/RoVibe.server.luau`).
//!
//! A plugin can do what Studio's MCP server cannot: run a multiplayer test (`StudioTestService`, plugins
//! only), remember the world to say what changed, and show a panel in Studio where the user asks an
//! employee for something about what they selected. Studio plugins reach the outside only by HTTP, so
//! `rovibe studio bridge` listens on `localhost:<[studio] bridge_port>` (127.0.0.1, and ::1 when there is IPv6):
//!
//! - the plugin long-polls `GET /poll` for jobs and posts each answer to `POST /result/<id>`;
//! - RoVibe's tools add jobs as files in `<state>/bridge/jobs/` and wait for `<state>/bridge/results/`;
//! - `GET /team` and `POST /ask` serve the panel (games, employees, a mission for one of them).
//!
//! Only local requests are served: the sockets listen on the loopback only, and requests from a web page (an
//! `Origin` header, or a `Host` other than 127.0.0.1/localhost) are refused, so a site cannot drive it.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::Config;
use crate::paths::Paths;
use crate::util::{now, write_atomic};

/// The plugin's version: a plugin older than this asks to be installed again.
pub const PLUGIN_VERSION: u32 = 3;
/// How long one poll waits for a job.
const POLL_WAIT: Duration = Duration::from_secs(15);
/// The plugin counts as connected when it polled this recently (seconds).
const CONNECTED_S: i64 = 30;
/// The bridge stops after this long without the plugin or a request.
const IDLE_EXIT: Duration = Duration::from_secs(6 * 3600);
/// Largest request body read.
const MAX_BODY: usize = 4 * 1024 * 1024;

pub const PLUGIN_SOURCE: &str = include_str!("../templates/studio-plugin/RoVibe.server.luau");

fn dir(paths: &Paths) -> PathBuf {
    paths.state_dir.join("bridge")
}

/// What the plugin said when it last polled.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct PluginSeen {
    pub at: i64,
    pub place: String,
    pub place_id: i64,
    pub version: u32,
}

pub fn plugin_seen(paths: &Paths) -> Option<PluginSeen> {
    std::fs::read_to_string(dir(paths).join("plugin.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
}

/// The plugin polled recently.
pub fn connected(paths: &Paths) -> Option<PluginSeen> {
    plugin_seen(paths).filter(|p| now() - p.at <= CONNECTED_S)
}

// ---------------------------------------------------------------------------------------------
// Jobs, for RoVibe's tools

fn safe_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Adds a job for the plugin; returns its id.
pub fn submit(paths: &Paths, kind: &str, args: Value) -> anyhow::Result<String> {
    let d = dir(paths).join("jobs");
    std::fs::create_dir_all(&d)?;
    let id = format!(
        "{}-{}-{}",
        now(),
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    );
    let job = json!({ "id": id, "kind": kind, "args": args, "at": now() });
    write_atomic(&d.join(format!("{id}.json")), job.to_string().as_bytes())?;
    Ok(id)
}

/// Waits for the plugin's answer to a job. A job nobody took is withdrawn.
pub fn wait(paths: &Paths, id: &str, timeout: Duration) -> anyhow::Result<Value> {
    anyhow::ensure!(safe_id(id), "bad job id");
    let res = dir(paths).join("results").join(format!("{id}.json"));
    let start = Instant::now();
    loop {
        if let Ok(t) = std::fs::read_to_string(&res) {
            let _ = std::fs::remove_file(&res);
            let _ = std::fs::remove_file(dir(paths).join("jobs").join(format!("{id}.taken")));
            return Ok(serde_json::from_str(&t)?);
        }
        if start.elapsed() > timeout {
            let pending = dir(paths).join("jobs").join(format!("{id}.json"));
            let never_taken = std::fs::remove_file(&pending).is_ok();
            anyhow::bail!(if never_taken {
                "the RoVibe plugin did not take the job: is Studio open with the plugin installed \
                 (`rovibe studio plugin install`) and allowed to reach localhost?"
            } else {
                "the RoVibe plugin took the job but did not answer in time"
            });
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Waits until the plugin takes a job. Not taken within `limit`: withdrawn, so it never runs later by surprise.
pub fn wait_taken(paths: &Paths, id: &str, limit: Duration) -> anyhow::Result<()> {
    anyhow::ensure!(safe_id(id), "bad job id");
    let pending = dir(paths).join("jobs").join(format!("{id}.json"));
    let start = Instant::now();
    while pending.exists() {
        if start.elapsed() >= limit && std::fs::remove_file(&pending).is_ok() {
            anyhow::bail!(
                "Studio's RoVibe plugin did not start the test in time: is Studio still open?"
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

/// Takes the oldest pending job (renamed `.taken`), if any.
fn take_job(paths: &Paths) -> Option<Value> {
    let d = dir(paths).join("jobs");
    let mut pending: Vec<PathBuf> = std::fs::read_dir(&d)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    pending.sort();
    for p in pending {
        let taken = p.with_extension("taken");
        // Two polls racing: the rename decides.
        if std::fs::rename(&p, &taken).is_ok() {
            if let Ok(v) = std::fs::read_to_string(&taken)
                .map_err(anyhow::Error::from)
                .and_then(|t| Ok(serde_json::from_str::<Value>(&t)?))
            {
                // A job older than 10 minutes was given up by whoever asked.
                if now() - v["at"].as_i64().unwrap_or(0) > 600 {
                    let _ = std::fs::remove_file(&taken);
                    continue;
                }
                return Some(v);
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------------------------
// The HTTP server

struct Request {
    method: String,
    path: String,
    query: Vec<(String, String)>,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    fn q(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match std::str::from_utf8(&b[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_request(s: &mut TcpStream) -> anyhow::Result<Request> {
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut r = BufReader::new(s);
    let mut line = String::new();
    r.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let target = parts.next().unwrap_or_default().to_string();
    let mut headers = vec![];
    loop {
        let mut h = String::new();
        if r.read_line(&mut h)? == 0 {
            break;
        }
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
        anyhow::ensure!(headers.len() < 100, "too many headers");
    }
    let len: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    anyhow::ensure!(len <= MAX_BODY, "body too large");
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    let (path, qs) = target.split_once('?').unwrap_or((&target, ""));
    let query = qs
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (unescape(k), unescape(v))
        })
        .collect();
    Ok(Request {
        method,
        path: path.to_string(),
        query,
        headers,
        body,
    })
}

fn respond(s: &mut TcpStream, status: u16, v: &Value) {
    let body = v.to_string();
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        _ => "Error",
    };
    let _ = write!(
        s,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

/// Only Studio on this computer: no browser (Origin), only a local Host.
fn local_only(r: &Request) -> bool {
    if r.header("origin").is_some() {
        return false;
    }
    match r.header("host") {
        Some(h) => {
            let host = h.rsplit_once(':').map_or(h, |(a, _)| a);
            matches!(host, "127.0.0.1" | "localhost")
        }
        None => true,
    }
}

/// What the panel needs: games, employees, and labels in the user's language.
fn team(cfg: &Config, conn: &rusqlite::Connection) -> Value {
    let lang = cfg.ui.language.clone();
    let l = |t: &str| crate::i18n::tr_in(&lang, t);
    let games: Vec<Value> = crate::games::list_active(conn, None)
        .unwrap_or_default()
        .iter()
        .map(|g| json!({ "slug": g.slug, "name": g.name, "place_id": g.place_id }))
        .collect();
    let people: Vec<Value> = cfg
        .default_environment()
        .and_then(|e| crate::team::list(e, false).ok())
        .unwrap_or_default()
        .iter()
        .map(|e| {
            json!({ "slug": e.profile.slug, "name": e.profile.name,
                    "specialty": e.profile.specialty, "games": e.profile.games })
        })
        .collect();
    json!({
        "games": games,
        "employees": people,
        "plugin_version": PLUGIN_VERSION,
        "labels": {
            "title": l(crate::tr_noop!("Ask your team")),
            "connected": l(crate::tr_noop!("Connected to RoVibe")),
            "offline": l(crate::tr_noop!("RoVibe is not running")),
            "who": l(crate::tr_noop!("Who?")),
            "game": l(crate::tr_noop!("Game")),
            "placeholder": l(crate::tr_noop!("What should they do? (about the selection, if any)")),
            "selection": l(crate::tr_noop!("Selected: {n}")),
            "send": l(crate::tr_noop!("Give the mission")),
            "sent": l(crate::tr_noop!("Mission given to {name}.")),
            "update": l(crate::tr_noop!("A newer RoVibe plugin exists: run `rovibe studio plugin install`.")),
            "none": l(crate::tr_noop!("Nobody in the team yet: hire someone in RoVibe.")),
            "dictate": l(crate::tr_noop!("🎙 Dictate")),
            "stop": l(crate::tr_noop!("■ Stop and write")),
            "transcribing": l(crate::tr_noop!("Transcribing…")),
            "nothing": l(crate::tr_noop!("Nothing heard")),
        }
    })
}

#[derive(Debug, Deserialize)]
struct Ask {
    game: String,
    employee: String,
    text: String,
    #[serde(default)]
    selection: Vec<String>,
}

/// The task given to the employee: the user's words, then what was selected in Studio.
pub fn ask_task(text: &str, selection: &[String]) -> String {
    let mut t = text.trim().to_string();
    if !selection.is_empty() {
        t.push_str("\n\nSelected in Studio:");
        for s in selection.iter().take(30) {
            t.push_str(&format!("\n- {s}"));
        }
        if selection.len() > 30 {
            t.push_str(&format!("\n- … and {} more", selection.len() - 30));
        }
    }
    t
}

fn ask(
    cfg: &Config,
    paths: &Paths,
    conn: &rusqlite::Connection,
    rovibe: &Path,
    body: &[u8],
) -> anyhow::Result<Value> {
    let a: Ask = serde_json::from_slice(body).context("bad request")?;
    anyhow::ensure!(!a.text.trim().is_empty(), "say what to do");
    let g = crate::games::get(conn, &a.game)?;
    let started = crate::agents::start(
        conn,
        cfg,
        paths,
        &g,
        &crate::agents::StartOptions {
            task: ask_task(&a.text, &a.selection),
            employee: Some(a.employee.clone()),
            ..crate::agents::StartOptions::default()
        },
        rovibe,
    )?;
    let _ = crate::journal::log(
        conn,
        "user",
        Some(g.id),
        "studio.ask",
        &json!({ "employee": a.employee, "agent": started.id, "selection": a.selection.len() }),
    );
    let name = cfg
        .default_environment()
        .and_then(|e| crate::team::get(e, &a.employee).ok())
        .map(|e| e.profile.name)
        .unwrap_or(a.employee);
    Ok(json!({ "ok": true, "agent": started.id, "name": name }))
}

// ---------------------------------------------------------------------------------------------
// Dictation from the panel: the bridge records this computer's microphone between start and stop,
// then whisper.cpp writes what was said (crate::voice, docs/VOICE.md).

struct Dictation {
    child: std::process::Child,
    wav: PathBuf,
    id: u64,
}

static DICTATION: std::sync::Mutex<Option<Dictation>> = std::sync::Mutex::new(None);
static DICTATION_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// A recording nobody stops (Studio closed) ends by itself.
const DICTATION_MAX: Duration = Duration::from_secs(5 * 60);

fn dictation() -> std::sync::MutexGuard<'static, Option<Dictation>> {
    DICTATION.lock().unwrap_or_else(|e| e.into_inner())
}

fn drop_dictation(d: Dictation) {
    crate::voice::stop(d.child);
    let _ = std::fs::remove_file(&d.wav);
}

/// `/dictate/start`, `/dictate/stop` (answers the text) and `/dictate/cancel`.
fn dictate(cfg: &Config, paths: &Paths, path: &str) -> anyhow::Result<Value> {
    let v = crate::voice::following_window(&cfg.voice, &cfg.ui.language);
    match path {
        "/dictate/start" => {
            if let Some(old) = dictation().take() {
                drop_dictation(old);
            }
            let missing = crate::voice::dictation_missing(&v);
            anyhow::ensure!(
                missing.is_empty(),
                "{} {} (docs/VOICE.md)",
                crate::i18n::tr_in(
                    &cfg.ui.language,
                    crate::tr_noop!("Dictation is not set up:")
                ),
                missing.join("; ")
            );
            let id = DICTATION_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            let wav = paths
                .state_dir
                .join("voice")
                .join(format!("studio-dictation-{id}.wav"));
            let child = crate::voice::start(&v, &wav)?;
            *dictation() = Some(Dictation { child, wav, id });
            std::thread::spawn(move || {
                std::thread::sleep(DICTATION_MAX);
                let mut d = dictation();
                if d.as_ref().is_some_and(|d| d.id == id)
                    && let Some(d) = d.take()
                {
                    drop_dictation(d);
                }
            });
            Ok(json!({ "ok": true }))
        }
        "/dictate/stop" => {
            let d = dictation().take().context("not recording")?;
            crate::voice::stop(d.child);
            let text = crate::voice::transcribe(&v, &d.wav);
            let _ = std::fs::remove_file(&d.wav);
            let text =
                text.map_err(|e| anyhow::anyhow!(crate::voice::told(&e, &cfg.ui.language)))?;
            Ok(json!({ "ok": true, "text": text }))
        }
        "/dictate/cancel" => {
            if let Some(d) = dictation().take() {
                drop_dictation(d);
            }
            Ok(json!({ "ok": true }))
        }
        _ => anyhow::bail!("not found"),
    }
}

fn handle(mut s: TcpStream, paths: &Paths, rovibe: &Path) -> anyhow::Result<()> {
    let r = read_request(&mut s)?;
    if !local_only(&r) {
        respond(&mut s, 403, &json!({ "error": "local requests only" }));
        return Ok(());
    }
    match (r.method.as_str(), r.path.as_str()) {
        ("GET", "/hello") => respond(
            &mut s,
            200,
            &json!({ "rovibe": env!("CARGO_PKG_VERSION"), "plugin_version": PLUGIN_VERSION }),
        ),
        ("GET", "/poll") => {
            let seen = PluginSeen {
                at: now(),
                place: r.q("place").unwrap_or_default().chars().take(200).collect(),
                place_id: r.q("placeId").and_then(|v| v.parse().ok()).unwrap_or(0),
                version: r.q("v").and_then(|v| v.parse().ok()).unwrap_or(0),
            };
            std::fs::create_dir_all(dir(paths))?;
            write_atomic(
                &dir(paths).join("plugin.json"),
                serde_json::to_string(&seen)?.as_bytes(),
            )?;
            let start = Instant::now();
            let job = loop {
                if let Some(j) = take_job(paths) {
                    break Some(j);
                }
                if start.elapsed() >= POLL_WAIT {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(200));
            };
            respond(
                &mut s,
                200,
                &json!({ "job": job, "plugin_version": PLUGIN_VERSION }),
            );
        }
        ("POST", p) if p.starts_with("/result/") => {
            let id = &p["/result/".len()..];
            if !safe_id(id) {
                respond(&mut s, 400, &json!({ "error": "bad id" }));
                return Ok(());
            }
            let v: Value = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
            let d = dir(paths).join("results");
            std::fs::create_dir_all(&d)?;
            write_atomic(&d.join(format!("{id}.json")), v.to_string().as_bytes())?;
            respond(&mut s, 200, &json!({ "ok": true }));
        }
        ("GET", "/team") | ("POST", "/ask") => {
            let ctx = crate::Ctx::open()?;
            if r.method == "GET" {
                respond(&mut s, 200, &team(&ctx.config, &ctx.db));
            } else {
                match ask(&ctx.config, &ctx.paths, &ctx.db, rovibe, &r.body) {
                    Ok(v) => respond(&mut s, 200, &v),
                    Err(e) => respond(&mut s, 400, &json!({ "error": format!("{e:#}") })),
                }
            }
        }
        ("POST", p) if p.starts_with("/dictate/") => {
            let cfg = Config::load_or_default(&paths.config_file()).unwrap_or_default();
            match dictate(&cfg, paths, p) {
                Ok(v) => respond(&mut s, 200, &v),
                Err(e) => respond(&mut s, 400, &json!({ "error": format!("{e:#}") })),
            }
        }
        _ => respond(&mut s, 404, &json!({ "error": "not found" })),
    }
    Ok(())
}

/// Runs the bridge until it has been idle for hours. Returns at once when the port is taken (another
/// bridge runs).
pub fn serve(cfg: &Config, paths: &Paths, rovibe: &Path) -> anyhow::Result<()> {
    anyhow::ensure!(
        cfg.studio.bridge_port != 0,
        "the bridge is off ([studio] bridge_port = 0)"
    );
    let port = cfg.studio.bridge_port;
    let mut ls = vec![
        TcpListener::bind(("127.0.0.1", port)).with_context(|| format!("port {port} is taken"))?,
    ];
    // The plugin asks for "localhost", which may resolve to ::1 first.
    if let Ok(l) = TcpListener::bind(("::1", port)) {
        ls.push(l);
    }
    for l in &ls {
        l.set_nonblocking(true)?;
    }
    let mut last = Instant::now();
    loop {
        let mut idle = true;
        for l in &ls {
            match l.accept() {
                Ok((s, _)) => {
                    idle = false;
                    s.set_nonblocking(false)?;
                    last = Instant::now();
                    let (paths, rovibe) = (paths.clone(), rovibe.to_path_buf());
                    std::thread::spawn(move || {
                        if let Err(e) = handle(s, &paths, &rovibe) {
                            eprintln!("rovibe bridge: {e:#}");
                        }
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.into()),
            }
        }
        if idle {
            if last.elapsed() > IDLE_EXIT {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The bridge answers on its port.
pub fn running(cfg: &Config) -> bool {
    cfg.studio.bridge_port != 0
        && TcpStream::connect_timeout(
            &([127, 0, 0, 1], cfg.studio.bridge_port).into(),
            Duration::from_millis(300),
        )
        .is_ok()
}

/// Starts `rovibe studio bridge` in the background unless it already runs.
pub fn ensure_running(cfg: &Config, rovibe: &Path) -> anyhow::Result<()> {
    if cfg.studio.bridge_port == 0 || running(cfg) {
        return Ok(());
    }
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new(rovibe);
    c.args(["studio", "bridge"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: setsid(2) is async-signal-safe and touches no Rust state.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    c.spawn().context("starting the Studio bridge")?;
    for _ in 0..20 {
        if running(cfg) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The plugin file

/// The plugin as a Studio model file (one Script), with the bridge's port in it. Written by hand: the
/// script's `Source` must be a `ProtectedString`, as Studio saves it.
pub fn plugin_rbxmx(port: u16) -> anyhow::Result<Vec<u8>> {
    let source = PLUGIN_SOURCE
        .replace("__PORT__", &port.to_string())
        .replace("__VERSION__", &PLUGIN_VERSION.to_string());
    anyhow::ensure!(
        !source.contains("]]>"),
        "the plugin source cannot go in CDATA"
    );
    Ok(format!(
        "<roblox version=\"4\">\n  <Item class=\"Script\" referent=\"RBX0\">\n    <Properties>\n      \
         <string name=\"Name\">RoVibe</string>\n      <ProtectedString name=\"Source\"><![CDATA[{source}]]>\
         </ProtectedString>\n    </Properties>\n  </Item>\n</roblox>\n"
    )
    .into_bytes())
}

fn walk_for(base: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if depth == 0 || out.len() > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(base) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        // Wine's Roblox folder, or a launcher's own (TuxBlox: <data>/tuxblox/roblox, with Versions/).
        let own = p
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("roblox"))
            && p.join("Versions").is_dir();
        if p.ends_with("AppData/Local/Roblox") || own {
            out.push(p.join("Plugins"));
            continue;
        }
        walk_for(&p, depth - 1, out);
    }
}

/// Where Studio reads local plugins: the config's, else the Wine prefixes RoVibe knows of.
pub fn plugin_dirs(cfg: &Config) -> Vec<PathBuf> {
    if let Some(d) = &cfg.studio.plugins_dir {
        return vec![crate::util::expand_tilde(d)];
    }
    let home = crate::util::home_dir();
    let mut out = vec![];
    for base in [
        home.join(".var/app"),
        home.join(".local/share/vinegar"),
        home.join(".wine/drive_c/users"),
    ] {
        walk_for(&base, 9, &mut out);
    }
    out
}

/// Writes the plugin into Studio's plugins folder; returns the file.
pub fn install_plugin(cfg: &Config, dir: Option<&Path>) -> anyhow::Result<PathBuf> {
    let d = match dir {
        Some(d) => d.to_path_buf(),
        None => plugin_dirs(cfg).into_iter().next().context(
            "Studio's plugins folder was not found: in Studio, Plugins > Plugins Folder shows it; \
             give it with --dir (or [studio] plugins_dir)",
        )?,
    };
    std::fs::create_dir_all(&d)?;
    let f = d.join("RoVibe.rbxmx");
    write_atomic(&f, &plugin_rbxmx(cfg.studio.bridge_port)?)?;
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(t: &Path) -> Paths {
        Paths {
            config_dir: t.join("c"),
            data_dir: t.join("d"),
            state_dir: t.join("s"),
        }
    }

    #[test]
    fn jobs_go_through_once() {
        let t = tempfile::tempdir().unwrap();
        let p = paths(t.path());
        let id = submit(&p, "diff", json!({ "name": "a" })).unwrap();
        let j = take_job(&p).unwrap();
        assert_eq!(j["kind"], "diff");
        assert!(take_job(&p).is_none());
        let d = dir(&p).join("results");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(format!("{id}.json")), r#"{"ok":true}"#).unwrap();
        assert_eq!(wait(&p, &id, Duration::from_secs(1)).unwrap()["ok"], true);
        // Taken in time, or withdrawn.
        let id = submit(&p, "multiplayer", json!({})).unwrap();
        assert!(wait_taken(&p, &id, Duration::from_millis(50)).is_err());
        assert!(take_job(&p).is_none());
        let id = submit(&p, "multiplayer", json!({})).unwrap();
        assert!(take_job(&p).is_some());
        wait_taken(&p, &id, Duration::ZERO).unwrap();
        // Nobody takes it: withdrawn.
        let id = submit(&p, "diff", json!({})).unwrap();
        let e = wait(&p, &id, Duration::from_millis(300)).unwrap_err();
        assert!(e.to_string().contains("did not take"), "{e}");
        assert!(take_job(&p).is_none());
        assert!(wait(&p, "../x", Duration::from_millis(1)).is_err());
    }

    #[test]
    fn requests_and_safety() {
        assert_eq!(unescape("a%20b+c%2Fd"), "a b c/d");
        assert_eq!(unescape("100%"), "100%");
        let mk = |h: Vec<(&str, &str)>| Request {
            method: "GET".into(),
            path: "/poll".into(),
            query: vec![],
            headers: h
                .into_iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect(),
            body: vec![],
        };
        assert!(local_only(&mk(vec![("Host", "127.0.0.1:34879")])));
        assert!(local_only(&mk(vec![("host", "localhost:34879")])));
        assert!(!local_only(&mk(vec![("Host", "evil.example:34879")])));
        assert!(!local_only(&mk(vec![
            ("Host", "127.0.0.1:34879"),
            ("Origin", "https://evil.example")
        ])));
        let t = ask_task("Make it glow", &["Workspace.Lamp".into()]);
        assert_eq!(t, "Make it glow\n\nSelected in Studio:\n- Workspace.Lamp");
    }

    #[test]
    fn the_plugin_file() {
        let x = String::from_utf8(plugin_rbxmx(4242).unwrap()).unwrap();
        assert!(x.contains("RoVibe"), "{x}");
        assert!(x.contains("localhost:4242"));
        assert!(!x.contains("__PORT__"));
        assert!(
            x.contains("<ProtectedString name=\"Source\"><![CDATA[--!nocheck"),
            "{x}"
        );
        // Studio's format: rbx_xml reads it back as one Script.
        let dom = rbx_xml::from_reader_default(x.as_bytes()).unwrap();
        let root = dom.root();
        assert_eq!(root.children().len(), 1);
        assert_eq!(dom.get_by_ref(root.children()[0]).unwrap().class, "Script");
        // The Luau reads.
        let src = PLUGIN_SOURCE
            .replace("__PORT__", "4242")
            .replace("__VERSION__", "3");
        let ast = full_moon::parse_fallible(&src, full_moon::LuaVersion::luau());
        assert!(ast.errors().is_empty(), "{:?}", ast.errors());
    }

    #[test]
    fn serves_polls_and_results() {
        let t = tempfile::tempdir().unwrap();
        let p = paths(t.path());
        let mut cfg = Config::default();
        // A free port.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        cfg.studio.bridge_port = port;
        {
            let (cfg, p) = (cfg.clone(), p.clone());
            std::thread::spawn(move || serve(&cfg, &p, Path::new("rovibe")));
        }
        for _ in 0..50 {
            if running(&cfg) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let call = |req: &str| -> String {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(req.as_bytes()).unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        let id = submit(&p, "snapshot", json!({ "name": "before" })).unwrap();
        let r = call(&format!(
            "GET /poll?place=Boat%20Race&placeId=12&v=1 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
        ));
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
        assert!(r.contains("\"kind\":\"snapshot\""), "{r}");
        let seen = connected(&p).unwrap();
        assert_eq!((seen.place.as_str(), seen.place_id), ("Boat Race", 12));
        let body = r#"{"ok":true,"count":3}"#;
        let r = call(&format!(
            "POST /result/{id} HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        ));
        assert!(r.starts_with("HTTP/1.1 200"), "{r}");
        assert_eq!(wait(&p, &id, Duration::from_secs(2)).unwrap()["count"], 3);
        let r = call("GET /hello HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: https://x.example\r\n\r\n");
        assert!(r.starts_with("HTTP/1.1 403"), "{r}");
    }

    #[test]
    fn dictates_for_the_panel() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let p = paths(t.path());
        let exe = |name: &str, body: &str| {
            let f = t.path().join(name);
            std::fs::write(&f, body).unwrap();
            std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
            f.display().to_string()
        };
        let mut cfg = Config::default();
        cfg.ui.language = "fr".into();
        // A recorder that writes its file and runs until stopped; a whisper that says its language.
        cfg.voice.recorder = exe(
            "arecord",
            "#!/bin/sh\nfor a; do f=$a; done\necho x > \"$f\"\ntrap 'exit 0' INT\nwhile :; do sleep 0.05; done\n",
        );
        cfg.voice.whisper = exe(
            "whisper-cli",
            "#!/bin/sh\nwhile [ $# -gt 0 ]; do [ \"$1\" = -l ] && L=$2; shift; done\necho \" [BLANK_AUDIO]\"\necho \" Bonjour, en $L.\"\n",
        );
        let model = t.path().join("ggml-base.bin");
        std::fs::write(&model, b"x").unwrap();
        cfg.voice.model = model.display().to_string();

        assert!(dictate(&cfg, &p, "/dictate/stop").is_err(), "not recording");
        dictate(&cfg, &p, "/dictate/start").unwrap();
        std::thread::sleep(Duration::from_millis(150));
        let r = dictate(&cfg, &p, "/dictate/stop").unwrap();
        // The language left on auto follows the window; whisper's "[BLANK_AUDIO]" is dropped.
        assert_eq!(r["text"], "Bonjour, en fr.");
        assert!(dictation().is_none());
        dictate(&cfg, &p, "/dictate/start").unwrap();
        dictate(&cfg, &p, "/dictate/cancel").unwrap();
        assert!(dictation().is_none());
        cfg.voice.model = String::new();
        let e = dictate(&cfg, &p, "/dictate/start").unwrap_err();
        assert!(e.to_string().contains("dictée"), "{e}");
    }

    #[test]
    fn finds_wine_and_launcher_plugin_folders() {
        let t = tempfile::tempdir().unwrap();
        let wine = t.path().join("a/drive_c/users/me/AppData/Local/Roblox");
        let own = t.path().join("b/data/tuxblox/roblox");
        std::fs::create_dir_all(&wine).unwrap();
        std::fs::create_dir_all(own.join("Versions/version-1")).unwrap();
        std::fs::create_dir_all(t.path().join("c/roblox")).unwrap(); // no Versions: not Studio's
        let mut out = vec![];
        walk_for(t.path(), 9, &mut out);
        out.sort();
        assert_eq!(out, vec![wine.join("Plugins"), own.join("Plugins")]);
    }
}

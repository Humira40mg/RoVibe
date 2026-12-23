//! Dictation with Voxtral through llama.cpp's server (`llama-server`), docs/VOICE.md.
//!
//! One server serves every program of the computer: RoVibe uses whichever answers at `[voice.voxtral]
//! url` (another dictation program may have started it) and starts its own only when nothing listens
//! there, so a second model is never loaded. It stops only the server it started itself, once nobody
//! dictated for `idle_minutes`, and asks again before each transcription, since another program may
//! stop its own server at any time.
//!
//! The server's output goes nowhere and the text is never written to a log.

use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::VoxtralSettings;
use crate::util::{expand_tilde, find_program};

/// The marker llama.cpp used before it drew one at random per start (`GET /props` gives it).
const DEFAULT_MARKER: &str = "<__media__>";

/// What `GET /health` says.
#[derive(Debug, Clone, PartialEq)]
pub enum Health {
    /// Ready to transcribe.
    Ready,
    /// Something answers but is not ready: loading its model, or busy. Never start a second one.
    Waiting,
    /// Nothing listens there.
    Nobody,
}

fn agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        // The server is on this computer: never through a proxy.
        .proxy(None)
        .timeout_global(Some(timeout))
        .build()
        .into()
}

fn url(s: &VoxtralSettings, path: &str) -> String {
    format!("{}{path}", s.url.trim().trim_end_matches('/'))
}

/// Nothing listens (as opposed to an answer that is slow or odd).
fn refused(e: &ureq::Error) -> bool {
    match e {
        ureq::Error::ConnectionFailed => true,
        ureq::Error::Io(io) => matches!(
            io.kind(),
            std::io::ErrorKind::ConnectionRefused
                | std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::UnexpectedEof
        ),
        _ => false,
    }
}

pub fn health(s: &VoxtralSettings) -> Health {
    match agent(Duration::from_secs(2)).get(url(s, "/health")).call() {
        Ok(r) if r.status().as_u16() == 200 => Health::Ready,
        Ok(_) => Health::Waiting,
        Err(e) if refused(&e) => Health::Nobody,
        Err(_) => Health::Waiting,
    }
}

/// `--host` and `--port` of the server to start, from `url`.
fn host_port(s: &VoxtralSettings) -> anyhow::Result<(String, u16)> {
    let u = s.url.trim();
    let rest = u
        .strip_prefix("http://")
        .with_context(|| format!("[voice.voxtral] url {u} must start with http://"))?;
    let hostport = rest.split('/').next().unwrap_or("");
    let (host, port) = hostport
        .rsplit_once(':')
        .with_context(|| format!("[voice.voxtral] url {u} needs a port (http://127.0.0.1:8765)"))?;
    let port = port
        .parse()
        .with_context(|| format!("[voice.voxtral] url {u}: bad port"))?;
    Ok((host.to_string(), port))
}

pub fn server_program(s: &VoxtralSettings) -> Option<PathBuf> {
    let p = s.server.trim();
    find_program(if p.is_empty() { "llama-server" } else { p })
}

fn file(f: &str) -> Option<PathBuf> {
    let f = f.trim();
    (!f.is_empty())
        .then(|| expand_tilde(f))
        .filter(|p| p.is_file())
}

pub fn model(s: &VoxtralSettings) -> Option<PathBuf> {
    file(&s.model)
}

pub fn mmproj(s: &VoxtralSettings) -> Option<PathBuf> {
    file(&s.mmproj)
}

/// What starting a server needs and is missing, in plain words.
fn missing_files(s: &VoxtralSettings) -> Vec<String> {
    let mut m = vec![];
    if server_program(s).is_none() {
        m.push(if s.server.trim().is_empty() {
            "llama.cpp's llama-server not found: build llama.cpp and set [voice.voxtral] server"
                .into()
        } else {
            format!("llama-server {} not found", s.server.trim())
        });
    }
    for (what, key, v) in [
        ("Voxtral model", "model", &s.model),
        ("audio projector (mmproj)", "mmproj", &s.mmproj),
    ] {
        if file(v).is_none() {
            m.push(if v.trim().is_empty() {
                format!("no {what}: set [voice.voxtral] {key} to its .gguf file")
            } else {
                format!("{what} {} not found", v.trim())
            });
        }
    }
    m
}

/// What dictation with Voxtral is missing: nothing when a server already answers, else what starting
/// one needs.
pub fn missing(s: &VoxtralSettings) -> Vec<String> {
    let m = missing_files(s);
    if m.is_empty() || health(s) != Health::Nobody {
        return vec![];
    }
    m
}

// ---- the server RoVibe started ----

/// Kept in `<state>/voice/voxtral-server.json` so any RoVibe process (window, Studio bridge, command
/// line) knows which server is RoVibe's own, and when it was last used.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Ours {
    pid: i32,
    /// When it started (`/proc/<pid>/stat`), to tell it from another process that got the same number
    /// later.
    started: u64,
    url: String,
    last_used: i64,
}

fn voice_dir() -> PathBuf {
    crate::paths::Paths::from_env().state_dir.join("voice")
}

fn ours_file() -> PathBuf {
    voice_dir().join("voxtral-server.json")
}

fn read_ours() -> Option<Ours> {
    serde_json::from_str(&std::fs::read_to_string(ours_file()).ok()?).ok()
}

fn write_ours(o: &Ours) {
    let f = ours_file();
    let _ = std::fs::create_dir_all(voice_dir());
    let tmp = f.with_extension(format!("json.{}", std::process::id()));
    if std::fs::write(&tmp, serde_json::to_vec(o).unwrap_or_default()).is_ok() {
        let _ = std::fs::rename(&tmp, &f);
    }
}

/// A process's state letter and start time (clock ticks since boot), from `/proc/<pid>/stat`.
fn stat(pid: i32) -> Option<(char, u64)> {
    let st = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // After the name in parentheses: state is field 3, start time field 22.
    let rest: Vec<&str> = st.rsplit_once(')')?.1.split_whitespace().collect();
    Some((rest.first()?.chars().next()?, rest.get(19)?.parse().ok()?))
}

/// The process is still the server RoVibe started (not exited, not a zombie, not a newer process with
/// the same number).
fn alive(o: &Ours) -> bool {
    stat(o.pid).is_some_and(|(state, started)| state != 'Z' && started == o.started)
}

/// The child this process started, to collect its exit (no zombie left behind).
static CHILD: Mutex<Option<Child>> = Mutex::new(None);

fn collect_child() {
    if let Ok(mut c) = CHILD.lock()
        && let Some(ch) = c.as_mut()
        && !matches!(ch.try_wait(), Ok(None))
    {
        *c = None;
    }
}

/// Notes that dictation is in use, so RoVibe's own server is not stopped under it.
fn touch() {
    if let Some(mut o) = read_ours() {
        o.last_used = crate::util::now();
        write_ours(&o);
    }
}

/// Holds `<state>/voice/voxtral.lock` (flock) while deciding whether to start a server, so two RoVibe
/// processes never start one each.
struct Lock(#[allow(dead_code)] std::fs::File);

fn lock() -> anyhow::Result<Lock> {
    use std::os::fd::AsRawFd;
    std::fs::create_dir_all(voice_dir())?;
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(voice_dir().join("voxtral.lock"))?;
    // SAFETY: flock(2) on a descriptor we own; released when the file closes.
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
        bail!("cannot lock {}", voice_dir().join("voxtral.lock").display());
    }
    Ok(Lock(f))
}

/// The command that starts a server, for this computer's files.
fn command(s: &VoxtralSettings) -> anyhow::Result<Vec<String>> {
    let m = missing_files(s);
    if !m.is_empty() {
        bail!("Voxtral cannot start: {}", m.join("; "));
    }
    let (host, port) = host_port(s)?;
    let mut c = vec![
        server_program(s).unwrap_or_default().display().to_string(),
        "-m".into(),
        model(s).unwrap_or_default().display().to_string(),
        "--mmproj".into(),
        mmproj(s).unwrap_or_default().display().to_string(),
    ];
    c.extend(s.args.iter().cloned());
    c.extend(["--host".into(), host, "--port".into(), port.to_string()]);
    Ok(c)
}

/// Starts RoVibe's own server, if nothing listens yet (asked again under the lock).
fn start_ours(s: &VoxtralSettings) -> anyhow::Result<()> {
    let _l = lock()?;
    if health(s) != Health::Nobody {
        return Ok(());
    }
    let c = command(s)?;
    let child = Command::new(&c[0])
        .args(&c[1..])
        .stdin(Stdio::null())
        // Nothing it prints is kept: no dictated text in any log.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group: a Ctrl+C in a terminal running `rovibe` does not stop it mid-load.
        .process_group(0)
        .spawn()
        .with_context(|| format!("starting {}", c[0]))?;
    let pid = child.id() as i32;
    write_ours(&Ours {
        pid,
        started: stat(pid).map(|(_, t)| t).unwrap_or(0),
        url: s.url.trim().to_string(),
        last_used: crate::util::now(),
    });
    collect_child();
    if let Ok(mut slot) = CHILD.lock() {
        *slot = Some(child);
    }
    Ok(())
}

/// Makes sure a server answers at `url`: reuses one that does, waits for one loading, starts RoVibe's
/// own when nothing listens.
pub fn ensure(s: &VoxtralSettings) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(s.start_timeout_secs.max(5));
    let mut started = false;
    loop {
        match health(s) {
            Health::Ready => return Ok(()),
            Health::Nobody if !started => {
                let m = missing_files(s);
                if !m.is_empty() {
                    bail!("Voxtral cannot start: {}", m.join("; "));
                }
                start_ours(s)?;
                started = true;
            }
            Health::Nobody => {
                if read_ours().is_some_and(|o| !alive(&o)) {
                    collect_child();
                    // Another program may have taken the port meanwhile.
                    if health(s) == Health::Nobody {
                        let cmd = command(s).map(|c| c.join(" ")).unwrap_or_default();
                        bail!(
                            "the Voxtral server stopped while loading its model (not enough graphics \
                             memory?). Run it in a terminal to see why: {cmd}"
                        );
                    }
                }
            }
            Health::Waiting => {}
        }
        if Instant::now() > deadline {
            bail!(
                "the Voxtral server at {} was not ready after {} s",
                s.url.trim(),
                s.start_timeout_secs
            );
        }
        std::thread::sleep(Duration::from_millis(300));
    }
}

/// Starts loading the model while someone speaks (errors wait for the transcription).
pub fn warm(s: &VoxtralSettings) {
    let s = s.clone();
    std::thread::spawn(move || {
        touch();
        if missing_files(&s).is_empty() {
            let _ = ensure(&s);
        }
    });
}

/// Stops RoVibe's own server once unused for `idle_minutes` (call it now and then), or right away with
/// `now`. A server another program started is never touched.
pub fn stop_idle(s: &VoxtralSettings, now: bool) {
    collect_child();
    let Some(o) = read_ours() else { return };
    if !alive(&o) {
        let _ = std::fs::remove_file(ours_file());
        return;
    }
    let idle = crate::util::now() - o.last_used;
    if !now && (s.idle_minutes == 0 || idle < s.idle_minutes as i64 * 60) {
        return;
    }
    let Ok(_l) = lock() else { return };
    // SAFETY: kill(2) has no memory-safety preconditions; the process was checked to be ours.
    unsafe {
        libc::kill(o.pid, libc::SIGTERM);
    }
    for _ in 0..50 {
        collect_child();
        if !alive(&o) {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if alive(&o) {
        // SAFETY: as above.
        unsafe {
            libc::kill(o.pid, libc::SIGKILL);
        }
    }
    collect_child();
    let _ = std::fs::remove_file(ours_file());
}

// ---- transcription ----

/// `[INST]<marker>[/INST]lang:fr[TRANSCRIBE]`: Voxtral's transcription mode (never chat). Without a
/// language Voxtral guesses it.
fn prompt(marker: &str, lang: &str) -> String {
    let lang = lang.trim();
    if lang.is_empty() || lang.eq_ignore_ascii_case("auto") {
        format!("[INST]{marker}[/INST][TRANSCRIBE]")
    } else {
        format!("[INST]{marker}[/INST]lang:{lang}[TRANSCRIBE]")
    }
}

fn body(marker: &str, lang: &str, wav: &[u8]) -> Value {
    use base64::Engine;
    json!({
        "prompt": {
            "prompt_string": prompt(marker, lang),
            "multimodal_data": [base64::engine::general_purpose::STANDARD.encode(wav)],
        },
        "temperature": 0,
        "n_predict": 2048,
        "cache_prompt": false,
    })
}

enum Failed {
    /// The server went away (another program stopped it): try again once.
    Gone,
    Other(anyhow::Error),
}

fn answer(
    r: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
    what: &str,
) -> Result<Value, Failed> {
    let mut r = match r {
        Ok(r) => r,
        Err(e) if refused(&e) => return Err(Failed::Gone),
        Err(e) => return Err(Failed::Other(anyhow::anyhow!("Voxtral {what}: {e}"))),
    };
    let status = r.status().as_u16();
    let mut text = String::new();
    let _ = r
        .body_mut()
        .as_reader()
        .take(64 << 20)
        .read_to_string(&mut text);
    if status == 503 {
        return Err(Failed::Gone);
    }
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !(200..300).contains(&status) {
        // The server's own words about the error, never the text (it holds none on an error).
        let why = v["error"]["message"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(200)
            .collect::<String>();
        return Err(Failed::Other(anyhow::anyhow!(
            "Voxtral {what}: the server answered {status} {why}"
        )));
    }
    Ok(v)
}

fn once(s: &VoxtralSettings, lang: &str, wav: &[u8]) -> Result<String, Failed> {
    let props = answer(
        agent(Duration::from_secs(10)).get(url(s, "/props")).call(),
        "props",
    )?;
    // Drawn at random each time a server starts: read it every time.
    let marker = props["media_marker"].as_str().unwrap_or(DEFAULT_MARKER);
    let v = answer(
        agent(Duration::from_secs(180))
            .post(url(s, "/completion"))
            .send_json(body(marker, lang, wav)),
        "transcription",
    )?;
    v["content"]
        .as_str()
        .map(|t| t.trim().to_string())
        .ok_or_else(|| Failed::Other(anyhow::anyhow!("Voxtral answered without a text")))
}

/// Transcribes a WAV file (16 kHz, mono, 16 bits) with Voxtral.
pub fn transcribe(s: &VoxtralSettings, lang: &str, wav: &Path) -> anyhow::Result<String> {
    let audio = std::fs::read(wav).with_context(|| format!("reading {}", wav.display()))?;
    touch();
    for attempt in 0..2 {
        ensure(s)?;
        match once(s, lang, &audio) {
            Ok(t) => {
                touch();
                return Ok(t);
            }
            Err(Failed::Gone) if attempt == 0 => continue,
            Err(Failed::Gone) => bail!("the Voxtral server at {} went away", s.url.trim()),
            Err(Failed::Other(e)) => return Err(e),
        }
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_for_a_transcription_not_a_chat() {
        assert_eq!(
            prompt("<__media_x__>", "fr"),
            "[INST]<__media_x__>[/INST]lang:fr[TRANSCRIBE]"
        );
        assert_eq!(prompt("<m>", "auto"), "[INST]<m>[/INST][TRANSCRIBE]");
        let b = body("<m>", "en", b"RIFF");
        assert_eq!(b["prompt"]["multimodal_data"][0], "UklGRg==");
        assert_eq!(b["temperature"], 0);
        assert_eq!(b["cache_prompt"], false);
    }

    #[test]
    fn starts_on_the_port_of_its_url() {
        let s = VoxtralSettings::default();
        assert_eq!(host_port(&s).unwrap(), ("127.0.0.1".into(), 8765));
        let bad = VoxtralSettings {
            url: "http://localhost".into(),
            ..Default::default()
        };
        assert!(host_port(&bad).is_err());
    }

    #[test]
    fn says_what_is_missing_to_start() {
        let s = VoxtralSettings {
            url: "http://127.0.0.1:9".into(),
            server: "/nonexistent/llama-server".into(),
            ..Default::default()
        };
        let m = missing(&s);
        assert_eq!(m.len(), 3, "{m:?}");
        assert!(m[0].contains("/nonexistent/llama-server"));
        assert!(m[1].contains("[voice.voxtral] model"));
        let e = ensure(&s).unwrap_err().to_string();
        assert!(e.contains("Voxtral cannot start"), "{e}");
    }
}

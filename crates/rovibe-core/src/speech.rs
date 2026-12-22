//! Employees' replies read aloud. The voice is [Piper](https://github.com/OHF-Voice/piper1-gpl): small,
//! local, on the processor, the same for everyone. `rovibe voice speech-setup` installs it in RoVibe's data
//! folder (a Python environment with `piper-tts`, about 200 MB) with the voice of the window's language
//! (about 60 MB). Until then, espeak-ng speaks when it is installed. Engine `command` runs any program
//! that reads the text on stdin and speaks it (docs/VOICE.md).
//!
//! Piper streams raw audio, sentence by sentence, into a player (pw-play, paplay, aplay or ffplay): the
//! first words are heard before the whole text is made.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Serialize;

use crate::config::SpeechSettings;
use crate::paths::Paths;
use crate::util::{expand_tilde, find_program};

/// The Piper voice of each window language (rhasspy/piper-voices).
pub const VOICES: [(&str, &str); 5] = [
    ("en", "en_US-lessac-medium"),
    ("fr", "fr_FR-siwis-medium"),
    ("es", "es_ES-davefx-medium"),
    ("pt", "pt_BR-faber-medium"),
    ("de", "de_DE-thorsten-medium"),
];

/// Most characters read at once (a long report is cut, the end is not read).
pub const MAX_CHARS: usize = 6000;

const VOICES_URL: &str = "https://huggingface.co/rhasspy/piper-voices/resolve/main";
const PLAYERS: [&str; 4] = ["pw-play", "paplay", "aplay", "ffplay"];

pub fn speech_dir(paths: &Paths) -> PathBuf {
    paths.data_dir.join("speech")
}

fn venv(paths: &Paths) -> PathBuf {
    speech_dir(paths).join("piper")
}

pub fn voices_dir(paths: &Paths) -> PathBuf {
    speech_dir(paths).join("voices")
}

/// The Piper program: the configured one, else the one `speech-setup` installed, else `piper-tts` on the
/// PATH. A bare `piper` on the PATH is not taken: on many systems it is a mouse settings app.
pub fn piper(s: &SpeechSettings, paths: &Paths) -> Option<PathBuf> {
    if !s.piper.trim().is_empty() {
        return find_program(s.piper.trim());
    }
    let own = venv(paths).join("bin/piper");
    if own.is_file() {
        return Some(own);
    }
    find_program("piper-tts")
}

/// The voice for `lang`: its name and, once downloaded (model and its `.json`), its model file.
pub fn voice(s: &SpeechSettings, paths: &Paths, lang: &str) -> (String, Option<PathBuf>) {
    let v = s.voice.trim();
    if v.ends_with(".onnx") || v.contains('/') {
        let p = expand_tilde(v);
        let name = p
            .file_stem()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let ok = p.is_file() && json_of(&p).is_file();
        return (name, ok.then_some(p));
    }
    let name = if v.is_empty() {
        default_voice(lang).to_string()
    } else {
        v.to_string()
    };
    let p = voices_dir(paths).join(format!("{name}.onnx"));
    let ok = p.is_file() && json_of(&p).is_file();
    (name, ok.then_some(p))
}

/// The voice of a window language (English for any other).
pub fn default_voice(lang: &str) -> &'static str {
    let code = crate::i18n::normalize(lang).unwrap_or("en");
    VOICES
        .iter()
        .find(|(l, _)| *l == code)
        .map_or(VOICES[0].1, |(_, v)| v)
}

fn json_of(model: &Path) -> PathBuf {
    let mut s = model.as_os_str().to_owned();
    s.push(".json");
    PathBuf::from(s)
}

/// The voice's sample rate, from its `.onnx.json` (22050 Hz when it does not say).
pub fn sample_rate(model: &Path) -> u32 {
    std::fs::read_to_string(json_of(model))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .and_then(|j| j["audio"]["sample_rate"].as_u64())
        .map_or(22050, |r| r as u32)
}

pub fn player(s: &SpeechSettings) -> Option<PathBuf> {
    if !s.player.trim().is_empty() {
        return find_program(s.player.trim());
    }
    PLAYERS.iter().find_map(|p| find_program(p))
}

/// Arguments that make `program` play raw 16-bit mono audio at `rate` from stdin.
fn raw_player_args(program: &Path, rate: u32) -> Option<Vec<String>> {
    let r = rate.to_string();
    let name = program.file_name()?.to_str()?;
    let a: Vec<&str> = match name {
        "pw-play" | "pw-cat" => {
            // Without --raw, pw-play takes stdin for a sound file and refuses it ("Format not
            // recognised"), which cuts Piper off.
            let mut a = vec![
                "--raw",
                "--rate",
                &r,
                "--channels",
                "1",
                "--format",
                "s16",
                "-",
            ];
            if name == "pw-cat" {
                a.insert(0, "--playback");
            }
            a
        }
        "paplay" | "pacat" => vec![
            "--raw",
            "--format=s16le",
            "--channels=1",
            // paplay takes --rate=N only (one argument).
            "",
        ],
        "aplay" => vec!["-q", "-t", "raw", "-f", "S16_LE", "-c", "1", "-r", &r, "-"],
        "ffplay" => vec![
            "-hide_banner",
            "-loglevel",
            "error",
            "-nodisp",
            "-autoexit",
            "-f",
            "s16le",
            "-ar",
            &r,
            "-ch_layout",
            "mono",
            "-i",
            "-",
        ],
        _ => return None,
    };
    let mut a: Vec<String> = a.into_iter().map(String::from).collect();
    if let Some(last) = a.last_mut().filter(|l| l.is_empty()) {
        *last = format!("--rate={rate}");
    }
    Some(a)
}

/// The espeak-ng program (or the older espeak).
pub fn espeak() -> Option<PathBuf> {
    find_program("espeak-ng").or_else(|| find_program("espeak"))
}

/// How text would be read now.
#[derive(Debug, Clone)]
enum Engine {
    Piper {
        program: PathBuf,
        model: PathBuf,
        player: PathBuf,
    },
    Espeak(PathBuf),
    Command(String),
}

/// What reading aloud uses and lacks, for `rovibe voice speech-check` and the window.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// The engine asked for (`auto`, `piper`…).
    pub engine: String,
    /// What would speak now: `piper`, `espeak`, `command`, or none.
    pub speaks_with: Option<String>,
    pub piper: Option<String>,
    pub voice: String,
    pub voice_file: Option<String>,
    pub player: Option<String>,
    pub espeak: Option<String>,
    /// Whether `speech-setup` would install something (Piper or the voice is missing).
    pub can_set_up: bool,
    /// What is missing, in plain words (empty when Piper is ready, or another engine is chosen and ready).
    pub missing: Vec<String>,
}

impl Check {
    pub fn ready(&self) -> bool {
        self.speaks_with.is_some()
    }
}

fn engine_name(s: &SpeechSettings) -> String {
    let e = s.engine.trim().to_lowercase();
    if e.is_empty() { "auto".into() } else { e }
}

pub fn check(s: &SpeechSettings, paths: &Paths, lang: &str) -> Check {
    let p = piper(s, paths);
    let (name, model) = voice(s, paths, lang);
    let pl = player(s);
    let es = espeak();
    let engine = engine_name(s);
    let mut missing = vec![];
    if p.is_none() {
        missing.push(if s.piper.trim().is_empty() {
            "Piper is not installed (rovibe voice speech-setup)".to_string()
        } else {
            format!("Piper « {} » not found", s.piper.trim())
        });
    }
    if model.is_none() {
        missing.push(format!(
            "the voice {name} is not downloaded (rovibe voice speech-setup)"
        ));
    }
    if pl.is_none() {
        missing.push(if s.player.trim().is_empty() {
            "no player: install pipewire (pw-play), pulseaudio-utils (paplay), alsa-utils (aplay) or ffmpeg"
                .to_string()
        } else {
            format!("player « {} » not found", s.player.trim())
        });
    }
    let piper_ready = p.is_some() && model.is_some() && pl.is_some();
    let speaks_with = match engine.as_str() {
        "off" => None,
        "piper" => piper_ready.then(|| "piper".to_string()),
        "espeak" => es.as_ref().map(|_| "espeak".to_string()),
        "command" => (!s.command.trim().is_empty()).then(|| "command".to_string()),
        _ if piper_ready => Some("piper".into()),
        _ => es.as_ref().map(|_| "espeak".to_string()),
    };
    match engine.as_str() {
        "off" => missing = vec!["reading aloud is off ([speech] engine = \"off\")".into()],
        "espeak" if es.is_none() => missing = vec!["espeak-ng is not installed".into()],
        "espeak" | "command" => missing.clear(),
        _ => {}
    }
    if engine == "command" && s.command.trim().is_empty() {
        missing = vec!["no command ([speech] command in config.toml)".into()];
    }
    Check {
        engine,
        speaks_with,
        piper: p.map(|p| p.display().to_string()),
        voice: name,
        voice_file: model.map(|p| p.display().to_string()),
        player: pl.map(|p| p.display().to_string()),
        espeak: es.map(|p| p.display().to_string()),
        can_set_up: !piper_ready,
        missing,
    }
}

fn engine(s: &SpeechSettings, paths: &Paths, lang: &str) -> anyhow::Result<Engine> {
    let c = check(s, paths, lang);
    Ok(match c.speaks_with.as_deref() {
        Some("piper") => Engine::Piper {
            program: c.piper.map(PathBuf::from).context("no Piper")?,
            model: c.voice_file.map(PathBuf::from).context("no voice")?,
            player: c.player.map(PathBuf::from).context("no player")?,
        },
        Some("espeak") => Engine::Espeak(c.espeak.map(PathBuf::from).context("no espeak-ng")?),
        Some("command") => Engine::Command(s.command.trim().to_string()),
        _ => bail!(
            "{}",
            c.missing
                .first()
                .cloned()
                .unwrap_or_else(|| "nothing can read aloud".into())
        ),
    })
}

/// The text a reply is read as: no code blocks, links read by their words, no Markdown marks, no web
/// addresses or file paths given with the message; at most [`MAX_CHARS`] characters.
pub fn spoken_text(markdown: &str) -> String {
    let (text, _files) = crate::attachments::split(markdown);
    let mut lines = vec![];
    let mut in_code = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_code = !in_code;
            continue;
        }
        if in_code {
            continue;
        }
        // Table rules (|---|---|) and horizontal rules.
        if !t.is_empty()
            && t.chars()
                .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '*' | '_' | '='))
        {
            continue;
        }
        let t = t
            .trim_start_matches('#')
            .trim_start_matches('>')
            .trim_start();
        let t = t
            .strip_prefix("- [ ] ")
            .or_else(|| t.strip_prefix("- [x] "))
            .or_else(|| t.strip_prefix("- "))
            .or_else(|| t.strip_prefix("* "))
            .or_else(|| t.strip_prefix("+ "))
            .unwrap_or(t);
        let t = inline(t);
        let t = t.trim();
        if !t.is_empty() {
            lines.push(t.to_string());
        }
    }
    let mut out = String::new();
    for l in lines {
        if out.chars().count() + l.chars().count() > MAX_CHARS {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&l);
    }
    out
}

/// One line without Markdown: `[words](url)` → words, no `*`, `_`, `` ` ``, `|`, web addresses.
fn inline(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(i) = rest.find('[') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find("](") {
            Some(j) if !after[..j].contains('[') => {
                let words = &after[..j];
                let tail = &after[j + 2..];
                match tail.find(')') {
                    Some(k) => {
                        out.push_str(words);
                        rest = &tail[k + 1..];
                    }
                    None => {
                        out.push_str(words);
                        rest = "";
                    }
                }
            }
            _ => {
                out.push('[');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    let words: Vec<String> = out
        .split_whitespace()
        .filter(|w| !(w.contains("://") || w.starts_with("www.")))
        .map(|w| {
            w.chars()
                .filter(|c| !matches!(c, '*' | '`' | '|' | '<' | '>'))
                .collect::<String>()
        })
        .map(|w| {
            // __bold__ / _italic_ around a word, not snake_case inside it.
            w.trim_matches('_').to_string()
        })
        .filter(|w| !w.is_empty())
        .collect();
    words.join(" ")
}

/// A reading in progress: stop it, or ask whether it is over and how it went.
pub struct Reading {
    /// The programs, in the order sound goes through them (Piper, then the player).
    children: Vec<Child>,
    /// What each wrote on stderr (its last lines say why it failed).
    errors: Vec<Arc<Mutex<String>>>,
}

/// Keeps what a child writes on stderr (the last 4 KB), read from another thread.
fn keep_stderr(child: &mut Child) -> Arc<Mutex<String>> {
    let out = Arc::new(Mutex::new(String::new()));
    if let Some(mut err) = child.stderr.take() {
        let out = out.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
                o.push_str(&String::from_utf8_lossy(&buf[..n]));
                if o.len() > 4096 {
                    let cut = o.len() - 4096;
                    let cut = (cut..o.len()).find(|i| o.is_char_boundary(*i)).unwrap_or(0);
                    o.drain(..cut);
                }
            }
        });
    }
    out
}

impl Reading {
    fn new(mut children: Vec<Child>) -> Reading {
        let errors = children.iter_mut().map(keep_stderr).collect();
        Reading { children, errors }
    }
}

impl Reading {
    /// Whether every process has ended (the text was read, or a program failed).
    pub fn is_done(&mut self) -> bool {
        self.children
            .iter_mut()
            .all(|c| !matches!(c.try_wait(), Ok(None)))
    }

    /// Stops reading now (each program with what it started: a `command` may run several).
    pub fn stop(mut self) {
        for c in &mut self.children {
            // Each runs in its own process group (see `spawn`).
            // SAFETY: kill(2) has no memory-safety preconditions.
            unsafe {
                libc::kill(-(c.id() as libc::pid_t), libc::SIGKILL);
            }
            let _ = c.kill();
        }
        for c in &mut self.children {
            let _ = c.wait();
        }
    }

    /// Once it is over ([`Reading::is_done`]): why it failed, if it did. The player is looked at first:
    /// when it refuses the sound, Piper only sees its pipe cut.
    pub fn failure(&mut self) -> Option<String> {
        let mut why = None;
        for (c, err) in self.children.iter_mut().zip(&self.errors).rev() {
            let Ok(st) = c.wait() else { continue };
            if st.success() {
                continue;
            }
            // Its stderr may still be on its way.
            std::thread::sleep(Duration::from_millis(30));
            let err = err.lock().unwrap_or_else(|e| e.into_inner());
            let last = err
                .lines()
                .rev()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("");
            why = Some(if last.is_empty() {
                format!("the voice program stopped with {st}")
            } else {
                format!("the voice program stopped with {st}: {last}")
            });
            break;
        }
        why
    }

    /// Waits until it is read (for the command line); `max` at most, then stops.
    pub fn wait(mut self, max: Duration) -> anyhow::Result<()> {
        let end = std::time::Instant::now() + max;
        while !self.is_done() {
            if std::time::Instant::now() > end {
                self.stop();
                bail!("still reading after {} s: stopped", max.as_secs());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        match self.failure() {
            Some(why) => bail!("{why}"),
            None => Ok(()),
        }
    }
}

/// Feeds `text` to a child's stdin from another thread (a pipe holds only so much).
fn feed(child: &mut Child, text: String) {
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(text.as_bytes());
            let _ = stdin.write_all(b"\n");
        });
    }
}

/// Starts reading `text` (Markdown: see [`spoken_text`]) in `lang` (the window's language for the voice).
pub fn speak(s: &SpeechSettings, paths: &Paths, lang: &str, text: &str) -> anyhow::Result<Reading> {
    let text = spoken_text(text);
    if text.is_empty() {
        bail!("nothing to read");
    }
    let lang = crate::i18n::normalize(lang).unwrap_or("en");
    let speed = if s.speed.is_finite() && s.speed > 0.2 {
        s.speed.min(3.0)
    } else {
        1.0
    };
    match engine(s, paths, lang)? {
        Engine::Piper {
            program,
            model,
            player,
        } => {
            let rate = sample_rate(&model);
            let args = raw_player_args(&player, rate).with_context(|| {
                format!(
                    "{} is not a player RoVibe knows (pw-play, paplay, aplay, ffplay)",
                    player.display()
                )
            })?;
            let mut synth = Command::new(&program)
                .arg("-m")
                .arg(&model)
                .arg("--output-raw")
                .arg("--length-scale")
                .arg(format!("{:.3}", 1.0 / speed))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .process_group(0)
                .spawn()
                .with_context(|| format!("starting {}", program.display()))?;
            let audio = synth.stdout.take().context("no audio from Piper")?;
            let play = Command::new(&player)
                .args(&args)
                .stdin(Stdio::from(audio))
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .process_group(0)
                .spawn();
            let play = match play {
                Ok(p) => p,
                Err(e) => {
                    let _ = synth.kill();
                    let _ = synth.wait();
                    return Err(e).with_context(|| format!("starting {}", player.display()));
                }
            };
            feed(&mut synth, text);
            Ok(Reading::new(vec![synth, play]))
        }
        Engine::Espeak(program) => {
            let wpm = ((175.0 * speed) as u32).to_string();
            let mut c = Command::new(&program)
                .args(["-v", lang, "-s", &wpm, "--stdin"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .process_group(0)
                .spawn()
                .with_context(|| format!("starting {}", program.display()))?;
            feed(&mut c, text);
            Ok(Reading::new(vec![c]))
        }
        Engine::Command(cmd) => {
            let mut c = Command::new("sh")
                .arg("-c")
                .arg(&cmd)
                .env("ROVIBE_SPEECH_LANG", lang)
                .env("ROVIBE_SPEECH_SPEED", format!("{speed}"))
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .process_group(0)
                .spawn()
                .with_context(|| format!("starting {cmd}"))?;
            feed(&mut c, text);
            Ok(Reading::new(vec![c]))
        }
    }
}

/// Where voices are downloaded from: `$ROVIBE_PIPER_VOICES_URL` (tests), else Hugging Face.
fn voices_base() -> String {
    std::env::var("ROVIBE_PIPER_VOICES_URL")
        .ok()
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| VOICES_URL.to_string())
}

/// The address of a voice's file under `base`.
fn voice_url(base: &str, name: &str, ext: &str) -> anyhow::Result<String> {
    // fr_FR-siwis-medium → fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx
    let mut parts = name.splitn(3, '-');
    let (Some(code), Some(who), Some(quality)) = (parts.next(), parts.next(), parts.next()) else {
        bail!("« {name} » is not a Piper voice name (like fr_FR-siwis-medium)");
    };
    let family = code.split('_').next().unwrap_or(code);
    if family.is_empty() || who.is_empty() || quality.is_empty() || name.contains('/') {
        bail!("« {name} » is not a Piper voice name (like fr_FR-siwis-medium)");
    }
    Ok(format!(
        "{}/{family}/{code}/{who}/{quality}/{name}{ext}",
        base.trim_end_matches('/')
    ))
}

fn download(url: &str, to: &Path) -> anyhow::Result<u64> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(600)))
        .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut r = agent
        .get(url)
        .call()
        .with_context(|| format!("downloading {url}"))?;
    let status = r.status().as_u16();
    if !(200..300).contains(&status) {
        bail!("downloading {url}: the server answered {status}");
    }
    let tmp = to.with_extension("part");
    let mut f =
        std::fs::File::create(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
    let n = std::io::copy(
        &mut r.body_mut().with_config().limit(500 << 20).reader(),
        &mut f,
    )
    .with_context(|| format!("downloading {url}"))?;
    f.flush()?;
    drop(f);
    std::fs::rename(&tmp, to)?;
    Ok(n)
}

/// What `setup` did.
#[derive(Debug, Clone, Serialize)]
pub struct Setup {
    pub piper: String,
    pub installed_piper: bool,
    pub voice: String,
    pub voice_file: String,
    pub downloaded_voice: bool,
}

/// Installs what Piper needs and lacks: `piper-tts` in a Python environment of RoVibe's data folder (unless
/// a Piper program is already found), and the voice (`voice_name`, else the one of `lang`). `step` hears
/// what is being done.
pub fn setup(
    s: &SpeechSettings,
    paths: &Paths,
    lang: &str,
    voice_name: Option<&str>,
    mut step: impl FnMut(&str),
) -> anyhow::Result<Setup> {
    let mut s = s.clone();
    if let Some(v) = voice_name.filter(|v| !v.trim().is_empty()) {
        s.voice = v.trim().to_string();
    }
    let mut installed_piper = false;
    let program = match piper(&s, paths) {
        Some(p) => p,
        None => {
            if !s.piper.trim().is_empty() {
                bail!("Piper « {} » not found ([speech] piper)", s.piper.trim());
            }
            let python = find_program("python3")
                .or_else(|| find_program("python"))
                .context("Python 3 is needed to install Piper (python3 not found)")?;
            let dir = venv(paths);
            std::fs::create_dir_all(speech_dir(paths))?;
            if !dir.join("bin/pip").is_file() {
                step("Creating a Python environment for Piper…");
                run(Command::new(&python).arg("-m").arg("venv").arg(&dir))
                    .context("python3 -m venv failed (on Debian/Ubuntu: install python3-venv)")?;
            }
            step("Installing Piper (about 200 MB)…");
            run(Command::new(dir.join("bin/pip")).args([
                "install",
                "--quiet",
                "--disable-pip-version-check",
                "--upgrade",
                "piper-tts",
            ]))
            .context("installing piper-tts failed")?;
            installed_piper = true;
            let p = dir.join("bin/piper");
            if !p.is_file() {
                bail!("piper-tts is installed but {} is missing", p.display());
            }
            p
        }
    };
    let (name, have) = voice(&s, paths, lang);
    let mut downloaded = false;
    let file = match have {
        Some(f) => f,
        None => {
            if s.voice.trim().ends_with(".onnx") || s.voice.contains('/') {
                bail!(
                    "voice file {} or its .json not found ([speech] voice)",
                    s.voice.trim()
                );
            }
            let dir = voices_dir(paths);
            std::fs::create_dir_all(&dir)?;
            step(&format!("Downloading the voice {name} (about 60 MB)…"));
            let onnx = dir.join(format!("{name}.onnx"));
            // The small .json first: a wrong name fails before the big download.
            let base = voices_base();
            download(&voice_url(&base, &name, ".onnx.json")?, &json_of(&onnx))?;
            download(&voice_url(&base, &name, ".onnx")?, &onnx)?;
            downloaded = true;
            onnx
        }
    };
    Ok(Setup {
        piper: program.display().to_string(),
        installed_piper,
        voice: name,
        voice_file: file.display().to_string(),
        downloaded_voice: downloaded,
    })
}

fn run(c: &mut Command) -> anyhow::Result<()> {
    let out = c
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running {:?}", c.get_program()))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!(
            "{}",
            err.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("failed")
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn script(path: &Path, body: &str) {
        std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn replies_are_read_without_markdown() {
        let md = "## Fini !\n\nJ'ai ajouté **le bouton** `Rejouer` ([voir](https://x.y/z)).\n\n```lua\nprint(1)\n```\n\n| a | b |\n|---|---|\n- une _chose_ dans my_file.lua\nVoir https://example.com\n\nAttached files (read them):\n📎 /tmp/a.png";
        assert_eq!(
            spoken_text(md),
            "Fini !\nJ'ai ajouté le bouton Rejouer (voir).\na b\nune chose dans my_file.lua\nVoir"
        );
        let long = "mot ".repeat(4000);
        assert!(spoken_text(&format!("{long}\n{long}")).chars().count() <= MAX_CHARS);
    }

    #[test]
    fn voice_of_each_language_and_its_address() {
        assert_eq!(default_voice("fr"), "fr_FR-siwis-medium");
        assert_eq!(default_voice("zz"), "en_US-lessac-medium");
        assert_eq!(
            voice_url(VOICES_URL, "fr_FR-siwis-medium", ".onnx").unwrap(),
            format!("{VOICES_URL}/fr/fr_FR/siwis/medium/fr_FR-siwis-medium.onnx")
        );
        assert!(voice_url(VOICES_URL, "../x", ".onnx").is_err());
        assert!(voice_url(VOICES_URL, "nope", ".onnx").is_err());
    }

    #[test]
    fn players_read_raw_audio() {
        let a = raw_player_args(Path::new("/usr/bin/aplay"), 22050).unwrap();
        assert!(a.contains(&"22050".to_string()) && a.contains(&"raw".to_string()));
        let p = raw_player_args(Path::new("/usr/bin/paplay"), 16000).unwrap();
        assert_eq!(p.last().unwrap(), "--rate=16000");
        assert!(raw_player_args(Path::new("/usr/bin/vlc"), 22050).is_none());
        // pw-play reads a sound file from stdin unless told it is raw.
        let pw = raw_player_args(Path::new("/usr/sbin/pw-play"), 22050).unwrap();
        assert_eq!(pw[0], "--raw");
        assert!(pw.contains(&"22050".to_string()) && pw.last().unwrap() == "-");
        let cat = raw_player_args(Path::new("/usr/bin/pw-cat"), 22050).unwrap();
        assert_eq!(cat[..2], ["--playback", "--raw"]);
    }

    #[test]
    fn a_player_that_refuses_the_sound_says_why() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // Piper writes on; the player refuses at once, like pw-play without --raw.
        script(
            &bin.join("piper-fake"),
            "cat > /dev/null
exit 120",
        );
        script(
            &bin.join("pw-play"),
            "echo 'sndfile: failed to open audio file \"-\": Format not recognised.' >&2\necho 'error: open failed: Input/output error' >&2\nexit 1",
        );
        let voices = voices_dir(&paths);
        std::fs::create_dir_all(&voices).unwrap();
        std::fs::write(voices.join("en_US-lessac-medium.onnx"), b"x").unwrap();
        std::fs::write(voices.join("en_US-lessac-medium.onnx.json"), "{}").unwrap();
        let s = SpeechSettings {
            piper: bin.join("piper-fake").display().to_string(),
            player: bin.join("pw-play").display().to_string(),
            ..Default::default()
        };
        let err = speak(&s, &paths, "en", "Hello")
            .unwrap()
            .wait(Duration::from_secs(10))
            .unwrap_err()
            .to_string();
        assert!(err.contains("open failed"), "{err}");
    }

    #[test]
    fn piper_streams_into_the_player() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        let bin = d.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let heard = d.path().join("heard.txt");
        // A fake Piper writes the text it reads and its speed; a fake player keeps what it gets.
        script(
            &bin.join("piper-fake"),
            "while [ $# -gt 0 ]; do [ \"$1\" = --length-scale ] && L=$2; shift; done\necho \"L=$L\"\ncat",
        );
        script(&bin.join("aplay"), &format!("cat > {}", heard.display()));
        let voices = voices_dir(&paths);
        std::fs::create_dir_all(&voices).unwrap();
        std::fs::write(voices.join("fr_FR-siwis-medium.onnx"), b"x").unwrap();
        std::fs::write(
            voices.join("fr_FR-siwis-medium.onnx.json"),
            r#"{"audio":{"sample_rate":16000}}"#,
        )
        .unwrap();
        assert_eq!(sample_rate(&voices.join("fr_FR-siwis-medium.onnx")), 16000);
        let s = SpeechSettings {
            piper: bin.join("piper-fake").display().to_string(),
            player: bin.join("aplay").display().to_string(),
            speed: 1.25,
            ..Default::default()
        };
        let c = check(&s, &paths, "fr");
        assert_eq!(c.speaks_with.as_deref(), Some("piper"), "{c:?}");
        assert!(c.missing.is_empty() && !c.can_set_up);
        speak(&s, &paths, "fr", "**Salut** !")
            .unwrap()
            .wait(Duration::from_secs(10))
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&heard).unwrap(),
            "L=0.800\nSalut !\n"
        );
    }

    #[test]
    fn says_what_is_missing_and_stops() {
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        let s = SpeechSettings {
            piper: "/nowhere/piper".into(),
            ..Default::default()
        };
        let c = check(&s, &paths, "fr");
        assert!(c.can_set_up);
        assert!(c.missing.iter().any(|m| m.contains("fr_FR-siwis-medium")));
        let off = SpeechSettings {
            engine: "off".into(),
            ..Default::default()
        };
        assert!(!check(&off, &paths, "fr").ready());
        assert!(speak(&off, &paths, "fr", "x").is_err());
        // A command reads the text; stopping it ends it at once.
        let cmd = SpeechSettings {
            engine: "command".into(),
            command: "cat > /dev/null; sleep 30".into(),
            ..Default::default()
        };
        let mut r = speak(&cmd, &paths, "fr", "Bonjour").unwrap();
        assert!(!r.is_done());
        let t = std::time::Instant::now();
        r.stop();
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn setup_downloads_the_voice() {
        // A tiny local server stands in for the voices' site.
        let d = tempfile::tempdir().unwrap();
        let paths = Paths::under(d.path());
        let srv = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = srv.local_addr().unwrap();
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = asked.clone();
        std::thread::spawn(move || {
            use std::io::{BufRead, BufReader};
            for conn in srv.incoming().take(2) {
                let mut conn = conn.unwrap();
                let mut line = String::new();
                let mut rd = BufReader::new(conn.try_clone().unwrap());
                rd.read_line(&mut line).unwrap();
                loop {
                    let mut h = String::new();
                    rd.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                }
                let path = line.split_whitespace().nth(1).unwrap_or("").to_string();
                let body = if path.ends_with(".json") {
                    "{}"
                } else {
                    "ONNX"
                };
                log.lock().unwrap().push(path);
                write!(
                    conn,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let bin = d.path().join("piper-fake");
        script(&bin, "cat");
        let s = SpeechSettings {
            piper: bin.display().to_string(),
            ..Default::default()
        };
        // SAFETY: only this test reads the variable.
        unsafe { std::env::set_var("ROVIBE_PIPER_VOICES_URL", format!("http://{addr}/v")) };
        let mut steps = vec![];
        let r = setup(&s, &paths, "de", None, |m| steps.push(m.to_string())).unwrap();
        unsafe { std::env::remove_var("ROVIBE_PIPER_VOICES_URL") };
        assert!(!r.installed_piper && r.downloaded_voice);
        assert_eq!(r.voice, "de_DE-thorsten-medium");
        assert_eq!(
            *asked.lock().unwrap(),
            [
                "/v/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx.json",
                "/v/de/de_DE/thorsten/medium/de_DE-thorsten-medium.onnx"
            ]
        );
        assert_eq!(std::fs::read(&r.voice_file).unwrap(), b"ONNX");
        assert!(voice(&s, &paths, "de").1.is_some());
        assert_eq!(steps.len(), 1);
    }
}

//! Optional local push-to-talk (plan §10, phase 7): record the microphone while a key is held, transcribe it
//! with whisper.cpp on this computer, type the text into the focused terminal. Off by default; Claude Code's
//! own `/voice` is the first choice (it streams audio to Anthropic for transcription, see docs/VOICE.md).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Serialize;

use crate::config::VoiceSettings;
use crate::util::{expand_tilde, find_program};

/// A recorder program and the arguments that write 16 kHz mono 16-bit WAV (what whisper.cpp reads) from
/// `mic` (a PipeWire/PulseAudio source; `None`: the default input).
fn recorder_args(program: &str, out: &Path, mic: Option<&str>) -> Option<Vec<String>> {
    let out = out.display().to_string();
    let name = Path::new(program).file_name()?.to_str()?;
    let mut a: Vec<String> = match name {
        "arecord" => vec!["-q", "-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "wav"],
        "pw-record" => vec!["--rate", "16000", "--channels", "1", "--format", "s16"],
        "parecord" => vec![
            "--rate=16000",
            "--channels=1",
            "--format=s16le",
            "--file-format=wav",
        ],
        "rec" => vec!["-q", "-r", "16000", "-c", "1", "-b", "16"],
        _ => return None,
    }
    .into_iter()
    .map(String::from)
    .collect();
    if let Some(m) = mic {
        match name {
            "pw-record" => a.extend(["--target".to_string(), m.to_string()]),
            "parecord" => a.push(format!("--device={m}")),
            // arecord takes an ALSA device; a chosen source is reached through pw-record/parecord.
            "arecord" => a.extend(["-D".to_string(), m.to_string()]),
            _ => {}
        }
    }
    a.push(out);
    Some(a)
}

const RECORDERS: [&str; 4] = ["arecord", "pw-record", "parecord", "rec"];
/// With a chosen microphone (a PipeWire/PulseAudio source), the recorders that can name it come first.
const RECORDERS_FOR_MIC: [&str; 2] = ["pw-record", "parecord"];

fn mic(v: &VoiceSettings) -> Option<&str> {
    Some(v.microphone.trim()).filter(|m| !m.is_empty())
}

/// The recorder to use: the configured one, else the first found of arecord, pw-record, parecord, rec
/// (SoX); with a chosen microphone, pw-record or parecord first.
pub fn recorder(v: &VoiceSettings) -> Option<PathBuf> {
    if !v.recorder.trim().is_empty() {
        return find_program(v.recorder.trim());
    }
    if mic(v).is_some()
        && let Some(p) = RECORDERS_FOR_MIC.iter().find_map(|r| find_program(r))
    {
        return Some(p);
    }
    RECORDERS.iter().find_map(|r| find_program(r))
}

/// An input of the system's sound server.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Microphone {
    /// The source name to put in `[voice] microphone`.
    pub name: String,
    /// What the system calls it (« Corsair VOID ELITE Mono », « Built-in Audio Analog Stereo »…).
    pub description: String,
}

/// The microphones PipeWire/PulseAudio knows (`pactl`), without the "monitor" of each output.
pub fn microphones() -> Vec<Microphone> {
    let Some(out) = Command::new("pactl")
        .args(["-f", "json", "list", "sources"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
    else {
        return vec![];
    };
    parse_sources(&String::from_utf8_lossy(&out.stdout))
}

fn parse_sources(json: &str) -> Vec<Microphone> {
    let Ok(serde_json::Value::Array(list)) = serde_json::from_str::<serde_json::Value>(json) else {
        return vec![];
    };
    list.iter()
        .filter_map(|s| {
            let name = s.get("name")?.as_str()?.to_string();
            let monitor = name.ends_with(".monitor")
                || s.get("monitor_of_sink")
                    .and_then(|m| m.as_str())
                    .is_some_and(|m| !m.is_empty() && m != "n/a");
            if monitor {
                return None;
            }
            let description = s
                .get("description")
                .and_then(|d| d.as_str())
                .unwrap_or(&name)
                .to_string();
            Some(Microphone { name, description })
        })
        .collect()
}

/// The system's default input (`pactl get-default-source`), as its description when known.
pub fn default_microphone() -> Option<String> {
    let out = Command::new("pactl")
        .arg("get-default-source")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!name.is_empty()).then(|| describe(&name))
}

/// A source's description, else its name.
fn describe(name: &str) -> String {
    microphones()
        .into_iter()
        .find(|m| m.name == name)
        .map(|m| m.description)
        .unwrap_or_else(|| name.to_string())
}

/// The microphone a recording comes from, in words: the chosen one, else the system's default.
pub fn input_name(v: &VoiceSettings) -> Option<String> {
    match mic(v) {
        Some(m) => Some(describe(m)),
        None => default_microphone(),
    }
}

/// The whisper.cpp program (`whisper-cli`; older builds call it `main` or `whisper-cpp`).
pub fn whisper(v: &VoiceSettings) -> Option<PathBuf> {
    if !v.whisper.trim().is_empty() {
        return find_program(v.whisper.trim());
    }
    ["whisper-cli", "whisper-cpp"]
        .iter()
        .find_map(|w| find_program(w))
}

pub fn model(v: &VoiceSettings) -> Option<PathBuf> {
    let m = v.model.trim();
    (!m.is_empty())
        .then(|| expand_tilde(m))
        .filter(|p| p.is_file())
}

/// What is ready, for `rovibe voice check` and the window.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub enabled: bool,
    /// `whisper` or `voxtral` ([`uses_voxtral`]).
    pub engine: String,
    pub recorder: Option<String>,
    /// whisper.cpp, or llama.cpp's server for Voxtral.
    pub whisper: Option<String>,
    pub model: Option<String>,
    /// Voxtral only: where its server listens, and whether one answers there now.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    pub language: String,
    pub key: String,
    /// What is missing, in plain words; empty when everything is ready.
    pub missing: Vec<String>,
}

pub fn check(v: &VoiceSettings) -> Check {
    let r = recorder(v);
    let w = whisper(v);
    let m = model(v);
    let mut missing = vec![];
    if !v.push_to_talk {
        missing.push("push-to-talk is off ([voice] push_to_talk = true in config.toml)".into());
    }
    if r.is_none() {
        missing.push(if v.recorder.trim().is_empty() {
            "no recorder: install alsa-utils (arecord), pipewire (pw-record) or sox (rec)".into()
        } else {
            format!("recorder « {} » not found", v.recorder.trim())
        });
    }
    if uses_voxtral(v) {
        let s = &v.voxtral;
        // Asks the server only when the files to start one are missing (no wait in the window).
        let vm = crate::voxtral::missing(s);
        if !vm.is_empty() {
            // Not on this computer: dictation stays with whisper.cpp, which is what must be ready.
            let mut w = v.clone();
            w.engine = "whisper".into();
            let mut c = check(&w);
            c.engine = "whisper (Voxtral not found)".into();
            if c.whisper.is_none() || c.model.is_none() {
                c.missing
                    .extend(vm.into_iter().map(|m| format!("or Voxtral: {m}")));
            }
            return c;
        }
        return Check {
            enabled: v.push_to_talk,
            engine: "voxtral".into(),
            recorder: r.map(|p| p.display().to_string()),
            whisper: crate::voxtral::server_program(s).map(|p| p.display().to_string()),
            model: crate::voxtral::model(s).map(|p| p.display().to_string()),
            server: Some(s.url.trim().to_string()),
            language: v.language.clone(),
            key: v.key.clone(),
            missing,
        };
    }
    if w.is_none() {
        missing.push(
            "whisper.cpp not found: build it and set [voice] whisper to its whisper-cli".into(),
        );
    }
    if m.is_none() {
        missing.push(if v.model.trim().is_empty() {
            "no model: download a ggml model (for example ggml-base.bin) and set [voice] model"
                .into()
        } else {
            format!("model {} not found", v.model.trim())
        });
    }
    Check {
        enabled: v.push_to_talk,
        engine: "whisper".into(),
        recorder: r.map(|p| p.display().to_string()),
        whisper: w.map(|p| p.display().to_string()),
        model: m.map(|p| p.display().to_string()),
        server: None,
        language: v.language.clone(),
        key: v.key.clone(),
        missing,
    }
}

/// Voxtral is asked for (`[voice] engine = "voxtral"`); it is used only when it can run ([`voxtral_ready`]),
/// else dictation stays with whisper.cpp.
pub fn uses_voxtral(v: &VoiceSettings) -> bool {
    v.engine.trim().eq_ignore_ascii_case("voxtral")
}

/// Voxtral is asked for and can run here: its server answers, or its program and both model files are
/// found.
pub fn voxtral_ready(v: &VoiceSettings) -> bool {
    uses_voxtral(v) && crate::voxtral::missing(&v.voxtral).is_empty()
}

/// What dictation into a form field needs (a recorder, then whisper.cpp and a model, or Voxtral) and is
/// missing; unlike
/// [`check`], push-to-talk itself may be off (a field's microphone button does not need the key).
pub fn dictation_missing(v: &VoiceSettings) -> Vec<String> {
    let mut v = v.clone();
    v.push_to_talk = true;
    check(&v).missing
}

/// The settings to dictate with: a `language` left on `auto` (or empty) follows the window's language
/// (`[ui] language`), since whisper guesses the language of a short sentence badly.
pub fn following_window(v: &VoiceSettings, ui_language: &str) -> VoiceSettings {
    let mut v = v.clone();
    let l = v.language.trim();
    if (l.is_empty() || l.eq_ignore_ascii_case("auto"))
        && let Some(ui) = crate::i18n::normalize(ui_language)
    {
        v.language = ui.to_string();
    }
    v
}

/// Starts recording into `out` (a WAV file). Stop with [`stop`].
pub fn start(v: &VoiceSettings, out: &Path) -> anyhow::Result<Child> {
    let program = recorder(v).context("no recorder found (arecord, pw-record or rec)")?;
    let args = recorder_args(&program.display().to_string(), out, mic(v)).with_context(|| {
        format!(
            "{} is not a recorder RoVibe knows (arecord, pw-record, parecord, rec)",
            program.display()
        )
    })?;
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
    }
    if uses_voxtral(v) {
        // The model loads while you speak (a few seconds), not after; nothing happens when Voxtral is
        // not on this computer.
        crate::voxtral::warm(&v.voxtral);
    }
    Command::new(&program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("starting {}", program.display()))
}

/// Stops a recording cleanly (SIGINT: the recorder finishes the WAV header), waits for it.
pub fn stop(child: Child) {
    interrupt(&child);
    wait_stopped(child);
}

/// Asks the recorder to stop now (SIGINT), without waiting: [`wait_stopped`] then waits for it.
pub fn interrupt(child: &Child) {
    // SAFETY: kill(2) has no memory-safety preconditions.
    unsafe {
        libc::kill(child.id() as libc::pid_t, libc::SIGINT);
    }
}

/// Waits for an interrupted recorder to finish its file (2 s at most, then kills it).
pub fn wait_stopped(mut child: Child) {
    for _ in 0..40 {
        if matches!(child.try_wait(), Ok(Some(_))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// A recording whose loudest sample stays under this (of 32 768, about -38 dBFS) is silence: nothing was
/// said, or the microphone is muted. Speech goes far above (a quiet room peaks around 200 to 600).
const SILENT_PEAK: u16 = 400;

/// The recording is almost silent: nothing said, or a microphone muted, off, or not the one spoken into.
#[derive(Debug, Clone)]
pub struct Silent {
    /// The input it came from, in words, when known.
    pub input: Option<String>,
}

impl std::fmt::Display for Silent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "nothing heard: the recording{} is almost silent. Speak closer to the microphone, check \
             that it is not muted, or choose another one ([voice] microphone, or Settings in the window)",
            self.input
                .as_deref()
                .map(|i| format!(" from {i}"))
                .unwrap_or_default()
        )
    }
}

impl std::error::Error for Silent {}

impl Silent {
    /// What to tell the user, in `lang`.
    pub fn told(&self, lang: &str) -> String {
        match &self.input {
            Some(i) => crate::i18n::tr_in(
                lang,
                crate::tr_noop!(
                    "Nothing heard: the recording from « {input} » is almost silent. Speak closer to the microphone, check that it is not muted (button or arm of a headset), or choose another one in Settings."
                ),
            )
            .replace("{input}", i),
            None => crate::i18n::tr_in(
                lang,
                crate::tr_noop!(
                    "Nothing heard: the recording is almost silent. Speak closer to the microphone, check that it is not muted (button or arm of a headset), or choose another one in Settings."
                ),
            ),
        }
    }
}

/// An error of dictation in words for the user: a silent microphone is explained in `lang`.
pub fn told(e: &anyhow::Error, lang: &str) -> String {
    match e.downcast_ref::<Silent>() {
        Some(s) => s.told(lang),
        None => format!("{e:#}"),
    }
}

/// The loudest sample of a 16-bit PCM WAV file; `None` when it cannot be read as one.
pub fn peak(wav: &Path) -> Option<u16> {
    let b = std::fs::read(wav).ok()?;
    if b.len() < 12 || &b[0..4] != b"RIFF" || &b[8..12] != b"WAVE" {
        return None;
    }
    let mut i = 12;
    let mut bits = 16;
    while i + 8 <= b.len() {
        let id = &b[i..i + 4];
        let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().ok()?) as usize;
        let body = i + 8;
        if id == b"fmt " && body + 16 <= b.len() {
            bits = u16::from_le_bytes([b[body + 14], b[body + 15]]);
        }
        if id == b"data" {
            if bits != 16 {
                return None;
            }
            // Recorders stopped by a signal may leave the length unwritten (0 or 0xFFFFFFFF).
            let end = if len == 0 || body + len > b.len() {
                b.len()
            } else {
                body + len
            };
            return Some(
                b[body..end]
                    .chunks_exact(2)
                    .map(|s| i16::from_le_bytes([s[0], s[1]]).unsigned_abs())
                    .max()
                    .unwrap_or(0),
            );
        }
        i = body + len + (len & 1);
    }
    None
}

/// Transcribes a WAV file with whisper.cpp or Voxtral ([`uses_voxtral`]); returns the text on one line. A silent recording is an
/// error ([`Silent`]) rather than what whisper makes up from silence.
pub fn transcribe(v: &VoiceSettings, wav: &Path) -> anyhow::Result<String> {
    if peak(wav).is_some_and(|p| p < SILENT_PEAK) {
        return Err(Silent {
            input: input_name(v),
        }
        .into());
    }
    let lang = if v.language.trim().is_empty() {
        "auto"
    } else {
        v.language.trim()
    };
    if voxtral_ready(v) {
        match crate::voxtral::transcribe(&v.voxtral, lang, wav) {
            Ok(t) => return Ok(clean(&t)),
            // Voxtral could not run (a full graphics card…): whisper.cpp, when it is set up, rather
            // than nothing.
            Err(e) if whisper(v).is_some() && model(v).is_some() => {
                eprintln!("rovibe: Voxtral failed, dictating with whisper.cpp: {e:#}");
            }
            Err(e) => return Err(e),
        }
    }
    let w = whisper(v).context("whisper.cpp (whisper-cli) not found")?;
    let m = model(v).context("no whisper model ([voice] model in config.toml)")?;
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4)
        .to_string();
    let run = |cpu: bool| -> anyhow::Result<std::process::Output> {
        let mut c = Command::new(&w);
        c.arg("-m")
            .arg(&m)
            .arg("-f")
            .arg(wav)
            .args(["-l", lang, "-t", &threads, "-nt", "-np"]);
        if cpu {
            c.arg("-ng");
        }
        c.stdin(Stdio::null())
            .output()
            .with_context(|| format!("running {}", w.display()))
    };
    // A graphics card full of other work (a model generating voices, a game…) makes a GPU build of
    // whisper.cpp abort (GGML_ASSERT(buffer)): it then runs on the processor, slower but working, and
    // stays there a few minutes instead of failing first every time.
    let cpu_first = CPU_UNTIL.load(Ordering::Relaxed) > crate::util::now();
    let mut out = run(cpu_first)?;
    if !out.status.success() && !cpu_first {
        let cpu = run(true)?;
        if cpu.status.success() {
            CPU_UNTIL.store(crate::util::now() + CPU_FOR_SECS, Ordering::Relaxed);
        }
        out = cpu;
    }
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!(
            "whisper.cpp failed: {}",
            err.lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
        );
    }
    Ok(clean(&String::from_utf8_lossy(&out.stdout)))
}

/// Until when (Unix seconds) whisper runs on the processor, after the graphics card failed it.
static CPU_UNTIL: AtomicI64 = AtomicI64::new(0);
const CPU_FOR_SECS: i64 = 5 * 60;

/// What whisper writes on silence or noise, learnt from film subtitles: never something said.
const MADE_UP: [&str; 14] = [
    "sous-titres réalisés par la communauté d'amara.org",
    "sous-titrage st' 501",
    "sous-titrage société radio-canada",
    "merci d'avoir regardé cette vidéo",
    "merci d'avoir regardé",
    "subtitles by the amara.org community",
    "thank you for watching",
    "thanks for watching",
    "subtítulos realizados por la comunidad de amara.org",
    "gracias por ver el video",
    "legendas pela comunidade amara.org",
    "obrigado por assistir",
    "untertitel der amara.org-community",
    "untertitel im auftrag des zdf, 2017",
];

fn made_up(line: &str) -> bool {
    let l = line
        .trim()
        .trim_matches(|c: char| {
            c.is_ascii_punctuation() || c == '¡' || c == '¿' || c.is_whitespace()
        })
        .to_lowercase()
        .replace('’', "'");
    !l.is_empty()
        && MADE_UP
            .iter()
            .any(|m| l == *m || l.trim_end_matches('.') == m.trim_end_matches('.'))
}

/// whisper.cpp prints one segment per line and marks silence as `[BLANK_AUDIO]`, `(silence)`…, or makes
/// up a subtitle credit (« Sous-titres réalisés par la communauté d'Amara.org »): both are dropped.
pub fn clean(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !((l.starts_with('[') && l.ends_with(']'))
                    || (l.starts_with('(') && l.ends_with(')')))
                && !made_up(l)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_whisper_output() {
        assert_eq!(
            clean(" Ajoute un bouton\n [BLANK_AUDIO]\n pour relancer la course.\n"),
            "Ajoute un bouton pour relancer la course."
        );
        assert_eq!(clean("[BLANK_AUDIO]\n(silence)\n"), "");
        assert_eq!(
            clean(" Sous-titres réalisés par la communauté d'Amara.org\n"),
            ""
        );
        assert_eq!(clean(" Merci d’avoir regardé !\n"), "");
        assert_eq!(clean(" Thanks for watching!\n"), "");
        assert_eq!(
            clean(" Merci d'avoir regardé le niveau, ajoute un pont.\n"),
            "Merci d'avoir regardé le niveau, ajoute un pont."
        );
    }

    fn wav(samples: &[i16]) -> Vec<u8> {
        let mut b = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        b.extend(16u32.to_le_bytes());
        b.extend([1, 0, 1, 0]); // PCM, mono
        b.extend(16000u32.to_le_bytes());
        b.extend(32000u32.to_le_bytes());
        b.extend([2, 0, 16, 0]);
        b.extend(b"data");
        b.extend(((samples.len() * 2) as u32).to_le_bytes());
        for s in samples {
            b.extend(s.to_le_bytes());
        }
        b
    }

    #[test]
    fn silence_is_told_not_transcribed() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.wav");
        std::fs::write(&f, wav(&[0, 12, -300, 58])).unwrap();
        assert_eq!(peak(&f), Some(300));
        // No whisper needed: silence stops before it.
        let e = transcribe(&VoiceSettings::default(), &f).unwrap_err();
        assert!(e.downcast_ref::<Silent>().is_some(), "{e}");
        std::fs::write(&f, wav(&[0, 1896, -4000])).unwrap();
        assert_eq!(peak(&f), Some(4000));
        // An unwritten length (recorder stopped by a signal) still reads.
        let mut b = wav(&[5, -7000]);
        let n = b.len();
        b[n - 8..n - 4].copy_from_slice(&0u32.to_le_bytes());
        std::fs::write(&f, b).unwrap();
        assert_eq!(peak(&f), Some(7000));
        std::fs::write(&f, b"x").unwrap();
        assert_eq!(peak(&f), None);
    }

    #[test]
    fn lists_microphones_without_monitors() {
        let j = r#"[{"name":"alsa_output.pci.monitor","description":"Monitor of Speakers","monitor_of_sink":"alsa_output.pci"},
                   {"name":"alsa_input.usb-Headset.mono-fallback","description":"Headset Mono","monitor_of_sink":"n/a"},
                   {"name":"alsa_input.pci.analog-stereo","description":"Built-in Audio"}]"#;
        let m = parse_sources(j);
        assert_eq!(
            m.iter().map(|m| m.description.as_str()).collect::<Vec<_>>(),
            ["Headset Mono", "Built-in Audio"]
        );
        assert!(parse_sources("nope").is_empty());
    }

    #[test]
    fn a_full_graphics_card_falls_back_to_the_processor() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let w = d.path().join("whisper-cli");
        std::fs::write(
            &w,
            "#!/bin/sh\nfor a; do [ \"$a\" = -ng ] && { echo \" Sur le processeur.\"; exit 0; }; done\necho 'ggml-backend.cpp:346: GGML_ASSERT(buffer) failed' >&2\nexit 134\n",
        )
        .unwrap();
        std::fs::set_permissions(&w, std::fs::Permissions::from_mode(0o755)).unwrap();
        let m = d.path().join("ggml-base.bin");
        std::fs::write(&m, b"x").unwrap();
        let v = VoiceSettings {
            whisper: w.display().to_string(),
            model: m.display().to_string(),
            ..Default::default()
        };
        assert_eq!(
            transcribe(&v, &d.path().join("a.wav")).unwrap(),
            "Sur le processeur."
        );
        assert!(CPU_UNTIL.load(Ordering::Relaxed) > crate::util::now());
    }

    #[test]
    fn auto_language_follows_the_window() {
        let auto = VoiceSettings::default();
        assert_eq!(following_window(&auto, "fr").language, "fr");
        assert_eq!(following_window(&auto, "").language, "auto");
        let de = VoiceSettings {
            language: "de".into(),
            ..Default::default()
        };
        assert_eq!(following_window(&de, "fr").language, "de");
    }

    #[test]
    fn recorder_arguments_write_16khz_mono() {
        let a = recorder_args("/usr/bin/arecord", Path::new("/tmp/x.wav"), None).unwrap();
        assert!(a.contains(&"16000".to_string()) && a.last().unwrap() == "/tmp/x.wav");
        assert!(recorder_args("/usr/bin/ffmpeg", Path::new("/tmp/x.wav"), None).is_none());
        let a =
            recorder_args("/usr/bin/pw-record", Path::new("/tmp/x.wav"), Some("mic.1")).unwrap();
        assert_eq!(a[a.len() - 3..], ["--target", "mic.1", "/tmp/x.wav"]);
        let a = recorder_args("/usr/bin/parecord", Path::new("/tmp/x.wav"), Some("mic.1")).unwrap();
        assert!(a.contains(&"--device=mic.1".to_string()));
    }

    #[test]
    fn transcribes_with_a_whisper_program() {
        let d = tempfile::tempdir().unwrap();
        let w = d.path().join("whisper-cli");
        std::fs::write(
            &w,
            "#!/bin/sh\n# prints its language and a segment\nwhile [ $# -gt 0 ]; do [ \"$1\" = -l ] && L=$2; shift; done\necho \" [BLANK_AUDIO]\"\necho \" Bonjour le monde.\"\necho \" Langue $L.\"\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&w, std::fs::Permissions::from_mode(0o755)).unwrap();
        let m = d.path().join("ggml-base.bin");
        std::fs::write(&m, b"x").unwrap();
        let v = VoiceSettings {
            whisper: w.display().to_string(),
            model: m.display().to_string(),
            language: "fr".into(),
            ..Default::default()
        };
        assert_eq!(
            transcribe(&v, &d.path().join("a.wav")).unwrap(),
            "Bonjour le monde. Langue fr."
        );
        let c = check(&v);
        assert!(c.missing.iter().any(|m| m.contains("push-to-talk is off")));
    }

    /// A llama.cpp server stand-in: answers /health, /props and /completion, keeps the last prompt.
    fn fake_voxtral() -> (String, std::sync::Arc<std::sync::Mutex<String>>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let mut r = BufReader::new(c.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let reply = if first.contains("/health") {
                    r#"{"status":"ok"}"#.to_string()
                } else if first.contains("/props") {
                    r#"{"media_marker":"<__media_abc__>"}"#.to_string()
                } else {
                    let b: serde_json::Value = serde_json::from_slice(&body).unwrap();
                    *seen2.lock().unwrap() = b["prompt"]["prompt_string"].as_str().unwrap().into();
                    r#"{"content":" Ajoute un leaderboard dans le lobby. "}"#.to_string()
                };
                let mut c = c;
                let _ = write!(
                    c,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        (url, seen)
    }

    #[test]
    fn dictates_with_a_voxtral_server_already_running() {
        let d = tempfile::tempdir().unwrap();
        let wav = d.path().join("a.wav");
        std::fs::write(&wav, b"RIFF").unwrap();
        let (url, seen) = fake_voxtral();
        let v = VoiceSettings {
            engine: "voxtral".into(),
            language: "fr".into(),
            voxtral: crate::config::VoxtralSettings {
                url,
                // Not on this computer: the server already answering is enough.
                server: "/nonexistent/llama-server".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(voxtral_ready(&v));
        assert_eq!(
            transcribe(&v, &wav).unwrap(),
            "Ajoute un leaderboard dans le lobby."
        );
        assert_eq!(
            *seen.lock().unwrap(),
            "[INST]<__media_abc__>[/INST]lang:fr[TRANSCRIBE]"
        );
        assert_eq!(check(&v).engine, "voxtral");
    }

    #[test]
    fn without_voxtral_dictation_stays_with_whisper() {
        let d = tempfile::tempdir().unwrap();
        let w = d.path().join("whisper-cli");
        std::fs::write(&w, "#!/bin/sh\necho \" Bonjour.\"\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&w, std::fs::Permissions::from_mode(0o755)).unwrap();
        let m = d.path().join("ggml-base.bin");
        std::fs::write(&m, b"x").unwrap();
        let v = VoiceSettings {
            engine: "voxtral".into(),
            whisper: w.display().to_string(),
            model: m.display().to_string(),
            voxtral: crate::config::VoxtralSettings {
                // Nothing listens on the discard port, and no files.
                url: "http://127.0.0.1:9".into(),
                server: "/nonexistent/llama-server".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!voxtral_ready(&v));
        assert_eq!(transcribe(&v, &d.path().join("a.wav")).unwrap(), "Bonjour.");
        let c = check(&v);
        assert_eq!(c.engine, "whisper (Voxtral not found)");
        assert!(
            !c.missing.iter().any(|m| m.contains("Voxtral")),
            "{:?}",
            c.missing
        );
        // Neither engine: both are said.
        let none = VoiceSettings {
            whisper: "/nonexistent/whisper-cli".into(),
            ..v
        };
        assert!(
            check(&none)
                .missing
                .iter()
                .any(|m| m.starts_with("or Voxtral:"))
        );
    }
}

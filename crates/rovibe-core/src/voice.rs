//! Optional local push-to-talk (plan §10, phase 7): record the microphone while a key is held, transcribe it
//! with whisper.cpp on this computer, type the text into the focused terminal. Off by default; Claude Code's
//! own `/voice` is the first choice (it streams audio to Anthropic for transcription, see docs/VOICE.md).

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use serde::Serialize;

use crate::config::VoiceSettings;
use crate::util::{expand_tilde, find_program};

/// A recorder program and the arguments that write 16 kHz mono 16-bit WAV (what whisper.cpp reads).
fn recorder_args(program: &str, out: &Path) -> Option<Vec<String>> {
    let out = out.display().to_string();
    let name = Path::new(program).file_name()?.to_str()?;
    Some(match name {
        "arecord" => vec![
            "-q", "-f", "S16_LE", "-r", "16000", "-c", "1", "-t", "wav", &out,
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        "pw-record" => vec![
            "--rate",
            "16000",
            "--channels",
            "1",
            "--format",
            "s16",
            &out,
        ]
        .into_iter()
        .map(String::from)
        .collect(),
        "rec" => vec!["-q", "-r", "16000", "-c", "1", "-b", "16", &out]
            .into_iter()
            .map(String::from)
            .collect(),
        _ => return None,
    })
}

const RECORDERS: [&str; 3] = ["arecord", "pw-record", "rec"];

/// The recorder to use: the configured one, else the first found of arecord, pw-record, rec (SoX).
pub fn recorder(v: &VoiceSettings) -> Option<PathBuf> {
    if !v.recorder.trim().is_empty() {
        return find_program(v.recorder.trim());
    }
    RECORDERS.iter().find_map(|r| find_program(r))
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
    pub recorder: Option<String>,
    pub whisper: Option<String>,
    pub model: Option<String>,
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
        recorder: r.map(|p| p.display().to_string()),
        whisper: w.map(|p| p.display().to_string()),
        model: m.map(|p| p.display().to_string()),
        language: v.language.clone(),
        key: v.key.clone(),
        missing,
    }
}

/// What dictation into a form field needs (a recorder, whisper.cpp, a model) and is missing; unlike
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
    let args = recorder_args(&program.display().to_string(), out).with_context(|| {
        format!(
            "{} is not a recorder RoVibe knows (arecord, pw-record, rec)",
            program.display()
        )
    })?;
    if let Some(d) = out.parent() {
        std::fs::create_dir_all(d)?;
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

/// Transcribes a WAV file with whisper.cpp; returns the text on one line.
pub fn transcribe(v: &VoiceSettings, wav: &Path) -> anyhow::Result<String> {
    let w = whisper(v).context("whisper.cpp (whisper-cli) not found")?;
    let m = model(v).context("no whisper model ([voice] model in config.toml)")?;
    let lang = if v.language.trim().is_empty() {
        "auto"
    } else {
        v.language.trim()
    };
    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4)
        .to_string();
    let out = Command::new(&w)
        .arg("-m")
        .arg(&m)
        .arg("-f")
        .arg(wav)
        .args(["-l", lang, "-t", &threads, "-nt", "-np"])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("running {}", w.display()))?;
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

/// whisper.cpp prints one segment per line and marks silence as `[BLANK_AUDIO]`, `(silence)`…
pub fn clean(raw: &str) -> String {
    raw.lines()
        .map(str::trim)
        .filter(|l| {
            !l.is_empty()
                && !((l.starts_with('[') && l.ends_with(']'))
                    || (l.starts_with('(') && l.ends_with(')')))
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
        let a = recorder_args("/usr/bin/arecord", Path::new("/tmp/x.wav")).unwrap();
        assert!(a.contains(&"16000".to_string()) && a.last().unwrap() == "/tmp/x.wav");
        assert!(recorder_args("/usr/bin/ffmpeg", Path::new("/tmp/x.wav")).is_none());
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
}

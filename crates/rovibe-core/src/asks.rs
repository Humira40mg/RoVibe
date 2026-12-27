//! Permission asked to the user before an agent's multiplayer test (docs/STUDIO_PLUGIN.md).
//!
//! A test with several players opens as many Studio windows over what the user does and fills the memory, so
//! the tool asks first and waits. The question is a file, `<state>/asks/<id>.json`, shown at the same time by
//! the window (`ask_popup.rs`, over everything, without taking the keyboard) and by the Discord bot (two
//! buttons). The first answer wins, wherever it comes from: the answer file is hard-linked into place, which
//! fails when there is one already. Without an answer in time the test does not run.
//!
//! Only the window and the bot's owner write answers: no tool and no command answers for the user.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use serde::{Deserialize, Serialize};

use crate::i18n::tr_in;
use crate::paths::Paths;
use crate::util::{now, write_atomic};

/// A test starts at most this long after the user allowed it, or not at all.
pub const START_WITHIN: Duration = Duration::from_secs(30);

/// What the agent wants to do.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Ask {
    pub id: String,
    pub at: i64,
    /// No answer by then: refused.
    pub until: i64,
    /// The process that waits for the answer; the question goes with it.
    pub pid: u32,
    /// Who asks (the employee's name).
    pub who: String,
    /// The game's name.
    pub game: String,
    pub players: u32,
    /// What the test checks, in the agent's words.
    pub why: String,
}

/// Where an answer comes from.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum By {
    Window,
    Discord,
    /// Nobody answered in time.
    Timeout,
    /// The agent stopped waiting.
    Cancelled,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Answer {
    pub allow: bool,
    pub by: By,
    pub at: i64,
}

/// What happened once the user allowed it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Outcome {
    Started,
    Failed(String),
}

/// Why an allowed test did not start, for the user ([`Outcome::Failed`]).
pub const LOST_LOCK: &str = crate::tr_noop!("the agent lost its turn on Studio while waiting");
pub const NO_STUDIO: &str = crate::tr_noop!("Studio or its RoVibe plugin does not answer");

/// Where a question stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    Open,
    /// Allowed; the test is about to start.
    Allowed(By),
    Started,
    Failed(String),
    Refused(By),
    /// Whoever asked is gone.
    Gone,
}

pub fn dir(paths: &Paths) -> PathBuf {
    paths.state_dir.join("asks")
}

/// Ids are made here, but come back from Discord's buttons.
fn safe_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_digit() || c == '-')
}

fn file(paths: &Paths, id: &str, ext: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(safe_id(id), "bad question id");
    Ok(dir(paths).join(format!("{id}.{ext}")))
}

fn read<T: serde::de::DeserializeOwned>(paths: &Paths, id: &str, ext: &str) -> Option<T> {
    let t = std::fs::read_to_string(file(paths, id, ext).ok()?).ok()?;
    serde_json::from_str(&t).ok()
}

/// Asks: from now on the window and Discord show it. `ask.id`, `at`, `until` and `pid` are filled in.
pub fn create(paths: &Paths, mut ask: Ask, wait: Duration) -> anyhow::Result<Ask> {
    let d = dir(paths);
    std::fs::create_dir_all(&d)?;
    // Yesterday's questions.
    for e in std::fs::read_dir(&d)?.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|a| a > Duration::from_secs(24 * 3600));
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    ask.at = now();
    ask.until = ask.at + wait.as_secs() as i64;
    ask.pid = std::process::id();
    ask.id = format!("{}-{}-{nanos}", ask.at, ask.pid);
    write_atomic(
        &file(paths, &ask.id, "json")?,
        serde_json::to_string(&ask)?.as_bytes(),
    )?;
    Ok(ask)
}

/// The questions waiting for the user, oldest first.
pub fn open(paths: &Paths) -> Vec<Ask> {
    let Ok(rd) = std::fs::read_dir(dir(paths)) else {
        return vec![];
    };
    let mut v: Vec<Ask> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let id = name.to_str()?.strip_suffix(".json")?;
            read::<Ask>(paths, id, "json")
        })
        .filter(|a| state(paths, a) == State::Open)
        .collect();
    v.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
    v
}

pub fn get(paths: &Paths, id: &str) -> Option<Ask> {
    read(paths, id, "json")
}

pub fn answer_of(paths: &Paths, id: &str) -> Option<Answer> {
    read(paths, id, "answer")
}

pub fn state(paths: &Paths, a: &Ask) -> State {
    match answer_of(paths, &a.id) {
        Some(Answer {
            allow: false, by, ..
        }) => State::Refused(by),
        Some(Answer { by, .. }) => match read(paths, &a.id, "outcome") {
            Some(Outcome::Started) => State::Started,
            Some(Outcome::Failed(e)) => State::Failed(e),
            None if !crate::orchestrator::alive(a.pid) => State::Gone,
            None => State::Allowed(by),
        },
        None if !crate::orchestrator::alive(a.pid) || now() >= a.until => State::Gone,
        None => State::Open,
    }
}

/// Records an answer, unless there is one already. Returns the answer that stands.
fn record(paths: &Paths, id: &str, allow: bool, by: By) -> anyhow::Result<Answer> {
    let mine = Answer {
        allow,
        by,
        at: now(),
    };
    let to = file(paths, id, "answer")?;
    let tmp = file(
        paths,
        id,
        &format!("{}-{by:?}.tmp", std::process::id()).to_lowercase(),
    )?;
    std::fs::write(&tmp, serde_json::to_string(&mine)?)?;
    let linked = std::fs::hard_link(&tmp, &to);
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(mine),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            answer_of(paths, id).context("reading the answer")
        }
        Err(e) => Err(e).context("writing the answer"),
    }
}

/// The user's answer. Returns where the question stands now: someone else's answer when it came first,
/// `Gone` when nobody waits for one any more.
pub fn answer(paths: &Paths, id: &str, allow: bool, by: By) -> anyhow::Result<State> {
    let Some(a) = get(paths, id) else {
        return Ok(State::Gone);
    };
    if state(paths, &a) == State::Open {
        record(paths, id, allow, by)?;
    }
    Ok(state(paths, &a))
}

/// The agent stops waiting. An answer given at the same moment stands: it is returned.
pub fn give_up(paths: &Paths, id: &str, by: By) -> anyhow::Result<Answer> {
    record(paths, id, false, by)
}

pub fn set_outcome(paths: &Paths, id: &str, o: &Outcome) -> anyhow::Result<()> {
    write_atomic(
        &file(paths, id, "outcome")?,
        serde_json::to_string(o)?.as_bytes(),
    )?;
    Ok(())
}

/// The window shows the question (so nothing else has to call the user to it).
pub fn mark_shown(paths: &Paths, id: &str) {
    if let Ok(f) = file(paths, id, "shown") {
        let _ = std::fs::write(f, "");
    }
}

pub fn shown(paths: &Paths, id: &str) -> bool {
    file(paths, id, "shown").is_ok_and(|f| f.exists())
}

// ---------------------------------------------------------------------------------------------
// The words, the same in the window and on Discord

fn fill(lang: &str, text: &str, values: &[(&str, &str)]) -> String {
    let mut t = tr_in(lang, text);
    for (k, v) in values {
        t = t.replace(&format!("{{{k}}}"), v);
    }
    t
}

pub fn title(a: &Ask, lang: &str) -> String {
    let text = if a.players == 1 {
        crate::tr_noop!("{who} wants to run a multiplayer test with 1 player")
    } else {
        crate::tr_noop!("{who} wants to run a test with {n} players")
    };
    fill(
        lang,
        text,
        &[("n", &a.players.to_string()), ("who", &a.who)],
    )
}

/// What allowing does, and what happens without an answer (`until`: that moment, as the user reads it).
pub fn details(lang: &str, until: &str) -> String {
    fill(
        lang,
        crate::tr_noop!(
            "Close what you don't need first: the test starts within 30 seconds of your yes. Without an answer by {until}, it does not run."
        ),
        &[("until", until)],
    )
}

/// For the desktop notification, when no window shows the question.
pub fn call_text(lang: &str) -> String {
    tr_in(lang, crate::tr_noop!("Open RoVibe to allow or refuse it."))
}

pub fn allow_label(lang: &str) -> String {
    tr_in(lang, crate::tr_noop!("Allow the test"))
}

pub fn refuse_label(lang: &str) -> String {
    tr_in(lang, crate::tr_noop!("Refuse"))
}

/// Where a question stands, for the user. Empty while it is open.
pub fn state_text(s: &State, lang: &str) -> String {
    let t = match s {
        State::Open => "",
        State::Allowed(_) => crate::tr_noop!("Allowed: the test is starting…"),
        State::Started => crate::tr_noop!("Allowed: the test has started."),
        State::Refused(By::Timeout) => crate::tr_noop!("No answer in time: the test did not run."),
        State::Refused(By::Cancelled) | State::Gone => {
            crate::tr_noop!("The agent no longer asks for this test.")
        }
        State::Refused(_) => crate::tr_noop!("Refused: the test does not run."),
        State::Failed(e) => {
            return fill(
                lang,
                crate::tr_noop!("Allowed, but the test could not start: {e}"),
                &[("e", &tr_in(lang, e))],
            );
        }
    };
    if t.is_empty() {
        return String::new();
    }
    tr_in(lang, t)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(t: &std::path::Path) -> Paths {
        Paths {
            config_dir: t.join("c"),
            data_dir: t.join("d"),
            state_dir: t.join("s"),
        }
    }

    fn ask(p: &Paths, wait_s: u64) -> Ask {
        create(
            p,
            Ask {
                who: "Léa".into(),
                game: "Boat Game".into(),
                players: 2,
                ..Ask::default()
            },
            Duration::from_secs(wait_s),
        )
        .unwrap()
    }

    #[test]
    fn the_first_answer_wins() {
        let t = tempfile::tempdir().unwrap();
        let p = paths(t.path());
        assert!(open(&p).is_empty());
        let a = ask(&p, 60);
        assert_eq!(open(&p), vec![a.clone()]);
        assert_eq!(
            answer(&p, &a.id, true, By::Window).unwrap(),
            State::Allowed(By::Window)
        );
        assert!(open(&p).is_empty());
        // Too late: Discord and the timeout both see the window's yes.
        assert_eq!(
            answer(&p, &a.id, false, By::Discord).unwrap(),
            State::Allowed(By::Window)
        );
        assert!(give_up(&p, &a.id, By::Timeout).unwrap().allow);
        set_outcome(&p, &a.id, &Outcome::Failed("Studio is closed".into())).unwrap();
        assert_eq!(state(&p, &a), State::Failed("Studio is closed".into()));
        set_outcome(&p, &a.id, &Outcome::Started).unwrap();
        assert_eq!(state(&p, &a), State::Started);
        // Nothing left behind but the question's own files.
        assert!(
            std::fs::read_dir(dir(&p))
                .unwrap()
                .flatten()
                .all(|e| !e.file_name().to_string_lossy().contains("tmp"))
        );
    }

    #[test]
    fn nobody_answers_for_a_question_that_is_over() {
        let t = tempfile::tempdir().unwrap();
        let p = paths(t.path());
        // Out of time.
        let a = ask(&p, 0);
        assert!(open(&p).is_empty());
        assert_eq!(answer(&p, &a.id, true, By::Window).unwrap(), State::Gone);
        assert!(answer_of(&p, &a.id).is_none());
        // Given up.
        let a = ask(&p, 60);
        assert!(!give_up(&p, &a.id, By::Cancelled).unwrap().allow);
        assert_eq!(
            answer(&p, &a.id, true, By::Discord).unwrap(),
            State::Refused(By::Cancelled)
        );
        // Its process is gone.
        let mut a = ask(&p, 60);
        a.pid = u32::MAX;
        std::fs::write(
            file(&p, &a.id, "json").unwrap(),
            serde_json::to_string(&a).unwrap(),
        )
        .unwrap();
        assert!(open(&p).is_empty());
        assert_eq!(answer(&p, &a.id, true, By::Window).unwrap(), State::Gone);
        // Unknown, or not an id.
        assert_eq!(answer(&p, "1-2-3", true, By::Discord).unwrap(), State::Gone);
        assert_eq!(answer(&p, "../x", true, By::Discord).unwrap(), State::Gone);
    }

    #[test]
    fn words() {
        let a = Ask {
            who: "Léa".into(),
            players: 2,
            ..Ask::default()
        };
        assert_eq!(title(&a, "en"), "Léa wants to run a test with 2 players");
        assert_eq!(title(&a, "fr"), "Léa veut lancer un test à 2 joueurs");
        assert!(details("fr", "14:05").contains("14:05"));
        assert!(state_text(&State::Open, "fr").is_empty());
        assert!(state_text(&State::Failed("x".into()), "en").ends_with(": x"));
    }
}

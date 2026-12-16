//! The report of a finished mission, for the user to accept, send back or undo:
//!
//! - **What changed**: before an agent on a mission first edits a file of the game's code folder, the
//!   `PreToolUse` check hook keeps its original (`remember_before`), outside the memory vault, in
//!   `<state>/missions/<employee>/<mission>/`. The report shows each file's diff against it.
//! - **Proofs**: what RoVibe's checks found when the agent stopped (`VERIFICATION.md`, `proofs.json` in
//!   the mission folder) and the screenshots of its last play test and views.
//! - **Accept** marks the mission done; **send back** reopens it with the user's note added to the mission;
//!   **undo** puts every original back (files the agent created are removed) and keeps the agent's versions
//!   next to the originals, so an undo loses nothing.
//!
//! Only edits made through Claude Code's edit tools are seen: a file changed by a shell command or in Studio
//! has no original here.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::checks::Proof;
use crate::config::Environment;
use crate::paths::Paths;
use crate::util::{now, write_atomic};

/// Files above this size are not kept (and cannot be undone).
pub const MAX_KEPT_BYTES: u64 = 10 * 1024 * 1024;
/// Diff lines shown per file.
pub const MAX_DIFF_LINES: usize = 400;

/// One file an agent changed during a mission, as it was before.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Before {
    /// Path from the code folder.
    pub rel: String,
    pub root: PathBuf,
    /// The file existed before the agent's first change (else: the agent created it).
    pub existed: bool,
    /// Kept copy (`before/<n>`), when it existed and was small enough.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
    pub at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Index {
    files: Vec<Before>,
    /// When the work was undone (the agent's versions are in `undone/`).
    undone_at: Option<i64>,
}

fn safe(s: &str) -> bool {
    !s.is_empty() && !s.contains(['/', '\\']) && s != "." && s != ".."
}

/// Where the originals of a mission are kept.
pub fn undo_dir(paths: &Paths, employee: &str, mission: &str) -> anyhow::Result<PathBuf> {
    anyhow::ensure!(
        safe(employee) && safe(mission),
        "bad employee or mission name"
    );
    Ok(paths
        .state_dir
        .join("missions")
        .join(employee)
        .join(mission))
}

fn load_index(d: &Path) -> Index {
    std::fs::read_to_string(d.join("index.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_index(d: &Path, i: &Index) -> anyhow::Result<()> {
    std::fs::create_dir_all(d)?;
    write_atomic(
        &d.join("index.json"),
        serde_json::to_string_pretty(i)?.as_bytes(),
    )?;
    Ok(())
}

/// Keeps `file` as it is now, the first time an agent on this mission is about to change it.
pub fn remember_before(
    paths: &Paths,
    employee: &str,
    mission: &str,
    root: &Path,
    file: &Path,
) -> anyhow::Result<()> {
    let Ok(rel) = file.strip_prefix(root) else {
        return Ok(());
    };
    let rel = rel.to_string_lossy().replace('\\', "/");
    let d = undo_dir(paths, employee, mission)?;
    let mut i = load_index(&d);
    if i.files.iter().any(|b| b.root == root && b.rel == rel) {
        return Ok(());
    }
    let meta = std::fs::metadata(file).ok().filter(|m| m.is_file());
    let mut b = Before {
        rel,
        root: root.to_path_buf(),
        existed: meta.is_some(),
        kept: None,
        at: now(),
    };
    if let Some(m) = meta {
        if m.len() <= MAX_KEPT_BYTES {
            let name = format!("before/{}", i.files.len() + 1);
            std::fs::create_dir_all(d.join("before"))?;
            std::fs::copy(file, d.join(&name))?;
            b.kept = Some(name);
        }
    }
    i.files.push(b);
    // New edits after an undo: a new round of work.
    i.undone_at = None;
    save_index(&d, &i)
}

/// One changed file in the report.
#[derive(Debug, Clone, PartialEq)]
pub struct Changed {
    pub rel: String,
    pub path: PathBuf,
    /// created, changed, deleted, unchanged (back as it was), or too big (not kept).
    pub status: &'static str,
    pub added: usize,
    pub removed: usize,
    /// Unified diff (cut at `MAX_DIFF_LINES`), empty for binary or too big files.
    pub diff: String,
}

fn text_of(p: &Path) -> Option<String> {
    let b = std::fs::read(p).ok()?;
    if b.len() as u64 > MAX_KEPT_BYTES || b.contains(&0) {
        return None;
    }
    String::from_utf8(b).ok()
}

fn changed_file(d: &Path, b: &Before) -> Changed {
    let path = b.root.join(&b.rel);
    let now_exists = path.is_file();
    let before = b.kept.as_ref().and_then(|k| text_of(&d.join(k)));
    let after = if now_exists { text_of(&path) } else { None };
    let mut c = Changed {
        rel: b.rel.clone(),
        path: path.clone(),
        status: "changed",
        added: 0,
        removed: 0,
        diff: String::new(),
    };
    if b.existed && b.kept.is_none() {
        c.status = "too big";
        return c;
    }
    c.status = match (b.existed, now_exists) {
        (false, false) => "unchanged",
        (false, true) => "created",
        (true, false) => "deleted",
        (true, true) => "changed",
    };
    let (old, new) = (
        before.clone().unwrap_or_default(),
        after.clone().unwrap_or_default(),
    );
    if c.status == "changed" && before.is_some() && after.is_some() && old == new {
        c.status = "unchanged";
        return c;
    }
    if (b.existed && before.is_none()) || (now_exists && after.is_none()) {
        // Binary: no diff.
        return c;
    }
    let diff = similar::TextDiff::from_lines(&old, &new);
    for ch in diff.iter_all_changes() {
        match ch.tag() {
            similar::ChangeTag::Insert => c.added += 1,
            similar::ChangeTag::Delete => c.removed += 1,
            similar::ChangeTag::Equal => {}
        }
    }
    let text = diff
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{}", b.rel), &format!("b/{}", b.rel))
        .to_string();
    let lines: Vec<&str> = text.lines().collect();
    c.diff = if lines.len() > MAX_DIFF_LINES {
        format!(
            "{}\n… {} more lines",
            lines[..MAX_DIFF_LINES].join("\n"),
            lines.len() - MAX_DIFF_LINES
        )
    } else {
        text
    };
    c
}

/// Files the agents changed during a mission, with their diffs.
pub fn changed_files(paths: &Paths, employee: &str, mission: &str) -> Vec<Changed> {
    let Ok(d) = undo_dir(paths, employee, mission) else {
        return vec![];
    };
    load_index(&d)
        .files
        .iter()
        .map(|b| changed_file(&d, b))
        .collect()
}

/// Puts every file back as it was before the mission. Returns the files put back.
pub fn undo(paths: &Paths, employee: &str, mission: &str) -> anyhow::Result<Vec<String>> {
    let d = undo_dir(paths, employee, mission)?;
    let mut i = load_index(&d);
    anyhow::ensure!(!i.files.is_empty(), "nothing to undo: no file was changed");
    anyhow::ensure!(i.undone_at.is_none(), "already undone");
    let mut done = vec![];
    let stamp = now();
    for (n, b) in i.files.iter().enumerate() {
        let path = b.root.join(&b.rel);
        if b.existed && b.kept.is_none() {
            continue;
        }
        // Keep the agent's version.
        if path.is_file() {
            let keep = d.join("undone").join(format!("{stamp}-{}", n + 1));
            std::fs::create_dir_all(keep.parent().unwrap_or(&d))?;
            std::fs::copy(&path, &keep)?;
        }
        match &b.kept {
            Some(k) => {
                if let Some(p) = path.parent() {
                    std::fs::create_dir_all(p)?;
                }
                std::fs::copy(d.join(k), &path)?;
            }
            None => {
                if path.is_file() {
                    std::fs::remove_file(&path)?;
                }
            }
        }
        done.push(b.rel.clone());
    }
    i.undone_at = Some(stamp);
    save_index(&d, &i)?;
    Ok(done)
}

/// The proofs of a mission when its agent last stopped (`proofs.json` in the mission folder).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Proofs {
    pub at: i64,
    pub passed: bool,
    pub gave_up: bool,
    pub checks: Vec<String>,
    pub test: Option<Proof>,
    pub views: Option<Proof>,
}

pub fn write_proofs(mission_dir: &Path, p: &Proofs) -> anyhow::Result<()> {
    write_atomic(
        &mission_dir.join("proofs.json"),
        serde_json::to_string_pretty(p)?.as_bytes(),
    )?;
    Ok(())
}

fn images_in(dir: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| matches!(e, "png" | "jpg" | "jpeg" | "webp"))
        })
        .collect();
    v.sort();
    v
}

/// Screenshots of a proof: the images next to a play test report, or in a views folder.
pub fn proof_images(p: &Proof) -> Vec<PathBuf> {
    let Some(f) = &p.file else {
        return vec![];
    };
    let f = PathBuf::from(f);
    if f.is_dir() {
        images_in(&f)
    } else {
        f.parent().map(images_in).unwrap_or_default()
    }
}

/// Verdict of the checks, for the report's banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Passed,
    Failing,
    /// No check ran (no file changed through the edit tools, or checks off).
    Unchecked,
}

/// Everything the report window shows.
#[derive(Debug, Clone)]
pub struct MissionReport {
    pub mission: crate::team::Mission,
    pub dir: PathBuf,
    pub verdict: Verdict,
    pub proofs: Option<Proofs>,
    pub verification: Option<String>,
    pub relay: Option<String>,
    pub files: Vec<Changed>,
    pub images: Vec<PathBuf>,
    /// The agent's last answer (its newest report for this mission's sessions).
    pub last_answer: Option<String>,
    pub undone_at: Option<i64>,
}

/// The report of one mission.
pub fn report(
    env: &Environment,
    paths: &Paths,
    conn: Option<&rusqlite::Connection>,
    employee: &str,
    mission: &str,
) -> anyhow::Result<MissionReport> {
    let m = crate::team::mission(env, employee, mission)?;
    let dir = crate::team::mission_dir(env, employee, mission)?;
    let proofs: Option<Proofs> = std::fs::read_to_string(dir.join("proofs.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let verification = std::fs::read_to_string(dir.join("VERIFICATION.md")).ok();
    let verdict = match (&proofs, &verification) {
        (Some(p), _) if p.passed => Verdict::Passed,
        (Some(_), _) => Verdict::Failing,
        (None, Some(v)) if v.contains("everything asked passed") => Verdict::Passed,
        (None, Some(_)) => Verdict::Failing,
        (None, None) => Verdict::Unchecked,
    };
    let mut images = vec![];
    if let Some(p) = &proofs {
        for x in [&p.views, &p.test].into_iter().flatten() {
            images.extend(proof_images(x));
        }
    }
    images.truncate(12);
    let u = undo_dir(paths, employee, mission)?;
    let undone_at = load_index(&u).undone_at;
    let last_answer = conn.and_then(|c| last_answer(env, c, employee, mission));
    Ok(MissionReport {
        relay: crate::team::read_relay(env, employee, mission)
            .ok()
            .flatten(),
        files: changed_files(paths, employee, mission),
        mission: m,
        dir,
        verdict,
        proofs,
        verification,
        images,
        last_answer,
        undone_at,
    })
}

/// The newest report written for a session of this mission.
fn last_answer(
    env: &Environment,
    conn: &rusqlite::Connection,
    employee: &str,
    mission: &str,
) -> Option<String> {
    let sessions: Vec<String> = crate::agents::list(conn, true, None)
        .ok()?
        .into_iter()
        .filter(|a| {
            a.employee.as_deref() == Some(employee) && a.mission.as_deref() == Some(mission)
        })
        .filter_map(|a| a.session_id)
        .collect();
    let reports = crate::team::reports(env, employee).ok()?;
    let r = reports.iter().find(|r| {
        r.session
            .as_ref()
            .is_some_and(|s| sessions.iter().any(|x| x == s))
    })?;
    crate::team::read_report(env, employee, &r.file)
        .ok()
        .map(|t| t.trim().to_string())
}

/// Sends the mission back: the user's note is added to the mission and it is open again.
pub fn send_back(
    env: &Environment,
    employee: &str,
    mission: &str,
    note: &str,
    git: bool,
) -> anyhow::Result<()> {
    let note = note.trim();
    anyhow::ensure!(!note.is_empty(), "say what to redo");
    // The last round's verdict no longer describes the work: keep it aside.
    let d = crate::team::mission_dir(env, employee, mission)?;
    let _ = std::fs::remove_file(d.join("proofs.json"));
    if d.join("VERIFICATION.md").is_file() {
        let _ = std::fs::rename(
            d.join("VERIFICATION.md"),
            d.join("VERIFICATION.previous.md"),
        );
    }
    crate::team::add_mission_feedback(env, employee, mission, note, git)?;
    crate::team::set_mission_state(env, employee, mission, "open", git)?;
    Ok(())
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
    fn keeps_shows_and_undoes() {
        let t = tempfile::tempdir().unwrap();
        let p = paths(t.path());
        let root = t.path().join("code");
        std::fs::create_dir_all(root.join("src")).unwrap();
        let a = root.join("src/Shop.luau");
        std::fs::write(&a, "local x = 1\nreturn x\n").unwrap();
        let created = root.join("src/New.luau");
        remember_before(&p, "lea", "m1", &root, &a).unwrap();
        remember_before(&p, "lea", "m1", &root, &created).unwrap();
        std::fs::write(&a, "local x = 2\nreturn x\n").unwrap();
        // A second change does not replace the original.
        remember_before(&p, "lea", "m1", &root, &a).unwrap();
        std::fs::write(&created, "return {}\n").unwrap();
        let f = changed_files(&p, "lea", "m1");
        assert_eq!(f.len(), 2);
        assert_eq!((f[0].status, f[0].added, f[0].removed), ("changed", 1, 1));
        assert!(
            f[0].diff.contains("-local x = 1\n+local x = 2"),
            "{}",
            f[0].diff
        );
        assert_eq!(f[1].status, "created");
        let done = undo(&p, "lea", "m1").unwrap();
        assert_eq!(done.len(), 2);
        assert_eq!(
            std::fs::read_to_string(&a).unwrap(),
            "local x = 1\nreturn x\n"
        );
        assert!(!created.exists());
        assert!(undo(&p, "lea", "m1").is_err());
        // The agent's versions are kept.
        let d = undo_dir(&p, "lea", "m1").unwrap();
        assert_eq!(std::fs::read_dir(d.join("undone")).unwrap().count(), 2);
        assert!(
            changed_files(&p, "lea", "m1")
                .iter()
                .all(|c| c.status == "unchanged")
        );
        assert!(undo_dir(&p, "lea", "../x").is_err());
    }
}

//! The memory vault under git (`[memory] git`): every change RoVibe makes is one commit, so what an
//! agent wrote or learned can be read back in the history and undone (`rovibe memory log|undo`).
//!
//! Git is a convenience, never a requirement: without the `git` program, or when a command fails
//! (another commit running at the same moment), the change is still on disk and the next commit
//! takes it along.

use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use serde::Serialize;

/// What git leaves out: the word-for-word archives (large, and kept for search, not for undo), the
/// older copies RoVibe keeps itself, the coffee-break state and Obsidian's window layout.
const IGNORE: &str =
    "archives/\n.rovibe-history/\n.pause-cafe.json\n.pause-cafe.lock\n.obsidian/workspace*.json\n";

fn git(root: &Path) -> Option<Command> {
    let bin = crate::util::find_program("git")?;
    let mut c = Command::new(bin);
    // RoVibe's own identity, and none of the user's hooks or signing setup.
    c.arg("-C")
        .arg(root)
        .args([
            "-c",
            "user.name=RoVibe",
            "-c",
            "user.email=rovibe@localhost",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    Some(c)
}

fn run(root: &Path, args: &[&str]) -> anyhow::Result<String> {
    let mut c = git(root).context("git is not installed")?;
    let out = c.args(args).output().context("running git")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Makes the vault a repository when it is not one yet.
pub fn ensure(root: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(root)?;
    if !root.join(".git").exists() {
        run(root, &["init", "-q"])?;
    }
    let ignore = root.join(".gitignore");
    if !ignore.exists() {
        std::fs::write(&ignore, IGNORE)?;
    }
    Ok(())
}

/// Commits everything that changed in the vault. Returns the commit id, or `None` when nothing
/// changed or git is not there. Never fails the caller's change: errors come back as `Err` for
/// logging only.
pub fn commit(root: &Path, message: &str) -> anyhow::Result<Option<String>> {
    if git(root).is_none() {
        return Ok(None);
    }
    ensure(root)?;
    run(root, &["add", "-A"])?;
    if run(root, &["status", "--porcelain"])?.trim().is_empty() {
        return Ok(None);
    }
    run(root, &["commit", "-q", "-m", message])?;
    Ok(Some(
        run(root, &["rev-parse", "--short", "HEAD"])?
            .trim()
            .to_string(),
    ))
}

/// Commits when `enabled`, printing (never returning) a failure.
pub fn commit_if(enabled: bool, root: &Path, message: &str) {
    if enabled {
        if let Err(e) = commit(root, message) {
            eprintln!("rovibe: memory history not recorded: {e:#}");
        }
    }
}

/// Commits only in a vault that is already a repository (callers that do not see the config).
pub fn commit_existing(root: &Path, message: &str) {
    if root.join(".git").exists() {
        commit_if(true, root, message);
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Change {
    pub id: String,
    /// Unix time.
    pub at: i64,
    pub message: String,
    /// Files it touched, relative to the vault.
    pub files: Vec<String>,
}

/// The latest changes, newest first; only those touching `path` (a file or folder of the vault) when
/// given.
pub fn log(root: &Path, path: Option<&str>, limit: usize) -> anyhow::Result<Vec<Change>> {
    if !root.join(".git").exists() {
        return Ok(vec![]);
    }
    let n = format!("-n{}", limit.max(1));
    let mut args = vec![
        "log",
        n.as_str(),
        "--name-only",
        "--format=%x1e%h%x1f%ct%x1f%s",
        "--",
    ];
    if let Some(p) = path {
        args.push(p);
    }
    let out = run(root, &args)?;
    let mut changes = vec![];
    for rec in out.split('\u{1e}').filter(|r| !r.trim().is_empty()) {
        let mut lines = rec.lines();
        let head = lines.next().unwrap_or_default();
        let mut f = head.split('\u{1f}');
        let (Some(id), Some(at), Some(msg)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        changes.push(Change {
            id: id.to_string(),
            at: at.parse().unwrap_or(0),
            message: msg.to_string(),
            files: lines
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(String::from)
                .collect(),
        });
    }
    Ok(changes)
}

/// Undoes one change with a new commit (`git revert`): later changes stay.
pub fn undo(root: &Path, id: &str) -> anyhow::Result<String> {
    anyhow::ensure!(
        !id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit()),
        "« {id} » is not a change id (see `rovibe memory log`)"
    );
    // Whatever is not committed yet goes in first, so the revert applies to a clean tree.
    commit(root, "Changes made outside RoVibe")?;
    run(root, &["revert", "--no-edit", id])?;
    Ok(run(root, &["rev-parse", "--short", "HEAD"])?
        .trim()
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commits_logs_and_undoes() {
        if crate::util::find_program("git").is_none() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::write(root.join("a.md"), "one\n").unwrap();
        let first = commit(root, "First").unwrap().unwrap();
        assert!(commit(root, "Nothing").unwrap().is_none());
        std::fs::write(root.join("a.md"), "two\n").unwrap();
        std::fs::create_dir_all(root.join("x/archives")).unwrap();
        std::fs::write(root.join("x/archives/s.txt"), "word for word").unwrap();
        let second = commit(root, "Second").unwrap().unwrap();
        let l = log(root, None, 10).unwrap();
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].id, second);
        assert_eq!(l[0].files, vec!["a.md"]); // archives are not versioned
        assert_eq!(log(root, Some("a.md"), 10).unwrap().len(), 2);
        undo(root, &second).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("a.md")).unwrap(), "one\n");
        assert!(undo(root, "not-an-id").is_err());
        let _ = first;
    }
}

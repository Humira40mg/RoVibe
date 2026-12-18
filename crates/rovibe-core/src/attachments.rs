//! Files given to an employee in their chat window: pasted pictures and files, picked files, files
//! dropped on it. They are copied under the data folder (`attachments/<employee>/`), where agents read
//! them without a permission prompt (their sessions get that folder as an extra directory), and the
//! message names them on lines of their own, under [`HEADER`], each one starting with [`MARK`].
//!
//! A copy and not the original: the agent sees the file as it was when it was sent, even if the original
//! moves or changes, and the chat can show it later.

use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::paths::Paths;

/// The line before the files of a message.
pub const HEADER: &str = "Attached files (read them):";
/// The start of the line of each file of a message.
pub const MARK: &str = "📎 ";
/// The biggest file that can be attached (copied).
pub const MAX_BYTES: u64 = 200 * 1024 * 1024;

/// Where the attached files of every employee go.
pub fn root(paths: &Paths) -> PathBuf {
    paths.data_dir.join("attachments")
}

/// A file name that is safe on every file system and keeps the extension: letters, digits, `.`, `-`, `_`.
fn safe_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    out = out.trim_start_matches('.').to_string();
    if out.chars().count() > 80 {
        // Keep the end: it holds the extension.
        out = out
            .chars()
            .rev()
            .take(80)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
    }
    if out.is_empty() {
        out = "file".into();
    }
    out
}

/// A path for a new file named like `name` in the employee's folder, never one that exists.
fn new_path(paths: &Paths, employee: &str, name: &str) -> anyhow::Result<PathBuf> {
    let who = crate::util::slugify(employee);
    let dir = root(paths).join(if who.is_empty() { "chat" } else { &who });
    std::fs::create_dir_all(&dir).with_context(|| format!("could not create {}", dir.display()))?;
    let stamp = crate::util::stamp(crate::util::now());
    let name = safe_name(name);
    for n in 0.. {
        let p = if n == 0 {
            dir.join(format!("{stamp}-{name}"))
        } else {
            dir.join(format!("{stamp}-{n}-{name}"))
        };
        if !p.exists() {
            return Ok(p);
        }
    }
    unreachable!()
}

/// Writes `bytes` (a pasted picture…) as a new attached file named like `name`.
pub fn store_bytes(
    paths: &Paths,
    employee: &str,
    name: &str,
    bytes: &[u8],
) -> anyhow::Result<PathBuf> {
    let p = new_path(paths, employee, name)?;
    std::fs::write(&p, bytes).with_context(|| format!("could not write {}", p.display()))?;
    Ok(p)
}

/// Copies the file `src` as a new attached file. Folders and files over [`MAX_BYTES`] are refused.
pub fn store_copy(paths: &Paths, employee: &str, src: &Path) -> anyhow::Result<PathBuf> {
    let meta = std::fs::metadata(src).with_context(|| format!("{} is gone", src.display()))?;
    anyhow::ensure!(
        meta.is_file(),
        "{} is a folder: give the files in it",
        src.display()
    );
    anyhow::ensure!(
        meta.len() <= MAX_BYTES,
        "{} is too big ({} MB, at most {} MB)",
        src.display(),
        meta.len() / (1024 * 1024),
        MAX_BYTES / (1024 * 1024)
    );
    let name = src
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".into());
    let p = new_path(paths, employee, &name)?;
    std::fs::copy(src, &p).with_context(|| format!("could not copy {}", src.display()))?;
    Ok(p)
}

/// The message to send: what was written, then the files.
pub fn compose(text: &str, files: &[PathBuf]) -> String {
    let text = text.trim();
    if files.is_empty() {
        return text.to_string();
    }
    let mut out = String::new();
    if !text.is_empty() {
        out.push_str(text);
        out.push_str("\n\n");
    }
    out.push_str(HEADER);
    for f in files {
        out.push('\n');
        out.push_str(MARK);
        out.push_str(&f.to_string_lossy());
    }
    out
}

/// What a message says and the files it gives (the reverse of [`compose`]). Text with no files comes
/// back as it is.
pub fn split(message: &str) -> (String, Vec<PathBuf>) {
    let mut files = vec![];
    let mut kept: Vec<&str> = vec![];
    for line in message.lines() {
        if let Some(p) = line
            .strip_prefix(MARK)
            .map(str::trim)
            .filter(|p| p.starts_with('/'))
        {
            files.push(PathBuf::from(p));
        } else if line.trim() != HEADER {
            kept.push(line);
        }
    }
    if files.is_empty() {
        return (message.to_string(), files);
    }
    (kept.join("\n").trim().to_string(), files)
}

/// Whether the chat can show the file as a picture.
pub fn is_image(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| matches!(e.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compose_and_split_round_trip() {
        let files = vec![
            PathBuf::from("/data/attachments/ana/20261218-150000-shot.png"),
            PathBuf::from("/data/attachments/ana/20261218-150001-map notes.txt"),
        ];
        let m = compose("  Look at this\nsecond line ", &files);
        assert!(m.starts_with("Look at this\nsecond line\n\nAttached files"));
        assert!(m.contains("\n📎 /data/attachments/ana/20261218-150000-shot.png\n"));
        let (text, back) = split(&m);
        assert_eq!(text, "Look at this\nsecond line");
        assert_eq!(back, files);
        // Only files.
        let (text, back) = split(&compose("", &files[..1]));
        assert_eq!(text, "");
        assert_eq!(back.len(), 1);
        // No files: nothing changes, even a header written by hand.
        assert_eq!(compose(" hi ", &[]), "hi");
        assert_eq!(split(HEADER).0, HEADER);
    }

    #[test]
    fn stores_copies_with_safe_unique_names() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::under(t.path());
        let a = store_bytes(&paths, "Ana Lopez", "../Screen shot?.png", b"png").unwrap();
        let b = store_bytes(&paths, "Ana Lopez", "../Screen shot?.png", b"png2").unwrap();
        assert_ne!(a, b);
        assert!(a.starts_with(root(&paths).join("ana-lopez")));
        let name = a.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.ends_with("-_Screen_shot_.png"), "{name}");
        assert!(!name.contains('/'));
        let src = t.path().join("notes.txt");
        std::fs::write(&src, "x").unwrap();
        let c = store_copy(&paths, "ana-lopez", &src).unwrap();
        assert_eq!(std::fs::read_to_string(c).unwrap(), "x");
        assert!(store_copy(&paths, "ana-lopez", t.path()).is_err());
        assert!(is_image(&a) && !is_image(&src));
    }
}

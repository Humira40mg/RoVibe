//! A game's context documents: game design documents, story, art direction, references… that the user
//! gives the game's agents. They are plain files in the game's `docs` folder (`{game}/docs` by default),
//! added at creation or later; agents get the list (paths and a first line) when their session starts
//! and read the ones their task needs.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, bail};
use rusqlite::Connection;
use serde::Serialize;

use crate::config::Config;
use crate::games::Game;

/// Where removed documents go, inside the docs folder (never listed, never given to agents).
pub const REMOVED_DIR: &str = ".rovibe-removed";

/// Most documents listed in an agent's briefing.
const BRIEFING_MAX_DOCS: usize = 40;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Doc {
    /// Path relative to the docs folder (`/` separated).
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    /// Seconds since the epoch.
    pub modified: i64,
    /// An agent reads it as is (text, PDF, image); other formats (Word, OpenDocument…) need converting.
    pub readable: bool,
}

/// Extensions an agent's file reader handles directly.
const TEXT_EXT: &[&str] = &[
    "md", "markdown", "txt", "text", "rst", "org", "adoc", "csv", "tsv", "json", "jsonc", "yaml",
    "yml", "toml", "xml", "html", "htm", "lua", "luau", "ts", "tsx", "js", "ini", "log",
];
const OTHER_READABLE_EXT: &[&str] = &["pdf", "png", "jpg", "jpeg", "gif", "webp", "ipynb"];

fn ext(p: &Path) -> String {
    p.extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

pub fn is_text(p: &Path) -> bool {
    TEXT_EXT.contains(&ext(p).as_str())
}

pub fn is_readable(p: &Path) -> bool {
    let e = ext(p);
    TEXT_EXT.contains(&e.as_str()) || OTHER_READABLE_EXT.contains(&e.as_str())
}

/// The game's docs folder (it may not exist yet).
pub fn dir(cfg: &Config, g: &Game) -> anyhow::Result<PathBuf> {
    crate::games::folders(cfg, g)
        .remove("docs")
        .with_context(|| format!("« {} » has no docs folder (unknown environment?)", g.name))
}

/// The game's documents, sorted by name. Hidden files and folders are left out.
pub fn list(cfg: &Config, g: &Game) -> anyhow::Result<Vec<Doc>> {
    list_in(&dir(cfg, g)?)
}

pub fn list_in(root: &Path) -> anyhow::Result<Vec<Doc>> {
    let mut out = vec![];
    if root.is_dir() {
        walk(root, root, 0, &mut out);
    }
    out.sort_by_key(|a| a.name.to_lowercase());
    Ok(out)
}

fn walk(root: &Path, d: &Path, depth: usize, out: &mut Vec<Doc>) {
    let Ok(rd) = std::fs::read_dir(d) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || name.ends_with('~') {
            continue;
        }
        let p = e.path();
        let Ok(meta) = std::fs::metadata(&p) else {
            continue;
        };
        if meta.is_dir() {
            if depth < 4 {
                walk(root, &p, depth + 1, out);
            }
            continue;
        }
        let rel = p
            .strip_prefix(root)
            .unwrap_or(&p)
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        out.push(Doc {
            name: rel,
            readable: is_readable(&p),
            bytes: meta.len(),
            modified: meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0),
            path: p,
        });
    }
}

/// `name.ext`, then `name (2).ext`, `name (3).ext`… the first that does not exist in `dir`.
pub fn free_name(dir: &Path, file_name: &str) -> PathBuf {
    let first = dir.join(file_name);
    if !first.exists() {
        return first;
    }
    let p = Path::new(file_name);
    let stem = p
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = p
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|c| !c.exists())
        .expect("an unused name")
}

/// Copies `files` into the game's docs folder (created if needed); folders are copied with what they
/// hold. A file already in the docs folder stays as it is. Returns the documents' new paths.
pub fn add(
    conn: Option<&Connection>,
    cfg: &Config,
    g: &Game,
    files: &[PathBuf],
) -> anyhow::Result<Vec<PathBuf>> {
    let root = dir(cfg, g)?;
    let added = add_in(&root, files)?;
    if let (Some(c), false) = (conn, added.is_empty()) {
        crate::journal::log(
            c,
            "user",
            Some(g.id),
            "docs.add",
            &serde_json::json!({ "files": added }),
        )?;
    }
    Ok(added)
}

pub fn add_in(root: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    std::fs::create_dir_all(root).with_context(|| format!("creating {}", root.display()))?;
    let canon_root = root.canonicalize()?;
    let mut out = vec![];
    for f in files {
        let src = crate::util::expand_tilde(&f.to_string_lossy());
        let meta =
            std::fs::metadata(&src).with_context(|| format!("« {} » not found", src.display()))?;
        if src.canonicalize().is_ok_and(|c| c.starts_with(&canon_root)) {
            out.push(src);
            continue;
        }
        let Some(file_name) = src.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            bail!("« {} » has no file name", src.display());
        };
        let dest = free_name(root, &file_name);
        if meta.is_dir() {
            copy_dir(&src, &dest)?;
        } else {
            std::fs::copy(&src, &dest)
                .with_context(|| format!("copying {} to {}", src.display(), dest.display()))?;
        }
        out.push(dest);
    }
    Ok(out)
}

fn copy_dir(src: &Path, dest: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dest)?;
    for e in std::fs::read_dir(src)?.flatten() {
        let (from, to) = (e.path(), dest.join(e.file_name()));
        if e.file_type()?.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)
                .with_context(|| format!("copying {} to {}", from.display(), to.display()))?;
        }
    }
    Ok(())
}

/// Takes a document away from the game's agents: it moves to `.rovibe-removed/` in the docs folder
/// (never deleted). `name` is the document's name as listed, or its path.
pub fn remove(
    conn: Option<&Connection>,
    cfg: &Config,
    g: &Game,
    name: &str,
) -> anyhow::Result<PathBuf> {
    let root = dir(cfg, g)?;
    let moved = remove_in(&root, name)?;
    if let Some(c) = conn {
        crate::journal::log(
            c,
            "user",
            Some(g.id),
            "docs.remove",
            &serde_json::json!({ "name": name, "moved_to": moved }),
        )?;
    }
    Ok(moved)
}

pub fn remove_in(root: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let docs = list_in(root)?;
    let wanted = Path::new(name);
    let d = docs
        .iter()
        .find(|d| d.name == name || d.path == wanted)
        .or_else(|| {
            // A bare file name, when only one document has it.
            let mut it = docs
                .iter()
                .filter(|d| d.path.file_name().is_some_and(|f| f == name));
            match (it.next(), it.next()) {
                (Some(d), None) => Some(d),
                _ => None,
            }
        })
        .with_context(|| format!("no document « {name} » in {}", root.display()))?;
    let bin = root
        .join(REMOVED_DIR)
        .join(crate::util::stamp(crate::util::now()));
    let dest = bin.join(&d.name);
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::rename(&d.path, &dest)
        .with_context(|| format!("moving {} to {}", d.path.display(), dest.display()))?;
    Ok(dest)
}

/// A document's first meaningful line (a title or a sentence), for text documents.
fn first_line(p: &Path) -> Option<String> {
    if !is_text(p) {
        return None;
    }
    let mut buf = vec![0u8; 4096];
    let n = {
        use std::io::Read;
        std::fs::File::open(p).ok()?.read(&mut buf).ok()?
    };
    let text = String::from_utf8_lossy(&buf[..n]);
    let mut lines = text.lines().map(str::trim);
    // Skip YAML front matter.
    let mut in_fm = false;
    for (i, l) in lines.by_ref().enumerate() {
        if i == 0 && l == "---" {
            in_fm = true;
            continue;
        }
        if in_fm {
            if l == "---" {
                in_fm = false;
            }
            continue;
        }
        let t = l.trim_start_matches('#').trim();
        if !t.is_empty() {
            let short: String = t.chars().take(120).collect();
            return Some(if t.chars().count() > 120 {
                format!("{short}…")
            } else {
                short
            });
        }
    }
    None
}

pub fn human_size(b: u64) -> String {
    match b {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.0} KB", b as f64 / 1024.0),
        b => format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)),
    }
}

/// What an agent of `g` is told about the game's documents when its session starts. `None` without
/// documents.
pub fn briefing(cfg: &Config, g: &Game) -> Option<String> {
    let root = dir(cfg, g).ok()?;
    briefing_in(&root, &g.name)
}

pub fn briefing_in(root: &Path, game_name: &str) -> Option<String> {
    let docs = list_in(root).ok()?;
    if docs.is_empty() {
        return None;
    }
    let mut out = format!(
        "## Context documents of « {game_name} »\n\nThe user gave these documents about the game (game design, story, \
         art direction, references…), in {}. Read the ones that bear on your task before you plan it (all of them \
         when you start something new), and follow them. When the game and a document disagree, ask the user \
         before changing either.\n\n",
        root.display()
    );
    for d in docs.iter().take(BRIEFING_MAX_DOCS) {
        let mut line = format!("- {} ({})", d.path.display(), human_size(d.bytes));
        if let Some(t) = first_line(&d.path) {
            line.push_str(&format!(": {t}"));
        }
        if !d.readable {
            line.push_str(" — not plain text: convert it (pandoc, pdftotext, unzip…) to read it");
        }
        out.push_str(&line);
        out.push('\n');
    }
    if docs.len() > BRIEFING_MAX_DOCS {
        out.push_str(&format!(
            "- … and {} more in that folder\n",
            docs.len() - BRIEFING_MAX_DOCS
        ));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_list_remove_briefing() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("src");
        std::fs::create_dir_all(src.join("refs")).unwrap();
        std::fs::write(
            src.join("GDD.md"),
            "---\nx: 1\n---\n\n# Boat Race design\n\nBoats.",
        )
        .unwrap();
        std::fs::write(src.join("art.pdf"), b"%PDF").unwrap();
        std::fs::write(src.join("pitch.docx"), b"PK").unwrap();
        std::fs::write(src.join("refs").join("a.png"), b"png").unwrap();
        let root = d.path().join("game").join("docs");
        assert!(list_in(&root).unwrap().is_empty());
        assert!(briefing_in(&root, "Boat Race").is_none());

        let added = add_in(
            &root,
            &[
                src.join("GDD.md"),
                src.join("art.pdf"),
                src.join("pitch.docx"),
                src.join("refs"),
            ],
        )
        .unwrap();
        assert_eq!(added.len(), 4);
        // The same name again: a second copy, never an overwrite.
        let again = add_in(&root, &[src.join("GDD.md")]).unwrap();
        assert_eq!(again[0], root.join("GDD (2).md"));
        // A file already in the folder is left alone.
        assert_eq!(
            add_in(&root, &[root.join("art.pdf")]).unwrap()[0],
            root.join("art.pdf")
        );

        let names: Vec<String> = list_in(&root)
            .unwrap()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(
            names,
            [
                "art.pdf",
                "GDD (2).md",
                "GDD.md",
                "pitch.docx",
                "refs/a.png"
            ]
        );
        let docx = list_in(&root)
            .unwrap()
            .into_iter()
            .find(|d| d.name == "pitch.docx")
            .unwrap();
        assert!(!docx.readable);

        let b = briefing_in(&root, "Boat Race").unwrap();
        assert!(b.contains("Context documents of « Boat Race »"));
        assert!(b.contains("GDD.md (") && b.contains(": Boat Race design"));
        assert!(b.contains("pitch.docx") && b.contains("convert it"));

        let moved = remove_in(&root, "GDD (2).md").unwrap();
        assert!(moved.exists() && moved.starts_with(root.join(REMOVED_DIR)));
        remove_in(&root, "a.png").unwrap();
        assert!(remove_in(&root, "nothing.md").is_err());
        let names: Vec<String> = list_in(&root)
            .unwrap()
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, ["art.pdf", "GDD.md", "pitch.docx"]);
    }

    #[test]
    fn readable_formats() {
        assert!(is_readable(Path::new("a.MD")) && is_readable(Path::new("b.pdf")));
        assert!(!is_readable(Path::new("c.docx")) && !is_readable(Path::new("d.odt")));
        assert_eq!(human_size(2048), "2 KB");
    }
}

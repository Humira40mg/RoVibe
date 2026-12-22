//! The library (« la bibliothèque »): every agent skill RoVibe knows, as books on shelves, lent to
//! employees, retouched by them, put away. Agents of every CLI get the books they borrowed.
//!
//! ```text
//! <data>/bibliotheque/              a git repository: one commit per change (history, undo)
//!   <book>/                         a skill: SKILL.md and its files, plus .livre.json (origin, licence…)
//!   .propositions/<book>/           books written by employees, waiting for the user's yes
//!   .grenier/<book>/                put away (attic): restored or deleted for good from there
//!   .retouches/<id>/                a retouch in progress: retouche.json + livre/ (the copy being edited)
//!   .anciennes-versions/<book>/     the user's own books as they were before an accepted retouch
//!   .tes-livres.json                which of the user's own books are off the shelves
//!   .lectures.json                  how often each book was read, when, by whom (not in git)
//! ```
//!
//! Shelves:
//! - **RoVibe**: the skills built into RoVibe (`templates/plugin/skills`). Written here once; a new RoVibe
//!   version updates them unless the user retouched them, then the new edition is only offered.
//! - **Added**: books added from GitHub or a folder, and employees' proposals the user accepted.
//! - **Auto**: `luau-rojo`, `roblox-ts`, `rovibe-stats`, which RoVibe puts in a game's code folder
//!   (langsetup.rs, instrument.rs). Shown, never lent or removed here: they follow the game.
//! - **Personal**: the user's own skills in `~/.claude/skills`, shown where they are, never moved
//!   (except to the attic when the user asks). `synced/` (claude.ai's copies) is left out.
//! - **Proposed**: `.propositions/`.
//!
//! Every book is lent to every employee unless the user took it back (`books_off` in PROFIL.md), so
//! a new book reaches everyone. At launch ([`prepare_session`]) RoVibe gives a Claude Code session a
//! plugin holding the library books it borrowed and switches off the personal ones it did not; other
//! CLIs read the books from `~/.agents/skills` (links RoVibe keeps) with the others switched off in
//! their own config (Codex, OpenCode; Antigravity has no such switch and sees them all).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::paths::Paths;
use crate::util::{now, write_atomic};

pub const META_FILE: &str = ".livre.json";
const PROPOSALS: &str = ".propositions";
const ATTIC: &str = ".grenier";
const RETOUCHES: &str = ".retouches";
const OLD_VERSIONS: &str = ".anciennes-versions";
const PERSONAL_STATE: &str = ".tes-livres.json";
const READS: &str = ".lectures.json";
const GITIGNORE: &str = ".retouches/\n.lectures.json\n";
/// The plugin name of the books a Claude Code session borrowed: skills read `rovibe-skills:<book>`.
pub const PLUGIN_NAME: &str = crate::skillpack::PLUGIN_NAME;
/// Above this many books an agent picks the wrong one more often (see docs/LIBRARY.md).
pub const MANY_BOOKS: usize = 10;
/// Longest description a skill may have (Claude Code, Codex and OpenCode cut or refuse beyond).
const DESCRIPTION_MAX: usize = 1024;

/// The skills RoVibe puts in games by itself.
const AUTO: &[(&str, &str)] = &[
    (
        "luau-rojo",
        include_str!("../templates/skills/luau-rojo/SKILL.md"),
    ),
    (
        "roblox-ts",
        include_str!("../templates/skills/roblox-ts/SKILL.md"),
    ),
    (
        "rovibe-stats",
        include_str!("../templates/skills/rovibe-stats/SKILL.md"),
    ),
];

/// Origin and licence of the bundled books: name prefix, upstream, licence file in the plugin (None: the
/// book has its own).
const BUNDLED: &[(&str, &str, Option<&str>)] = &[
    (
        "roblox-vfx-animation",
        "https://github.com/adnvli/vfxskill",
        None,
    ),
    (
        "building-",
        "https://github.com/ohzw/roblox-dev-skills",
        Some("licenses/roblox-dev-skills-LICENSE"),
    ),
    (
        "roblox-method",
        "https://github.com/addyosmani/agent-skills",
        Some("licenses/agent-skills-LICENSE"),
    ),
    (
        "blender-",
        "https://github.com/EL4CTEO/blender-skills",
        Some("licenses/blender-skills-LICENSE"),
    ),
];

/// RoVibe books taken out of RoVibe: removed from the user's library at the next start (git history keeps
/// them), retouched or not. `building-3d-objects` built props from parts and CSG in Studio, against RoVibe's
/// rule that every 3D model is made in Blender.
const WITHDRAWN: &[&str] = &["building-3d-objects"];

// ---------------------------------------------------------------------------------------------
// Where things are

/// The folders the library works with (tests point them to a temporary folder).
#[derive(Debug, Clone)]
pub struct Places {
    pub library: PathBuf,
    /// The user's own Claude Code skills (`~/.claude/skills`, or `$CLAUDE_CONFIG_DIR/skills`).
    pub personal: PathBuf,
    /// The folder Codex, OpenCode and Antigravity all read (`~/.agents/skills`).
    pub shared: PathBuf,
}

impl Places {
    /// A throw-away home (`ROVIBE_HOME`, unit tests) keeps the user's real skill folders out of reach:
    /// it gets its own `home/.claude/skills` and `home/.agents/skills`.
    pub fn new(paths: &Paths) -> Places {
        let sandbox = std::env::var_os("ROVIBE_HOME")
            .filter(|v| !v.is_empty())
            .map(|h| PathBuf::from(h).join("home"))
            .or_else(|| cfg!(test).then(|| paths.data_dir.join("home")));
        let (claude, home) = match sandbox {
            Some(h) => (h.join(".claude"), h),
            None => (
                std::env::var_os("CLAUDE_CONFIG_DIR")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| crate::util::home_dir().join(".claude")),
                crate::util::home_dir(),
            ),
        };
        Places {
            library: paths.data_dir.join("bibliotheque"),
            personal: claude.join("skills"),
            shared: home.join(".agents").join("skills"),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Shelf {
    Rovibe,
    Added,
    Auto,
    Personal,
    Proposed,
    Attic,
}

impl Shelf {
    pub fn as_str(self) -> &'static str {
        match self {
            Shelf::Rovibe => "rovibe",
            Shelf::Added => "added",
            Shelf::Auto => "auto",
            Shelf::Personal => "personal",
            Shelf::Proposed => "proposed",
            Shelf::Attic => "attic",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
struct Meta {
    /// `rovibe`, `import`, `employee`, or `personal` (a personal book in the attic).
    #[serde(default)]
    origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    license: Option<String>,
    /// Digest of the RoVibe edition last written here (bundled books).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    base: Option<String>,
    #[serde(default)]
    retired: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    added: Option<String>,
    /// Who wrote it (an employee's name) for proposals and accepted proposals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    by: Option<String>,
    /// When it went to the attic (Unix time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attic_since: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct BookFile {
    /// Relative to the book's folder.
    pub path: String,
    pub bytes: u64,
    /// `rules` (SKILL.md), `reference`, `script` or `other`.
    pub kind: &'static str,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Book {
    pub name: String,
    pub shelf: Shelf,
    pub dir: PathBuf,
    pub description: String,
    /// `vfx`, `maps`, `blender`, `code`, `stats`, `sound`, `image` or `other`: the colour of its spine.
    pub category: &'static str,
    pub source: Option<String>,
    pub license: Option<String>,
    /// Off the shelves: lent to nobody.
    pub retired: bool,
    /// A RoVibe book the user changed.
    pub retouched: bool,
    /// A RoVibe book the user changed, while RoVibe now ships another edition.
    pub new_edition: bool,
    pub files: Vec<BookFile>,
    pub scripts: bool,
    pub reads: u64,
    pub last_read: Option<i64>,
    pub last_reader: Option<String>,
    /// Who wrote it (proposals).
    pub by: Option<String>,
    /// Auto books: the games that have it.
    pub games: Vec<String>,
}

impl Book {
    /// Can be lent or taken back per employee.
    pub fn lendable(&self) -> bool {
        matches!(self.shelf, Shelf::Rovibe | Shelf::Added | Shelf::Personal)
    }
    /// Can be retouched by an employee.
    pub fn editable(&self) -> bool {
        matches!(
            self.shelf,
            Shelf::Rovibe | Shelf::Added | Shelf::Personal | Shelf::Proposed
        )
    }
}

// ---------------------------------------------------------------------------------------------
// Reading skills

/// `name` and `description` from a SKILL.md front matter (YAML: plain, quoted, `>` and `|` values).
pub fn skill_header(text: &str) -> (Option<String>, String) {
    let mut lines = text.lines();
    if lines.next().map(str::trim) != Some("---") {
        return (None, String::new());
    }
    let fm: Vec<&str> = lines.take_while(|l| l.trim() != "---").collect();
    let value = |key: &str| -> Option<String> {
        let i = fm
            .iter()
            .position(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with(':')))?;
        let first = fm[i][key.len() + 1..].trim();
        let block = matches!(first, "" | ">" | "|" | ">-" | "|-" | ">+" | "|+");
        if !block {
            return Some(first.trim_matches(['"', '\'']).to_string());
        }
        let mut out = vec![];
        for l in &fm[i + 1..] {
            if !l.starts_with([' ', '\t']) && !l.trim().is_empty() {
                break;
            }
            out.push(l.trim());
        }
        let joiner = if first.starts_with('|') { "\n" } else { " " };
        Some(out.join(joiner).trim().to_string())
    };
    (value("name"), value("description").unwrap_or_default())
}

fn category(name: &str, description: &str) -> &'static str {
    let n = name.to_lowercase();
    let d = description.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|x| n.contains(x));
    if has(&["vfx", "anim", "particle"]) {
        "vfx"
    } else if has(&["blender"]) {
        "blender"
    } else if has(&["building", "map", "level", "world"]) {
        "maps"
    } else if has(&["stats", "analytic"]) {
        "stats"
    } else if has(&["sfx", "audio", "sound", "music", "voice"]) {
        "sound"
    } else if has(&["image", "thumbnail", "icon", "art", "video"]) {
        "image"
    } else if has(&["luau", "rojo", "-ts", "typescript", "code"]) || d.contains("luau") {
        "code"
    } else {
        "other"
    }
}

/// Every file of `dir` (relative path, contents), sorted, without RoVibe's own files and hidden folders.
fn files_of(dir: &Path) -> Vec<(String, PathBuf)> {
    fn walk(base: &Path, d: &Path, out: &mut Vec<(String, PathBuf)>) {
        let Ok(rd) = std::fs::read_dir(d) else {
            return;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name == META_FILE || name == ".git" || name == ".DS_Store" {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                if !name.starts_with('.') {
                    walk(base, &p, out);
                }
            } else if p.is_file() {
                let rel = p
                    .strip_prefix(base)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((rel, p));
            }
        }
    }
    let mut out = vec![];
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn digest_of(files: &[(String, Vec<u8>)]) -> String {
    let mut h = Sha256::new();
    for (p, c) in files {
        h.update(p.as_bytes());
        h.update([0]);
        h.update((c.len() as u64).to_le_bytes());
        h.update(c);
    }
    h.finalize()
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn dir_digest(dir: &Path) -> String {
    let files: Vec<(String, Vec<u8>)> = files_of(dir)
        .into_iter()
        .map(|(r, p)| (r, std::fs::read(p).unwrap_or_default()))
        .collect();
    digest_of(&files)
}

fn file_kind(rel: &str) -> &'static str {
    let lower = rel.to_lowercase();
    if lower == "skill.md" {
        "rules"
    } else if lower.starts_with("license")
        || lower.starts_with("licence")
        || lower.starts_with("credits")
    {
        "licence"
    } else if lower.starts_with("scripts/")
        || [
            ".sh", ".py", ".js", ".mjs", ".ts", ".luau", ".lua", ".rb", ".ps1",
        ]
        .iter()
        .any(|x| lower.ends_with(x))
    {
        "script"
    } else if lower.ends_with(".md") || lower.ends_with(".txt") {
        "reference"
    } else {
        "other"
    }
}

fn read_meta(dir: &Path) -> Meta {
    std::fs::read_to_string(dir.join(META_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_meta(dir: &Path, m: &Meta) -> anyhow::Result<()> {
    write_atomic(
        &dir.join(META_FILE),
        (serde_json::to_string_pretty(m)? + "\n").as_bytes(),
    )?;
    Ok(())
}

pub(crate) fn copy_dir(from: &Path, to: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(to)?;
    for (rel, p) in files_of(from) {
        let dest = to.join(&rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::copy(&p, &dest).with_context(|| format!("copying {}", p.display()))?;
    }
    Ok(())
}

/// Replaces the files of `dir` (not its `.livre.json`) with those of `from`.
fn replace_files(dir: &Path, from: &Path) -> anyhow::Result<()> {
    for (_, p) in files_of(dir) {
        std::fs::remove_file(&p)?;
    }
    remove_empty_dirs(dir);
    copy_dir(from, dir)
}

fn remove_empty_dirs(dir: &Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && !p.is_symlink() {
                remove_empty_dirs(&p);
                let _ = std::fs::remove_dir(&p);
            }
        }
    }
}

fn check_name(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.is_empty()
            && !name.starts_with(['.', '-'])
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "« {name} » is not a usable book name (letters, digits, - and _)"
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The bundled books

fn bundled_files() -> BTreeMap<String, Vec<(String, Vec<u8>)>> {
    let mut out: BTreeMap<String, Vec<(String, Vec<u8>)>> = BTreeMap::new();
    for (p, c) in crate::skillpack::FILES {
        let Some(rest) = p.strip_prefix("skills/") else {
            continue;
        };
        let Some((book, rel)) = rest.split_once('/') else {
            continue;
        };
        out.entry(book.to_string())
            .or_default()
            .push((rel.to_string(), c.to_vec()));
    }
    for (book, files) in out.iter_mut() {
        if let Some((_, _, Some(lic))) = BUNDLED.iter().find(|(pre, _, _)| book.starts_with(pre)) {
            if !files.iter().any(|(r, _)| r == "LICENSE") {
                if let Some((_, c)) = crate::skillpack::FILES.iter().find(|(p, _)| p == lic) {
                    files.push(("LICENSE".into(), c.to_vec()));
                }
            }
        }
        files.sort();
    }
    out
}

fn bundled_source(book: &str) -> Option<&'static str> {
    BUNDLED
        .iter()
        .find(|(pre, _, _)| book.starts_with(pre))
        .map(|(_, s, _)| *s)
}

/// Creates the library (a git repository) and writes or updates RoVibe's books. A RoVibe book the user
/// retouched is kept as it is.
pub fn ensure(places: &Places) -> anyhow::Result<()> {
    let lib = &places.library;
    std::fs::create_dir_all(lib)?;
    let fresh = !lib.join(".git").exists();
    if crate::util::find_program("git").is_some() {
        crate::vaultgit::ensure(lib)?;
        let ignore = lib.join(".gitignore");
        if std::fs::read_to_string(&ignore).ok().as_deref() != Some(GITIGNORE) {
            std::fs::write(&ignore, GITIGNORE)?;
        }
    }
    let mut changed = vec![];
    let mut withdrawn = vec![];
    for name in WITHDRAWN {
        for d in [lib.join(name), lib.join(ATTIC).join(name)] {
            if d.is_dir() && read_meta(&d).origin == "rovibe" {
                std::fs::remove_dir_all(&d)?;
                withdrawn.push(name.to_string());
            }
        }
    }
    for (book, files) in bundled_files() {
        let d = lib.join(&book);
        let digest = digest_of(&files);
        let mut meta = read_meta(&d);
        if d.join("SKILL.md").is_file() {
            if meta.base.as_deref() == Some(digest.as_str()) {
                continue;
            }
            // The user's version: leave it, the new edition is offered on its card.
            if meta.base.is_some() && dir_digest(&d) != meta.base.clone().unwrap_or_default() {
                continue;
            }
            for (_, p) in files_of(&d) {
                std::fs::remove_file(p)?;
            }
            remove_empty_dirs(&d);
        } else if lib.join(ATTIC).join(&book).exists() {
            continue;
        }
        for (rel, c) in &files {
            let f = d.join(rel);
            std::fs::create_dir_all(f.parent().unwrap())?;
            std::fs::write(&f, c)?;
        }
        meta.origin = "rovibe".into();
        meta.source = bundled_source(&book).map(String::from);
        meta.license = Some("MIT".into());
        meta.base = Some(digest);
        meta.added.get_or_insert_with(crate::memory::today);
        write_meta(&d, &meta)?;
        changed.push(book);
    }
    if !changed.is_empty() || !withdrawn.is_empty() {
        let msg = if fresh {
            "Library created with RoVibe's books".to_string()
        } else if changed.is_empty() {
            format!("Withdrawn by RoVibe: {}", withdrawn.join(", "))
        } else {
            format!("RoVibe's new editions: {}", changed.join(", "))
        };
        crate::vaultgit::commit_existing(lib, &msg);
    }
    Ok(())
}

/// The RoVibe edition of a book the user retouched, to compare or take back.
pub fn bundled_edition(name: &str) -> Option<Vec<(String, Vec<u8>)>> {
    bundled_files().remove(name)
}

/// Puts RoVibe's current edition in place of the user's version of `name` (history keeps theirs).
pub fn take_new_edition(places: &Places, name: &str) -> anyhow::Result<()> {
    let files =
        bundled_edition(name).with_context(|| format!("« {name} » is not a RoVibe book"))?;
    let d = places.library.join(name);
    for (_, p) in files_of(&d) {
        std::fs::remove_file(p)?;
    }
    remove_empty_dirs(&d);
    for (rel, c) in &files {
        let f = d.join(rel);
        std::fs::create_dir_all(f.parent().unwrap())?;
        std::fs::write(&f, c)?;
    }
    let mut meta = read_meta(&d);
    meta.base = Some(digest_of(&files));
    write_meta(&d, &meta)?;
    crate::vaultgit::commit_existing(
        &places.library,
        &format!("{name}: RoVibe's edition taken back"),
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Listing

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Read {
    n: u64,
    last: i64,
    by: String,
}

fn reads(places: &Places) -> BTreeMap<String, Read> {
    std::fs::read_to_string(places.library.join(READS))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Counts one read of `skill` (`rovibe-skills:x`, `x`) by `who` (from the `Skill` tool call of a hook).
pub fn record_read(places: &Places, skill: &str, who: &str) -> anyhow::Result<()> {
    let name = skill.rsplit(':').next().unwrap_or(skill).trim();
    if name.is_empty() || !places.library.is_dir() {
        return Ok(());
    }
    let mut all = reads(places);
    let r = all.entry(name.to_string()).or_default();
    r.n += 1;
    r.last = now();
    r.by = who.to_string();
    write_atomic(
        &places.library.join(READS),
        serde_json::to_string(&all)?.as_bytes(),
    )?;
    Ok(())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersonalState {
    #[serde(default)]
    retired: BTreeSet<String>,
}

fn personal_state(places: &Places) -> PersonalState {
    std::fs::read_to_string(places.library.join(PERSONAL_STATE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn book_at(
    dir: &Path,
    shelf: Shelf,
    name_hint: &str,
    reads: &BTreeMap<String, Read>,
) -> Option<Book> {
    let text = std::fs::read_to_string(dir.join("SKILL.md")).ok()?;
    let (name, description) = skill_header(&text);
    let name = name
        .filter(|n| !n.is_empty() && shelf == Shelf::Proposed)
        .unwrap_or_else(|| name_hint.to_string());
    let meta = read_meta(dir);
    let files: Vec<BookFile> = files_of(dir)
        .into_iter()
        .map(|(rel, p)| BookFile {
            kind: file_kind(&rel),
            bytes: std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0),
            path: rel,
        })
        .collect();
    let retouched =
        shelf == Shelf::Rovibe && meta.base.as_ref().is_some_and(|b| *b != dir_digest(dir));
    let new_edition = retouched
        && bundled_files()
            .get(&name)
            .is_some_and(|f| Some(digest_of(f)) != meta.base);
    let r = reads.get(&name);
    Some(Book {
        category: category(&name, &description),
        scripts: files.iter().any(|f| f.kind == "script"),
        files,
        description,
        source: meta.source.clone(),
        license: meta.license.clone().or_else(|| license_of(dir)),
        retired: meta.retired,
        retouched,
        new_edition,
        reads: r.map_or(0, |r| r.n),
        last_read: r.map(|r| r.last),
        last_reader: r.map(|r| r.by.clone()),
        by: meta.by.clone(),
        games: vec![],
        shelf,
        dir: dir.to_path_buf(),
        name,
    })
}

/// The licence named in a `LICENSE*` file of `dir` (first words), if any.
fn license_of(dir: &Path) -> Option<String> {
    let rd = std::fs::read_dir(dir).ok()?;
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().to_uppercase();
        if n.starts_with("LICENSE") || n.starts_with("LICENCE") || n.starts_with("COPYING") {
            let t = std::fs::read_to_string(e.path()).ok()?;
            let first = t.lines().find(|l| !l.trim().is_empty())?.trim().to_string();
            for (k, v) in [
                ("MIT", "MIT"),
                ("APACHE", "Apache-2.0"),
                ("BSD", "BSD"),
                ("GNU GENERAL", "GPL"),
                ("MOZILLA", "MPL-2.0"),
            ] {
                if first.to_uppercase().contains(k) {
                    return Some(v.into());
                }
            }
            return Some(first.chars().take(40).collect());
        }
    }
    None
}

fn subdirs(d: &Path) -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = std::fs::read_dir(d)
        .map(|rd| {
            rd.flatten()
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
                .filter(|(n, p)| !n.starts_with('.') && p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

/// Every book, shelf by shelf. `games` (slug, code folder) say which games have the auto books.
pub fn list(places: &Places, games: &[(String, PathBuf)]) -> Vec<Book> {
    let reads = reads(places);
    let mut out = vec![];
    for (name, d) in subdirs(&places.library) {
        let origin = read_meta(&d).origin;
        let shelf = if origin == "rovibe" {
            Shelf::Rovibe
        } else {
            Shelf::Added
        };
        out.extend(book_at(&d, shelf, &name, &reads));
    }
    for (name, text) in AUTO {
        let (_, description) = skill_header(text);
        let with: Vec<String> = games
            .iter()
            .filter(|(_, code)| {
                code.join(".claude/skills")
                    .join(name)
                    .join("SKILL.md")
                    .is_file()
            })
            .map(|(g, _)| g.clone())
            .collect();
        let r = reads.get(*name);
        out.push(Book {
            name: name.to_string(),
            shelf: Shelf::Auto,
            dir: PathBuf::new(),
            category: category(name, &description),
            description,
            source: Some("RoVibe".into()),
            license: None,
            retired: false,
            retouched: false,
            new_edition: false,
            files: vec![BookFile {
                path: "SKILL.md".into(),
                bytes: text.len() as u64,
                kind: "rules",
            }],
            scripts: false,
            reads: r.map_or(0, |r| r.n),
            last_read: r.map(|r| r.last),
            last_reader: r.map(|r| r.by.clone()),
            by: None,
            games: with,
        });
    }
    let st = personal_state(places);
    for (name, d) in subdirs(&places.personal) {
        if name == "synced" {
            continue;
        }
        if let Some(mut b) = book_at(&d, Shelf::Personal, &name, &reads) {
            b.retired = st.retired.contains(&name);
            out.push(b);
        }
    }
    for (name, d) in subdirs(&places.library.join(PROPOSALS)) {
        out.extend(book_at(&d, Shelf::Proposed, &name, &reads).map(|mut b| {
            b.name = name.clone();
            b
        }));
    }
    for (name, d) in subdirs(&places.library.join(ATTIC)) {
        out.extend(book_at(&d, Shelf::Attic, &name, &reads));
    }
    out
}

/// One book by name (the first one found: library, auto, personal, proposals, attic).
pub fn get(places: &Places, games: &[(String, PathBuf)], name: &str) -> anyhow::Result<Book> {
    list(places, games)
        .into_iter()
        .find(|b| b.name == name)
        .with_context(|| format!("no book « {name} » (see `rovibe skills list`)"))
}

/// Names that appear on two shelves (a personal skill and a library book with the same name): agents
/// then read only one of them.
pub fn duplicates(books: &[Book]) -> Vec<String> {
    let mut seen = BTreeMap::<&str, usize>::new();
    for b in books
        .iter()
        .filter(|b| b.shelf != Shelf::Attic && b.shelf != Shelf::Proposed)
    {
        *seen.entry(b.name.as_str()).or_default() += 1;
    }
    seen.into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(k, _)| k.to_string())
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Lending

/// Whether an employee whose `books_off` is this list reads `book`.
pub fn is_lent(book: &Book, books_off: &[String]) -> bool {
    match book.shelf {
        Shelf::Auto => true,
        Shelf::Rovibe | Shelf::Added | Shelf::Personal => {
            !book.retired && !books_off.iter().any(|b| b == &book.name)
        }
        Shelf::Proposed | Shelf::Attic => false,
    }
}

/// Takes `name` off the shelves (lent to nobody) or puts it back.
pub fn set_retired(
    places: &Places,
    games: &[(String, PathBuf)],
    name: &str,
    retired: bool,
) -> anyhow::Result<()> {
    let b = get(places, games, name)?;
    match b.shelf {
        Shelf::Rovibe | Shelf::Added => {
            let mut m = read_meta(&b.dir);
            m.retired = retired;
            write_meta(&b.dir, &m)?;
        }
        Shelf::Personal => {
            let mut st = personal_state(places);
            if retired {
                st.retired.insert(name.to_string());
            } else {
                st.retired.remove(name);
            }
            std::fs::create_dir_all(&places.library)?;
            write_atomic(
                &places.library.join(PERSONAL_STATE),
                (serde_json::to_string_pretty(&st)? + "\n").as_bytes(),
            )?;
        }
        _ => bail!("« {name} » cannot be taken off the shelves (it is not on one)"),
    }
    crate::vaultgit::commit_existing(
        &places.library,
        &if retired {
            format!("{name} taken off the shelves")
        } else {
            format!("{name} back on the shelves")
        },
    );
    Ok(())
}

/// What a session gets from the library.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Prepared {
    /// A plugin folder holding the library books a Claude Code session borrowed (`--plugin-dir`).
    pub plugin: Option<PathBuf>,
    /// Personal skills a Claude Code session must not use (`skillOverrides: off`).
    pub claude_off: Vec<String>,
    /// Books other CLIs must not use: they find every book in `~/.agents/skills`.
    pub others_off: Vec<String>,
}

fn is_ours(link: &Path, places: &Places) -> bool {
    std::fs::read_link(link)
        .is_ok_and(|t| t.starts_with(&places.library) || t.starts_with(&places.personal))
}

/// Keeps `~/.agents/skills/<book>` links to every book on the shelves (library and personal), for
/// Codex, OpenCode and Antigravity. Only RoVibe's links are changed: a folder or another link of the
/// same name is left alone. Returns the names now linked.
pub fn share(places: &Places, books: &[Book]) -> anyhow::Result<Vec<String>> {
    std::fs::create_dir_all(&places.shared)?;
    let want: BTreeMap<&str, &Path> = books
        .iter()
        .filter(|b| matches!(b.shelf, Shelf::Rovibe | Shelf::Added | Shelf::Personal) && !b.retired)
        .map(|b| (b.name.as_str(), b.dir.as_path()))
        .collect();
    if let Ok(rd) = std::fs::read_dir(&places.shared) {
        for e in rd.flatten() {
            let p = e.path();
            let n = e.file_name().to_string_lossy().into_owned();
            if p.is_symlink()
                && is_ours(&p, places)
                && want
                    .get(n.as_str())
                    .map(|d| std::fs::read_link(&p).ok().as_deref() != Some(*d))
                    .unwrap_or(true)
            {
                std::fs::remove_file(&p)?;
            }
        }
    }
    let mut linked = vec![];
    for (name, d) in want {
        let l = places.shared.join(name);
        if l.symlink_metadata().is_err() {
            std::os::unix::fs::symlink(d, &l)?;
        }
        if std::fs::read_link(&l).ok().as_deref() == Some(d) {
            linked.push(name.to_string());
        }
    }
    Ok(linked)
}

/// Prepares the books of one session: `books_off` from the employee's profile (empty: every book).
/// `dir` is the session's own folder (its plugin goes in `livres/`).
pub fn prepare_session(
    places: &Places,
    dir: &Path,
    books_off: &[String],
) -> anyhow::Result<Prepared> {
    ensure(places)?;
    let books = list(places, &[]);
    let mut p = Prepared::default();
    let plugin = dir.join("livres");
    let _ = std::fs::remove_dir_all(&plugin);
    let mut any = false;
    for b in &books {
        let lent = is_lent(b, books_off);
        match b.shelf {
            Shelf::Rovibe | Shelf::Added if lent => {
                copy_dir(&b.dir, &plugin.join("skills").join(&b.name))?;
                any = true;
            }
            Shelf::Personal if !lent => p.claude_off.push(b.name.clone()),
            _ => {}
        }
        if b.lendable() && !lent {
            p.others_off.push(b.name.clone());
        }
    }
    if any {
        std::fs::create_dir_all(plugin.join(".claude-plugin"))?;
        write_atomic(
            &plugin.join(".claude-plugin/plugin.json"),
            serde_json::to_string_pretty(&json!({
                "name": PLUGIN_NAME,
                "description": "The books this employee borrowed from RoVibe's library.",
                "version": "1.0.0",
                "author": { "name": "RoVibe" }
            }))?
            .as_bytes(),
        )?;
        p.plugin = Some(plugin);
    }
    if let Err(e) = share(places, &books) {
        eprintln!("rovibe: books not shared with other agent CLIs: {e:#}");
    }
    Ok(p)
}

/// Codex: `-c` arguments that switch off `off` (`[[skills.config]]` entries by name).
pub fn codex_args(off: &[String]) -> Vec<String> {
    if off.is_empty() {
        return vec![];
    }
    let entries: Vec<String> = off
        .iter()
        .map(|n| {
            format!(
                "{{name={},enabled=false}}",
                serde_json::Value::String(n.clone())
            )
        })
        .collect();
    vec![
        "-c".into(),
        format!("skills.config=[{}]", entries.join(",")),
    ]
}

/// OpenCode: permission rules that refuse `off`.
pub fn opencode_permissions(off: &[String]) -> Vec<serde_json::Value> {
    off.iter()
        .map(|n| json!({ "action": "skill", "resource": n, "effect": "deny" }))
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Attic

fn commit(places: &Places, msg: &str) {
    crate::vaultgit::commit_existing(&places.library, msg);
}

/// Puts a book away in the attic. RoVibe's books and auto books stay: take them off the shelves instead.
pub fn to_attic(places: &Places, name: &str) -> anyhow::Result<PathBuf> {
    check_name(name)?;
    let to = places.library.join(ATTIC).join(name);
    anyhow::ensure!(!to.exists(), "there is already a « {name} » in the attic");
    std::fs::create_dir_all(to.parent().unwrap())?;
    let lib = places.library.join(name);
    let personal = places.personal.join(name);
    if lib.join("SKILL.md").is_file() {
        anyhow::ensure!(
            read_meta(&lib).origin != "rovibe",
            "« {name} » comes with RoVibe: take it off the shelves instead"
        );
        std::fs::rename(&lib, &to)?;
    } else if personal.join("SKILL.md").is_file() && !personal.is_symlink() {
        copy_dir(&personal, &to)?;
        std::fs::remove_dir_all(&personal)?;
        let mut m = read_meta(&to);
        m.origin = "personal".into();
        write_meta(&to, &m)?;
    } else {
        bail!("no book « {name} » to put away");
    }
    let mut m = read_meta(&to);
    m.attic_since = Some(now());
    write_meta(&to, &m)?;
    commit(places, &format!("{name} put away in the attic"));
    Ok(to)
}

/// Brings a book back from the attic to where it was.
pub fn restore(places: &Places, name: &str) -> anyhow::Result<PathBuf> {
    check_name(name)?;
    let from = places.library.join(ATTIC).join(name);
    anyhow::ensure!(
        from.join("SKILL.md").is_file(),
        "no « {name} » in the attic"
    );
    let mut m = read_meta(&from);
    m.attic_since = None;
    let to = if m.origin == "personal" {
        places.personal.join(name)
    } else {
        places.library.join(name)
    };
    anyhow::ensure!(!to.exists(), "{} already exists", to.display());
    if m.origin == "personal" {
        copy_dir(&from, &to)?;
        std::fs::remove_dir_all(&from)?;
    } else {
        std::fs::rename(&from, &to)?;
        write_meta(&to, &m)?;
    }
    commit(places, &format!("{name} back from the attic"));
    Ok(to)
}

/// Deletes a book from the attic for good (git history keeps a copy of library books).
pub fn delete(places: &Places, name: &str) -> anyhow::Result<()> {
    check_name(name)?;
    let d = places.library.join(ATTIC).join(name);
    anyhow::ensure!(
        d.is_dir(),
        "« {name} » is not in the attic: put it there first"
    );
    std::fs::remove_dir_all(&d)?;
    commit(places, &format!("{name} deleted"));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Adding, proposals

fn all_names(places: &Places) -> BTreeSet<String> {
    list(places, &[])
        .into_iter()
        .filter(|b| b.shelf != Shelf::Attic)
        .map(|b| b.name)
        .collect()
}

/// Folders holding a SKILL.md under `root` (itself included), at most 4 levels down.
fn find_skills(root: &Path) -> Vec<PathBuf> {
    fn walk(d: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if d.join("SKILL.md").is_file() {
            out.push(d.to_path_buf());
            return;
        }
        if depth == 0 {
            return;
        }
        for (_, p) in subdirs(d) {
            walk(&p, depth - 1, out);
        }
    }
    let mut out = vec![];
    walk(root, 4, &mut out);
    out
}

/// Adds the skills found in `source` (a GitHub URL or a folder) to the library; `only` keeps those names.
/// Returns the names added.
pub fn add(places: &Places, source: &str, only: &[String]) -> anyhow::Result<Vec<String>> {
    ensure(places)?;
    let tmp;
    let root: PathBuf = if source.starts_with("https://") || source.starts_with("git@") {
        let git = crate::util::find_program("git").context("adding from GitHub needs git")?;
        tmp = places
            .library
            .join(RETOUCHES)
            .join(format!("clone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(tmp.parent().unwrap())?;
        let out = std::process::Command::new(git)
            .args(["clone", "-q", "--depth", "1", source])
            .arg(&tmp)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()?;
        anyhow::ensure!(
            out.status.success(),
            "git clone {source}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        tmp.clone()
    } else {
        tmp = PathBuf::new();
        crate::util::expand_tilde(source)
    };
    let result = (|| {
        anyhow::ensure!(root.is_dir(), "{} is not a folder", root.display());
        let found = find_skills(&root);
        anyhow::ensure!(!found.is_empty(), "no SKILL.md in {source}");
        let taken = all_names(places);
        let repo_license = license_file(&root);
        let mut added = vec![];
        for d in found {
            let text = std::fs::read_to_string(d.join("SKILL.md"))?;
            let name = skill_header(&text)
                .0
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| {
                    d.file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                });
            if !only.is_empty() && !only.contains(&name) {
                continue;
            }
            check_name(&name)?;
            anyhow::ensure!(!taken.contains(&name), "there is already a book « {name} »");
            let to = places.library.join(&name);
            copy_dir(&d, &to)?;
            if license_of(&to).is_none() {
                if let Some(l) = &repo_license {
                    std::fs::copy(l, to.join("LICENSE"))?;
                }
            }
            write_meta(
                &to,
                &Meta {
                    origin: "import".into(),
                    source: Some(source.to_string()),
                    license: license_of(&to),
                    added: Some(crate::memory::today()),
                    ..Meta::default()
                },
            )?;
            added.push(name);
        }
        anyhow::ensure!(
            !added.is_empty(),
            "none of {} found in {source}",
            only.join(", ")
        );
        commit(
            places,
            &format!("Added from {source}: {}", added.join(", ")),
        );
        Ok(added)
    })();
    if !tmp.as_os_str().is_empty() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    result
}

fn license_file(d: &Path) -> Option<PathBuf> {
    std::fs::read_dir(d)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            let n = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_uppercase();
            p.is_file() && (n.starts_with("LICENSE") || n.starts_with("LICENCE"))
        })
}

/// Where an employee writes a new book for the user to read (`.propositions/<name>/`).
pub fn proposal_dir(places: &Places, name: &str) -> anyhow::Result<PathBuf> {
    check_name(name)?;
    Ok(places.library.join(PROPOSALS).join(name))
}

/// Files a proposal: copies `from` (a folder with SKILL.md) to the proposals.
pub fn propose(places: &Places, from: &Path, by: Option<&str>) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(from.join("SKILL.md"))
        .with_context(|| format!("no SKILL.md in {}", from.display()))?;
    let name = skill_header(&text)
        .0
        .filter(|n| !n.is_empty())
        .with_context(|| "SKILL.md needs a `name:` in its front matter")?;
    let to = proposal_dir(places, &name)?;
    anyhow::ensure!(!to.exists(), "a proposal « {name} » is already waiting");
    copy_dir(from, &to)?;
    write_meta(
        &to,
        &Meta {
            origin: "employee".into(),
            by: by.map(String::from),
            added: Some(crate::memory::today()),
            ..Meta::default()
        },
    )?;
    commit(
        places,
        &format!(
            "{name} proposed{}",
            by.map(|b| format!(" by {b}")).unwrap_or_default()
        ),
    );
    Ok(name)
}

/// Puts a proposal on the shelves.
pub fn accept_proposal(places: &Places, name: &str) -> anyhow::Result<PathBuf> {
    let from = proposal_dir(places, name)?;
    anyhow::ensure!(from.join("SKILL.md").is_file(), "no proposal « {name} »");
    let problems: Vec<Check> = check(&from, name).into_iter().filter(|c| !c.ok).collect();
    anyhow::ensure!(
        problems.is_empty(),
        "« {name} » is not ready: {}",
        problems
            .iter()
            .map(|c| c.detail.clone())
            .collect::<Vec<_>>()
            .join("; ")
    );
    let to = places.library.join(name);
    anyhow::ensure!(!to.exists(), "there is already a book « {name} »");
    std::fs::rename(&from, &to)?;
    commit(places, &format!("{name} accepted into the library"));
    Ok(to)
}

pub fn reject_proposal(places: &Places, name: &str) -> anyhow::Result<()> {
    let d = proposal_dir(places, name)?;
    anyhow::ensure!(d.is_dir(), "no proposal « {name} »");
    std::fs::remove_dir_all(&d)?;
    commit(places, &format!("{name} proposal refused"));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Checks

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Check {
    /// `format`, `name`, `description`, `secrets`, `size`.
    pub id: &'static str,
    pub ok: bool,
    pub detail: String,
}

const SECRET_MARKS: &[&str] = &[
    "-----BEGIN",
    "ghp_",
    "github_pat_",
    "sk-ant-",
    "xoxb-",
    "AKIA",
    "AIza",
];

/// What RoVibe checks before a book goes on the shelves.
pub fn check(dir: &Path, name: &str) -> Vec<Check> {
    let text = std::fs::read_to_string(dir.join("SKILL.md")).unwrap_or_default();
    let (n, d) = skill_header(&text);
    let mut out = vec![Check {
        id: "format",
        ok: text.starts_with("---") && n.is_some(),
        detail: "SKILL.md starts with a front matter that has name and description".into(),
    }];
    out.push(Check {
        id: "name",
        ok: n.as_deref() == Some(name),
        detail: format!(
            "its name is « {name} » (found « {} »)",
            n.unwrap_or_default()
        ),
    });
    out.push(Check {
        id: "description",
        ok: !d.is_empty() && d.chars().count() <= DESCRIPTION_MAX,
        detail: format!(
            "description of 1 to {DESCRIPTION_MAX} characters ({})",
            d.chars().count()
        ),
    });
    let mut secret = None;
    let mut size = 0u64;
    for (rel, p) in files_of(dir) {
        let bytes = std::fs::read(&p).unwrap_or_default();
        size += bytes.len() as u64;
        let t = String::from_utf8_lossy(&bytes);
        if SECRET_MARKS.iter().any(|m| t.contains(m)) {
            secret = Some(rel);
        }
    }
    out.push(Check {
        id: "secrets",
        ok: secret.is_none(),
        detail: match secret {
            Some(f) => format!("{f} looks like it holds a key or a password"),
            None => "no key or password".into(),
        },
    });
    out.push(Check {
        id: "size",
        ok: size <= 5_000_000,
        detail: format!("{} kB in all (5 MB at most)", size / 1000),
    });
    out
}

// ---------------------------------------------------------------------------------------------
// Retouches

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Retouch {
    pub id: String,
    pub book: String,
    /// Employee slug.
    pub employee: String,
    pub ask: String,
    pub created: i64,
    /// The copy the employee edits.
    #[serde(skip_deserializing)]
    pub draft: PathBuf,
}

fn retouch_dir(places: &Places, id: &str) -> anyhow::Result<PathBuf> {
    check_name(id)?;
    Ok(places.library.join(RETOUCHES).join(id))
}

/// The folder a retouch changes when accepted.
fn retouch_target(places: &Places, book: &str) -> anyhow::Result<PathBuf> {
    for d in [
        places.library.join(book),
        places.personal.join(book),
        places.library.join(PROPOSALS).join(book),
    ] {
        if d.join("SKILL.md").is_file() {
            return Ok(d);
        }
    }
    bail!("« {book} » cannot be retouched here (auto books follow RoVibe)")
}

/// Starts a retouch: a copy of the book for `employee` to edit. Returns it, with the copy's path.
pub fn start_retouch(
    places: &Places,
    book: &str,
    employee: &str,
    ask: &str,
) -> anyhow::Result<Retouch> {
    anyhow::ensure!(!ask.trim().is_empty(), "say what to change");
    let target = retouch_target(places, book)?;
    let id = format!("{book}-{}", crate::util::stamp(now()));
    let d = retouch_dir(places, &id)?;
    anyhow::ensure!(!d.exists(), "a retouch {id} already exists");
    copy_dir(&target, &d.join("livre"))?;
    let r = Retouch {
        id,
        book: book.to_string(),
        employee: employee.to_string(),
        ask: ask.trim().to_string(),
        created: now(),
        draft: d.join("livre"),
    };
    write_atomic(
        &d.join("retouche.json"),
        (serde_json::to_string_pretty(&r)? + "\n").as_bytes(),
    )?;
    Ok(r)
}

/// The mission given to the employee who retouches a book.
pub fn retouch_task(r: &Retouch) -> String {
    format!(
        "Retouch the agent skill « {book} » from RoVibe's library. Work ONLY in this copy: {draft} \
         (SKILL.md and its files; the original is not yours to change). What the user wants:\n\n{ask}\n\n\
         Keep the front matter (`name: {book}` and a `description` of at most 1024 characters that says \
         when to use the skill). Keep it short and precise: agents read it whole. Do not add keys or \
         passwords. When you are done, say in two or three sentences what you changed: the user reads \
         the changes and accepts or refuses them in RoVibe's library.",
        book = r.book,
        draft = r.draft.display(),
        ask = r.ask
    )
}

/// Retouches waiting for the user.
pub fn retouches(places: &Places) -> Vec<Retouch> {
    let mut out: Vec<Retouch> = subdirs(&places.library.join(RETOUCHES))
        .into_iter()
        .filter_map(|(_, d)| {
            let mut r: Retouch =
                serde_json::from_str(&std::fs::read_to_string(d.join("retouche.json")).ok()?)
                    .ok()?;
            r.draft = d.join("livre");
            Some(r)
        })
        .collect();
    out.sort_by_key(|r| -r.created);
    out
}

pub fn retouch(places: &Places, id: &str) -> anyhow::Result<Retouch> {
    retouches(places)
        .into_iter()
        .find(|r| r.id == id)
        .with_context(|| format!("no retouch « {id} »"))
}

/// One changed line of a retouch.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DiffLine {
    /// `+`, `-`, ` ` (context) or `@` (a file or hunk header).
    pub kind: char,
    pub text: String,
}

/// What the retouch changes, file by file (unified diff lines, 2 lines of context).
pub fn retouch_diff(places: &Places, r: &Retouch) -> anyhow::Result<Vec<DiffLine>> {
    let target = retouch_target(places, &r.book)?;
    let before: BTreeMap<String, PathBuf> = files_of(&target).into_iter().collect();
    let after: BTreeMap<String, PathBuf> = files_of(&r.draft).into_iter().collect();
    let names: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    let mut out = vec![];
    for n in names {
        let a = before
            .get(n)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        let b = after
            .get(n)
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        if a == b {
            continue;
        }
        let what = match (before.contains_key(n), after.contains_key(n)) {
            (false, _) => "new",
            (_, false) => "deleted",
            _ => "changed",
        };
        out.push(DiffLine {
            kind: '@',
            text: format!("{n} ({what})"),
        });
        out.extend(line_diff(&a, &b, 2));
    }
    Ok(out)
}

/// A small line diff (LCS), with `ctx` lines of context around changes.
pub fn line_diff(a: &str, b: &str, ctx: usize) -> Vec<DiffLine> {
    let a: Vec<&str> = a.lines().collect();
    let b: Vec<&str> = b.lines().collect();
    let (n, m) = (a.len(), b.len());
    // Long files: compare without the shared head and tail first.
    let mut pre = 0;
    while pre < n && pre < m && a[pre] == b[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf < n - pre && suf < m - pre && a[n - 1 - suf] == b[m - 1 - suf] {
        suf += 1;
    }
    let (a2, b2) = (&a[pre..n - suf], &b[pre..m - suf]);
    let mut ops: Vec<(char, &str)> = a[..pre].iter().map(|l| (' ', *l)).collect();
    if a2.len() * b2.len() > 4_000_000 {
        ops.extend(a2.iter().map(|l| ('-', *l)));
        ops.extend(b2.iter().map(|l| ('+', *l)));
    } else {
        let mut t = vec![vec![0u32; b2.len() + 1]; a2.len() + 1];
        for i in (0..a2.len()).rev() {
            for j in (0..b2.len()).rev() {
                t[i][j] = if a2[i] == b2[j] {
                    t[i + 1][j + 1] + 1
                } else {
                    t[i + 1][j].max(t[i][j + 1])
                };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < a2.len() || j < b2.len() {
            if i < a2.len() && j < b2.len() && a2[i] == b2[j] {
                ops.push((' ', a2[i]));
                i += 1;
                j += 1;
            } else if j < b2.len() && (i == a2.len() || t[i][j + 1] > t[i + 1][j]) {
                ops.push(('+', b2[j]));
                j += 1;
            } else {
                ops.push(('-', a2[i]));
                i += 1;
            }
        }
    }
    ops.extend(a[n - suf..].iter().map(|l| (' ', *l)));
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, o)| o.0 != ' ')
        .map(|(i, _)| i)
        .collect();
    let keep = |i: usize| changed.iter().any(|&c| c.abs_diff(i) <= ctx);
    let mut out = vec![];
    let mut gap = false;
    for (i, (k, l)) in ops.iter().enumerate() {
        if keep(i) {
            if gap && !out.is_empty() {
                out.push(DiffLine {
                    kind: '@',
                    text: "…".into(),
                });
            }
            gap = false;
            out.push(DiffLine {
                kind: *k,
                text: l.to_string(),
            });
        } else {
            gap = true;
        }
    }
    out
}

/// Accepts a retouch: checks the copy, then puts it in place of the book (the library's history, or
/// `.anciennes-versions/` for the user's own books, keeps the previous version).
pub fn accept_retouch(places: &Places, id: &str) -> anyhow::Result<Vec<Check>> {
    let r = retouch(places, id)?;
    let checks = check(&r.draft, &r.book);
    let bad: Vec<&Check> = checks.iter().filter(|c| !c.ok).collect();
    anyhow::ensure!(
        bad.is_empty(),
        "the retouch is not ready: {}",
        bad.iter()
            .map(|c| c.detail.clone())
            .collect::<Vec<_>>()
            .join("; ")
    );
    let target = retouch_target(places, &r.book)?;
    if target.starts_with(&places.personal) {
        let keep = places
            .library
            .join(OLD_VERSIONS)
            .join(&r.book)
            .join(crate::util::stamp(now()));
        copy_dir(&target, &keep)?;
    }
    replace_files(&target, &r.draft)?;
    std::fs::remove_dir_all(retouch_dir(places, id)?)?;
    let first = r.ask.lines().next().unwrap_or_default();
    commit(
        places,
        &format!("{}: retouched by {} ({first})", r.book, r.employee),
    );
    Ok(checks)
}

pub fn reject_retouch(places: &Places, id: &str) -> anyhow::Result<()> {
    let d = retouch_dir(places, id)?;
    anyhow::ensure!(d.is_dir(), "no retouch « {id} »");
    std::fs::remove_dir_all(&d)?;
    Ok(())
}

/// Gives a retouch to `employee` as a mission on game `g`: a fresh session that may write in the copy.
/// The copy is dropped when the session cannot start.
#[allow(clippy::too_many_arguments)]
pub fn launch_retouch(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    paths: &Paths,
    g: &crate::games::Game,
    employee: &str,
    book: &str,
    ask: &str,
    rovibe: &Path,
) -> anyhow::Result<(Retouch, crate::agents::Agent)> {
    let places = Places::new(paths);
    ensure(&places)?;
    let r = start_retouch(&places, book, employee, ask)?;
    let o = crate::agents::StartOptions {
        task: retouch_task(&r),
        employee: Some(employee.to_string()),
        extra_dirs: vec![r.draft.clone()],
        ..Default::default()
    };
    match crate::agents::start(conn, cfg, paths, g, &o, rovibe) {
        Ok(a) => Ok((r, a)),
        Err(e) => {
            let _ = reject_retouch(&places, &r.id);
            Err(e)
        }
    }
}

/// Asks `employee` to write a new book `name` (a mission): it lands on the « waiting for you » shelf.
#[allow(clippy::too_many_arguments)]
pub fn launch_writing(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
    paths: &Paths,
    g: &crate::games::Game,
    employee: &str,
    name: &str,
    need: &str,
    rovibe: &Path,
) -> anyhow::Result<(PathBuf, crate::agents::Agent)> {
    anyhow::ensure!(!need.trim().is_empty(), "say what the book is for");
    let places = Places::new(paths);
    ensure(&places)?;
    anyhow::ensure!(
        !all_names(&places).contains(name),
        "there is already a book « {name} »"
    );
    let d = proposal_dir(&places, name)?;
    anyhow::ensure!(!d.exists(), "a proposal « {name} » is already waiting");
    std::fs::create_dir_all(&d)?;
    let who = crate::config::Config::environment(cfg, &g.environment)
        .and_then(|env| crate::team::current(env, employee).ok())
        .map(|e| e.profile.name)
        .unwrap_or_else(|| employee.to_string());
    write_meta(
        &d,
        &Meta {
            origin: "employee".into(),
            by: Some(who),
            added: Some(crate::memory::today()),
            ..Meta::default()
        },
    )?;
    let task = format!(
        "Write a new agent skill named « {name} » for RoVibe's library, in this folder: {dir}\n\n\
         What the user needs:\n{need}\n\n\
         Write {dir}/SKILL.md with a front matter (`name: {name}` and a `description` of at most 1024 \
         characters saying what it does and when to use it), then the rules, short and precise: agents read \
         it whole. Put long reference material in other .md files next to it and say in SKILL.md when to \
         read them. No keys or passwords. When you are done, say in two or three sentences what the book \
         teaches: the user reads it and puts it on the shelves, or not.",
        dir = d.display(),
        need = need.trim()
    );
    let o = crate::agents::StartOptions {
        task,
        employee: Some(employee.to_string()),
        extra_dirs: vec![d.clone()],
        ..Default::default()
    };
    match crate::agents::start(conn, cfg, paths, g, &o, rovibe) {
        Ok(a) => Ok((d, a)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&d);
            Err(e)
        }
    }
}

/// Every game's slug and code folder (where the auto books are).
pub fn game_folders(
    conn: &rusqlite::Connection,
    cfg: &crate::config::Config,
) -> Vec<(String, PathBuf)> {
    crate::games::list(conn, None)
        .unwrap_or_default()
        .iter()
        .filter_map(|g| {
            Some((
                g.slug.clone(),
                crate::games::folders(cfg, g).remove("code")?,
            ))
        })
        .collect()
}

/// The changes made to a book (newest first).
pub fn history(
    places: &Places,
    name: &str,
    limit: usize,
) -> anyhow::Result<Vec<crate::vaultgit::Change>> {
    crate::vaultgit::log(&places.library, Some(name), limit)
}

/// Undoes one change of the library's history.
pub fn undo(places: &Places, id: &str) -> anyhow::Result<String> {
    crate::vaultgit::undo(&places.library, id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(root: &Path) -> Places {
        Places {
            library: root.join("lib"),
            personal: root.join("claude/skills"),
            shared: root.join("agents/skills"),
        }
    }

    fn skill(dir: &Path, name: &str, desc: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: >\n  {desc}\n  on two lines.\n---\n\n# {name}\n\nRules.\n"),
        )
        .unwrap();
    }

    #[test]
    fn reads_front_matter() {
        let (n, d) = skill_header("---\nname: a-b\ndescription: \"Quoted: yes\"\n---\nbody");
        assert_eq!((n.as_deref(), d.as_str()), (Some("a-b"), "Quoted: yes"));
        let (n, d) = skill_header("---\nname: x\ndescription: >\n  one\n  two\nother: 1\n---\n");
        assert_eq!((n.as_deref(), d.as_str()), (Some("x"), "one two"));
        assert_eq!(skill_header("no front matter").0, None);
    }

    #[test]
    fn withdrawn_books_leave_the_library() {
        let t = tempfile::tempdir().unwrap();
        let p = places(t.path());
        ensure(&p).unwrap();
        // An older RoVibe wrote it (and the user may have retouched it).
        let old = p.library.join("building-3d-objects");
        skill(&old, "building-3d-objects", "Props from parts");
        write_meta(
            &old,
            &Meta {
                origin: "rovibe".into(),
                ..Default::default()
            },
        )
        .unwrap();
        // A book of the user's with that name is theirs: left alone.
        let theirs = p.library.join(ATTIC).join("building-3d-objects");
        skill(&theirs, "building-3d-objects", "Mine");
        ensure(&p).unwrap();
        assert!(!old.exists());
        assert!(theirs.join("SKILL.md").is_file());
        assert!(
            list(&p, &[])
                .iter()
                .all(|b| b.shelf != Shelf::Rovibe || b.name != "building-3d-objects")
        );
    }

    #[test]
    fn shelves_lending_and_sessions() {
        let t = tempfile::tempdir().unwrap();
        let p = places(t.path());
        ensure(&p).unwrap();
        skill(
            &p.personal.join("sfx-generation"),
            "sfx-generation",
            "Sound effects",
        );
        skill(&p.personal.join("synced/docx"), "docx", "Word");
        let code = t.path().join("game/code");
        skill(&code.join(".claude/skills/luau-rojo"), "luau-rojo", "Luau");
        let books = list(&p, &[("boats".into(), code.clone())]);
        let shelf = |n: &str| books.iter().find(|b| b.name == n).map(|b| b.shelf);
        assert_eq!(shelf("building-maps"), Some(Shelf::Rovibe));
        assert_eq!(shelf("sfx-generation"), Some(Shelf::Personal));
        assert_eq!(
            shelf("docx"),
            None,
            "claude.ai's synced copies are not shown"
        );
        let luau = books.iter().find(|b| b.name == "luau-rojo").unwrap();
        assert_eq!(
            (luau.shelf, luau.games.clone()),
            (Shelf::Auto, vec!["boats".to_string()])
        );
        let vfx = books
            .iter()
            .find(|b| b.name == "roblox-vfx-animation")
            .unwrap();
        assert!(vfx.scripts && !vfx.retouched && vfx.license.as_deref() == Some("MIT"));
        assert!(p.library.join("blender-core/LICENSE").is_file());

        // Every book is lent unless taken back; a session gets a plugin with its books.
        let off = vec!["building-maps".to_string(), "sfx-generation".to_string()];
        let s = prepare_session(&p, &t.path().join("agent1"), &off).unwrap();
        let plugin = s.plugin.unwrap();
        assert!(plugin.join("skills/blender-core/SKILL.md").is_file());
        assert!(!plugin.join("skills/building-maps").exists());
        assert!(plugin.join(".claude-plugin/plugin.json").is_file());
        assert_eq!(s.claude_off, vec!["sfx-generation".to_string()]);
        assert!(s.others_off.contains(&"building-maps".to_string()));
        // Other CLIs find every book in ~/.agents/skills.
        assert!(p.shared.join("building-maps/SKILL.md").is_file());
        assert!(p.shared.join("sfx-generation/SKILL.md").is_file());
        assert_eq!(
            codex_args(&["a".into()]),
            vec!["-c", "skills.config=[{name=\"a\",enabled=false}]"]
        );

        // Off the shelves: lent to nobody, no longer shared.
        set_retired(&p, &[], "building-maps", true).unwrap();
        let s = prepare_session(&p, &t.path().join("agent2"), &[]).unwrap();
        assert!(!s.plugin.unwrap().join("skills/building-maps").exists());
        assert!(!p.shared.join("building-maps").exists());
        set_retired(&p, &[], "sfx-generation", true).unwrap();
        assert!(get(&p, &[], "sfx-generation").unwrap().retired);
        // A folder of the user's in the shared place is never touched.
        skill(&p.shared.join("mine"), "mine", "Mine");
        share(&p, &list(&p, &[])).unwrap();
        assert!(p.shared.join("mine/SKILL.md").is_file());
    }

    #[test]
    fn retouch_accept_and_history() {
        let t = tempfile::tempdir().unwrap();
        let p = places(t.path());
        ensure(&p).unwrap();
        let r = start_retouch(&p, "building-maps", "nova", "Add a rule about lobbies").unwrap();
        assert!(retouch_task(&r).contains(&r.draft.display().to_string()));
        let f = r.draft.join("SKILL.md");
        let text = std::fs::read_to_string(&f).unwrap();
        std::fs::write(
            &f,
            text.replace(
                "# Building Maps in Roblox",
                "# Building Maps in Roblox\n\nLobbies: 40 studs wide.",
            ),
        )
        .unwrap();
        let d = retouch_diff(&p, &r).unwrap();
        assert!(
            d.iter()
                .any(|l| l.kind == '+' && l.text.contains("40 studs")),
            "{d:?}"
        );
        accept_retouch(&p, &r.id).unwrap();
        let b = get(&p, &[], "building-maps").unwrap();
        assert!(b.retouched && !b.new_edition);
        assert!(retouches(&p).is_empty());
        // A new RoVibe build keeps the user's version.
        ensure(&p).unwrap();
        assert!(
            std::fs::read_to_string(p.library.join("building-maps/SKILL.md"))
                .unwrap()
                .contains("40 studs")
        );
        if crate::util::find_program("git").is_some() {
            assert!(!history(&p, "building-maps", 5).unwrap().is_empty());
        }
        take_new_edition(&p, "building-maps").unwrap();
        assert!(!get(&p, &[], "building-maps").unwrap().retouched);

        // A bad copy is refused.
        let r = start_retouch(&p, "blender-core", "nova", "x").unwrap();
        std::fs::write(r.draft.join("SKILL.md"), "no front matter").unwrap();
        assert!(accept_retouch(&p, &r.id).is_err());
        reject_retouch(&p, &r.id).unwrap();
    }

    #[test]
    fn personal_retouch_keeps_the_old_version() {
        let t = tempfile::tempdir().unwrap();
        let p = places(t.path());
        ensure(&p).unwrap();
        skill(&p.personal.join("imagegen"), "imagegen", "Image prompts");
        let r = start_retouch(&p, "imagegen", "mira", "shorter").unwrap();
        std::fs::write(
            r.draft.join("SKILL.md"),
            "---\nname: imagegen\ndescription: Short.\n---\nx\n",
        )
        .unwrap();
        accept_retouch(&p, &r.id).unwrap();
        assert!(
            std::fs::read_to_string(p.personal.join("imagegen/SKILL.md"))
                .unwrap()
                .contains("Short.")
        );
        assert!(p.library.join(OLD_VERSIONS).join("imagegen").is_dir());
    }

    #[test]
    fn attic_proposals_and_adding() {
        let t = tempfile::tempdir().unwrap();
        let p = places(t.path());
        ensure(&p).unwrap();
        assert!(to_attic(&p, "blender-core").is_err(), "RoVibe's books stay");
        // A personal book goes to the attic and comes back where it was.
        skill(&p.personal.join("travail"), "travail", "How to work");
        to_attic(&p, "travail").unwrap();
        assert!(!p.personal.join("travail").exists());
        assert_eq!(get(&p, &[], "travail").unwrap().shelf, Shelf::Attic);
        restore(&p, "travail").unwrap();
        assert!(p.personal.join("travail/SKILL.md").is_file());

        // A proposal goes on the shelves.
        let src = t.path().join("draft");
        skill(&src, "checklist-publication", "Before publishing");
        propose(&p, &src, Some("Nova")).unwrap();
        assert_eq!(
            get(&p, &[], "checklist-publication").unwrap().shelf,
            Shelf::Proposed
        );
        accept_proposal(&p, "checklist-publication").unwrap();
        let b = get(&p, &[], "checklist-publication").unwrap();
        assert_eq!((b.shelf, b.by.as_deref()), (Shelf::Added, Some("Nova")));

        // Adding from a folder with a licence at its root.
        let repo = t.path().join("repo");
        skill(&repo.join("skills/one"), "one", "One");
        skill(&repo.join("skills/two"), "two", "Two");
        std::fs::write(repo.join("LICENSE"), "MIT License\n\nCopyright").unwrap();
        let added = add(&p, repo.to_str().unwrap(), &["two".into()]).unwrap();
        assert_eq!(added, vec!["two".to_string()]);
        let two = get(&p, &[], "two").unwrap();
        assert_eq!(
            (two.shelf, two.license.as_deref()),
            (Shelf::Added, Some("MIT"))
        );
        assert!(
            add(&p, repo.to_str().unwrap(), &["two".into()]).is_err(),
            "no second « two »"
        );
        to_attic(&p, "two").unwrap();
        delete(&p, "two").unwrap();
        assert!(get(&p, &[], "two").is_err());
    }

    #[test]
    fn diff_is_small() {
        let d = line_diff("a\nb\nc\nd\ne\nf\ng\n", "a\nb\nc\nX\ne\nf\ng\n", 1);
        let s: Vec<String> = d.iter().map(|l| format!("{}{}", l.kind, l.text)).collect();
        assert_eq!(s, vec![" c", "-d", "+X", " e"]);
    }

    #[test]
    fn records_reads() {
        let t = tempfile::tempdir().unwrap();
        let p = places(t.path());
        ensure(&p).unwrap();
        record_read(&p, "rovibe-skills:building-maps", "Nova").unwrap();
        record_read(&p, "building-maps", "Mira").unwrap();
        let b = get(&p, &[], "building-maps").unwrap();
        assert_eq!((b.reads, b.last_reader.as_deref()), (2, Some("Mira")));
    }
}

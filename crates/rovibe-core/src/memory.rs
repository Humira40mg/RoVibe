//! Game memory (plan §6.6): a Markdown vault per environment, Obsidian-compatible, indexed in SQLite.
//!
//! The vault (`<environment root>/_memory/` by default) holds one folder per game plus `_shared/`, one
//! note per system, module, asset set, decision or lesson, with YAML front matter and `[[wikilinks]]`.
//! The notes are the source of truth: the index (`memory_note`, `memory_fts`, `memory_link`) is
//! refreshed from file times on every call and can be rebuilt at any moment.
//!
//! Nothing here deletes a note: `remove` moves it to `.rovibe-history/` inside the vault, where every
//! replaced version is kept too (Obsidian hides folders starting with a dot).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::config::{Config, Environment};
use crate::util::now;

/// Kinds of notes. `index` notes are maintained by RoVibe (game index, module list).
pub const KINDS: [&str; 14] = [
    "system",
    "module",
    "asset-set",
    "decision",
    "lesson",
    "update",
    "index",
    "note",
    // An employee's files (team.rs) and the user's preferences.
    "profile",
    "playbook",
    "report",
    "mission",
    "relay",
    "preference",
];

/// `status` of a note that a newer one replaced (`memory_write` with `replaces`): kept for history,
/// left out of searches, briefings and recalls.
pub const OUTDATED: &str = "outdated";

/// Folder of notes that belong to no game.
pub const SHARED: &str = "_shared";

/// Where replaced and removed notes go, inside the vault.
pub const HISTORY: &str = ".rovibe-history";

const AUTO_BEGIN: &str =
    "<!-- rovibe:index:begin (kept up to date by RoVibe, edits inside are replaced) -->";
const AUTO_END: &str = "<!-- rovibe:index:end -->";

// ---------------------------------------------------------------------------------------------
// Front matter (the YAML subset Obsidian properties use: scalars and lists)

#[derive(Debug, Clone, PartialEq)]
pub enum FmValue {
    Scalar(String),
    List(Vec<String>),
    /// Anything else (nested maps, multi-line strings), kept verbatim.
    Raw(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrontMatter {
    pub entries: Vec<(String, FmValue)>,
}

fn unquote(s: &str) -> String {
    let s = s.trim();
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        let inner = &s[1..s.len() - 1];
        if s.starts_with('"') {
            return inner.replace("\\\"", "\"").replace("\\\\", "\\");
        }
        return inner.replace("''", "'");
    }
    s.to_string()
}

fn quote(s: &str) -> String {
    let needs = s.is_empty()
        || s.starts_with([
            ' ', '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"',
            '%', '@', '`',
        ])
        || s.ends_with(' ')
        || s.contains(": ")
        || s.contains(" #")
        || s.contains(['[', ']', '{', '}', ','])
        || matches!(s, "true" | "false" | "null" | "yes" | "no" | "~");
    if needs {
        format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
    } else {
        s.to_string()
    }
}

fn split_inline_list(s: &str) -> Vec<String> {
    let inner = s.trim().trim_start_matches('[').trim_end_matches(']');
    let mut out = vec![];
    let mut cur = String::new();
    let mut q: Option<char> = None;
    for c in inner.chars() {
        match (q, c) {
            (None, '"' | '\'') => {
                q = Some(c);
                cur.push(c);
            }
            (Some(x), _) if c == x => {
                q = None;
                cur.push(c);
            }
            (None, ',') => {
                out.push(unquote(&cur));
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(unquote(&cur));
    }
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

impl FrontMatter {
    pub fn get(&self, key: &str) -> Option<&FmValue> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    pub fn scalar(&self, key: &str) -> Option<String> {
        match self.get(key)? {
            FmValue::Scalar(s) => Some(s.clone()).filter(|s| !s.is_empty()),
            FmValue::List(l) => l.first().cloned(),
            FmValue::Raw(_) => None,
        }
    }

    /// A list, also from a scalar (`tags: shop` or `tags: shop, ui`).
    pub fn list(&self, key: &str) -> Vec<String> {
        match self.get(key) {
            Some(FmValue::List(l)) => l.clone(),
            Some(FmValue::Scalar(s)) if !s.is_empty() => s
                .split(',')
                .map(|x| x.trim().trim_start_matches('#').to_string())
                .filter(|x| !x.is_empty())
                .collect(),
            _ => vec![],
        }
    }

    pub fn set(&mut self, key: &str, v: FmValue) {
        match self.entries.iter_mut().find(|(k, _)| k == key) {
            Some(e) => e.1 = v,
            None => self.entries.push((key.to_string(), v)),
        }
    }

    pub fn remove(&mut self, key: &str) {
        self.entries.retain(|(k, _)| k != key);
    }

    pub fn parse(text: &str) -> FrontMatter {
        let mut fm = FrontMatter::default();
        let lines: Vec<&str> = text.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i];
            let Some((k, v)) = line.split_once(':').filter(|(k, _)| {
                !k.is_empty() && !k.starts_with([' ', '\t', '-', '#']) && !k.contains(' ')
            }) else {
                i += 1;
                continue;
            };
            let v = v.trim();
            // Lines that belong to this key (indented or list items).
            let mut j = i + 1;
            while j < lines.len()
                && (lines[j].starts_with([' ', '\t']) || lines[j].trim_start().starts_with("- "))
                && !lines[j].trim().is_empty()
            {
                j += 1;
            }
            let block = &lines[i + 1..j];
            let value = if v.is_empty() && !block.is_empty() {
                if block.iter().all(|l| l.trim_start().starts_with("- ")) {
                    FmValue::List(
                        block
                            .iter()
                            .map(|l| unquote(l.trim_start().trim_start_matches("- ")))
                            .collect(),
                    )
                } else {
                    FmValue::Raw(block.join("\n"))
                }
            } else if v.starts_with('[') && v.ends_with(']') {
                FmValue::List(split_inline_list(v))
            } else if !block.is_empty() {
                FmValue::Raw(format!("{v}\n{}", block.join("\n")))
            } else {
                FmValue::Scalar(unquote(v))
            };
            fm.entries.push((k.to_string(), value));
            i = j;
        }
        fm
    }

    pub fn render(&self) -> String {
        let mut s = String::new();
        for (k, v) in &self.entries {
            match v {
                FmValue::Scalar(x) => s.push_str(&format!("{k}: {}\n", quote(x))),
                FmValue::List(l) if l.is_empty() => s.push_str(&format!("{k}: []\n")),
                FmValue::List(l) => {
                    s.push_str(&format!("{k}:\n"));
                    for x in l {
                        s.push_str(&format!("  - {}\n", quote(x)));
                    }
                }
                FmValue::Raw(r) => {
                    let mut it = r.lines();
                    let first = it.next().unwrap_or("");
                    if first.starts_with([' ', '\t']) || first.trim_start().starts_with("- ") {
                        s.push_str(&format!("{k}:\n{r}\n"));
                    } else {
                        s.push_str(&format!("{k}: {r}\n"));
                    }
                }
            }
        }
        s
    }
}

/// Splits a note into its front matter and body.
pub fn split_note(text: &str) -> (FrontMatter, String) {
    let t = text.strip_prefix('\u{feff}').unwrap_or(text);
    if let Some(rest) = t
        .strip_prefix("---\n")
        .or_else(|| t.strip_prefix("---\r\n"))
    {
        let mut offset = 0;
        for line in rest.split_inclusive('\n') {
            if line.trim_end() == "---" {
                let fm = FrontMatter::parse(&rest[..offset]);
                let body = rest[offset + line.len()..].to_string();
                return (fm, body.trim_start_matches(['\n', '\r']).to_string());
            }
            offset += line.len();
        }
    }
    (FrontMatter::default(), t.to_string())
}

pub fn join_note(fm: &FrontMatter, body: &str) -> String {
    if fm.entries.is_empty() {
        return body.to_string();
    }
    format!(
        "---\n{}---\n\n{}",
        fm.render(),
        body.trim_start_matches('\n')
    )
}

// ---------------------------------------------------------------------------------------------
// Links

/// `[[target]]`, `[[target|alias]]`, `[[target#heading]]`, `![[embed]]` → targets, outside code.
pub fn wikilinks(body: &str) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    let mut in_fence = false;
    for line in body.lines() {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        // Drop inline code spans.
        let mut clean = String::new();
        let mut code = false;
        for c in line.chars() {
            if c == '`' {
                code = !code;
            } else if !code {
                clean.push(c);
            }
        }
        let mut rest = clean.as_str();
        while let Some(start) = rest.find("[[") {
            let after = &rest[start + 2..];
            let Some(end) = after.find("]]") else { break };
            let inner = &after[..end];
            let target = inner
                .split('|')
                .next()
                .unwrap_or("")
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_end_matches(".md")
                .to_string();
            if !target.is_empty() && !out.contains(&target) {
                out.push(target);
            }
            rest = &after[end + 2..];
        }
    }
    out
}

/// A link that resolves to `path` from anywhere in the vault, shown as its title.
pub fn link_to(path: &str) -> String {
    let title = path.rsplit('/').next().unwrap_or(path);
    if title == path {
        format!("[[{path}]]")
    } else {
        format!("[[{path}|{title}]]")
    }
}

/// Resolves a link target the way Obsidian does: a path (exact, then as a suffix), else a title
/// (unique, else in the source's folder, else in its top folder, else the shortest path).
pub fn resolve_target<'a>(
    target: &str,
    from: Option<&str>,
    notes: &'a [(i64, String, String)],
) -> Option<&'a (i64, String, String)> {
    let t = target
        .trim()
        .trim_end_matches(".md")
        .trim_start_matches('/');
    let tl = t.to_lowercase();
    if t.contains('/') {
        return notes.iter().find(|n| n.1.to_lowercase() == tl).or_else(|| {
            notes
                .iter()
                .filter(|n| n.1.to_lowercase().ends_with(&format!("/{tl}")))
                .min_by_key(|n| n.1.len())
        });
    }
    let cands: Vec<_> = notes.iter().filter(|n| n.2.to_lowercase() == tl).collect();
    match cands.len() {
        0 => None,
        1 => Some(cands[0]),
        _ => {
            let dir = |p: &str| {
                p.rsplit_once('/')
                    .map(|(d, _)| d.to_string())
                    .unwrap_or_default()
            };
            let top = |p: &str| p.split('/').next().unwrap_or("").to_string();
            if let Some(f) = from {
                if let Some(c) = cands.iter().find(|n| dir(&n.1) == dir(f)) {
                    return Some(c);
                }
                if let Some(c) = cands.iter().find(|n| top(&n.1) == top(f)) {
                    return Some(c);
                }
            }
            cands.into_iter().min_by_key(|n| (n.1.len(), n.1.clone()))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Vault and index

/// The vault of an environment.
pub fn vault(env: &Environment) -> PathBuf {
    env.memory_root()
}

/// The environment to use: the game's, else the active one.
pub fn environment<'a>(cfg: &'a Config, game_env: Option<&str>) -> anyhow::Result<&'a Environment> {
    match game_env {
        Some(e) => cfg
            .environment(e)
            .with_context(|| format!("environment « {e} » does not exist")),
        None => cfg
            .default_environment()
            .context("no environment yet: create one with `rovibe env add`"),
    }
}

fn mtime_ns(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

/// Every `.md` file of the vault (relative path without `.md`, absolute path, metadata), dot folders
/// excluded.
fn walk(root: &Path) -> Vec<(String, PathBuf, std::fs::Metadata)> {
    let mut out = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "node_modules" {
                continue;
            }
            let p = e.path();
            let Ok(meta) = std::fs::metadata(&p) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(p);
            } else if name.ends_with(".md") {
                if let Ok(rel) = p.strip_prefix(root) {
                    let rel = rel
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().into_owned())
                        .collect::<Vec<_>>()
                        .join("/");
                    out.push((rel.trim_end_matches(".md").to_string(), p, meta));
                }
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct SyncReport {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
}

impl SyncReport {
    pub fn changed(&self) -> bool {
        self.added + self.updated + self.removed > 0
    }
}

/// A note's game: its `game` property, else its top folder (folders starting with `_` belong to no
/// game: `_shared`, the team's `_equipe`, the user's `_toi`).
fn game_of(path: &str, fm: &FrontMatter) -> Option<String> {
    fm.scalar("game").or_else(|| {
        let top = path.split_once('/')?.0;
        (!top.starts_with('_')).then(|| top.to_string())
    })
}

/// Brings the index of `env`'s vault in line with the files (by modification time and size).
pub fn sync(conn: &Connection, env: &Environment) -> anyhow::Result<SyncReport> {
    // A vault that is not there (its disk is not mounted) is not a vault whose notes were all deleted:
    // leave the index as it is.
    let root = env.ensure_vault()?;
    let files = walk(&root);
    let mut known: HashMap<String, (i64, i64, i64)> = HashMap::new();
    {
        let mut st =
            conn.prepare("SELECT path, id, mtime, size FROM memory_note WHERE environment = ?1")?;
        let rows = st.query_map([&env.name], |r| {
            Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?, r.get(3)?)))
        })?;
        for r in rows {
            let (p, v) = r?;
            known.insert(p, v);
        }
    }
    let mut rep = SyncReport::default();
    let tx = conn.unchecked_transaction()?;
    let mut seen = BTreeSet::new();
    for (rel, abs, meta) in &files {
        seen.insert(rel.clone());
        let (mt, size) = (mtime_ns(meta), meta.len() as i64);
        if let Some((_, m0, s0)) = known.get(rel) {
            if *m0 == mt && *s0 == size {
                continue;
            }
        }
        let Ok(text) = std::fs::read_to_string(abs) else {
            continue;
        };
        let (fm, body) = split_note(&text);
        let title = rel.rsplit('/').next().unwrap_or(rel).to_string();
        let tags = fm.list("tags").join(" ");
        let files_v = fm.list("files");
        let assets_v: Vec<i64> = fm
            .list("assets")
            .iter()
            .filter_map(|a| a.trim().trim_start_matches('#').parse().ok())
            .collect();
        let generated = fm.scalar("generated").is_some();
        let id: i64 = tx.query_row(
            "INSERT INTO memory_note (environment, path, title, game, kind, tags, files, assets, body, \
             updated, author, generated, mtime, size, status) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15) \
             ON CONFLICT (environment, path) DO UPDATE SET title=excluded.title, game=excluded.game, \
             kind=excluded.kind, tags=excluded.tags, files=excluded.files, assets=excluded.assets, \
             body=excluded.body, updated=excluded.updated, author=excluded.author, \
             generated=excluded.generated, mtime=excluded.mtime, size=excluded.size, status=excluded.status RETURNING id",
            params![
                env.name,
                rel,
                title,
                game_of(rel, &fm),
                // Claude Code's own memory files (an employee's auto memory) say `type`.
                fm.scalar("kind").or_else(|| fm.scalar("type")),
                tags,
                serde_json::to_string(&files_v)?,
                serde_json::to_string(&assets_v)?,
                body,
                fm.scalar("updated"),
                fm.scalar("by"),
                generated,
                mt,
                size,
                fm.scalar("status")
            ],
            |r| r.get(0),
        )?;
        if known.contains_key(rel) {
            rep.updated += 1;
        } else {
            rep.added += 1;
        }
        tx.execute("DELETE FROM memory_link WHERE src = ?1", [id])?;
        for t in wikilinks(&body) {
            tx.execute(
                "INSERT OR IGNORE INTO memory_link (src, target) VALUES (?1, ?2)",
                params![id, t],
            )?;
        }
    }
    for (p, (id, _, _)) in &known {
        if !seen.contains(p) {
            tx.execute("DELETE FROM memory_note WHERE id = ?1", [id])?;
            rep.removed += 1;
        }
    }
    if rep.changed() {
        resolve_links(&tx, &env.name)?;
    }
    tx.commit()?;
    Ok(rep)
}

fn all_notes(conn: &Connection, env: &str) -> anyhow::Result<Vec<(i64, String, String)>> {
    let mut st = conn
        .prepare("SELECT id, path, title FROM memory_note WHERE environment = ?1 ORDER BY path")?;
    let rows = st.query_map([env], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn resolve_links(conn: &Connection, env: &str) -> anyhow::Result<()> {
    let notes = all_notes(conn, env)?;
    let by_id: HashMap<i64, &str> = notes.iter().map(|n| (n.0, n.1.as_str())).collect();
    let mut st = conn.prepare(
        "SELECT l.src, l.target, l.dst FROM memory_link l JOIN memory_note n ON n.id = l.src \
         WHERE n.environment = ?1",
    )?;
    let links: Vec<(i64, String, Option<i64>)> = st
        .query_map([env], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<_, _>>()?;
    for (src, target, dst) in links {
        let new = resolve_target(&target, by_id.get(&src).copied(), &notes).map(|n| n.0);
        if new != dst {
            conn.execute(
                "UPDATE memory_link SET dst = ?3 WHERE src = ?1 AND target = ?2",
                params![src, target, new],
            )?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Reading

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NoteRef {
    pub path: String,
    pub title: String,
    pub game: Option<String>,
    pub kind: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct AssetRef {
    pub id: i64,
    pub name: String,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Note {
    pub environment: String,
    pub path: String,
    pub title: String,
    pub file: PathBuf,
    pub game: Option<String>,
    pub kind: Option<String>,
    pub tags: Vec<String>,
    pub files: Vec<String>,
    pub updated: Option<String>,
    pub by: Option<String>,
    pub generated: bool,
    pub body: String,
    /// Outgoing links: resolved notes, and the targets that match no note yet.
    pub links: Vec<NoteRef>,
    pub unresolved: Vec<String>,
    pub backlinks: Vec<NoteRef>,
    pub assets: Vec<AssetRef>,
}

fn note_ref(r: &rusqlite::Row) -> rusqlite::Result<NoteRef> {
    Ok(NoteRef {
        path: r.get(0)?,
        title: r.get(1)?,
        game: r.get(2)?,
        kind: r.get(3)?,
    })
}

/// Finds a note from what a user or an agent typed: a path, a title, a link.
pub fn find(conn: &Connection, env: &str, key: &str) -> anyhow::Result<Option<i64>> {
    let key = key
        .trim()
        .trim_start_matches("[[")
        .trim_end_matches("]]")
        .split('|')
        .next()
        .unwrap_or("")
        .trim();
    let notes = all_notes(conn, env)?;
    Ok(resolve_target(key, None, &notes).map(|n| n.0))
}

pub fn read_id(conn: &Connection, cfg: &Config, id: i64) -> anyhow::Result<Note> {
    // The asset ids stay raw until the asset table is read below.
    let (mut note, asset_json): (Note, Option<String>) = conn.query_row(
        "SELECT environment, path, title, game, kind, tags, files, assets, body, updated, author, generated \
         FROM memory_note WHERE id = ?1",
        [id],
        |r| {
            let tags: Option<String> = r.get(5)?;
            let files: Option<String> = r.get(6)?;
            Ok((
                Note {
                    environment: r.get(0)?,
                    path: r.get(1)?,
                    title: r.get(2)?,
                    file: PathBuf::new(),
                    game: r.get(3)?,
                    kind: r.get(4)?,
                    tags: tags
                        .unwrap_or_default()
                        .split_whitespace()
                        .map(String::from)
                        .collect(),
                    files: serde_json::from_str(files.as_deref().unwrap_or("[]"))
                        .unwrap_or_default(),
                    updated: r.get(9)?,
                    by: r.get(10)?,
                    generated: r.get(11)?,
                    body: r.get(8)?,
                    links: vec![],
                    unresolved: vec![],
                    backlinks: vec![],
                    assets: vec![],
                },
                r.get(7)?,
            ))
        },
    )?;
    let mut links = vec![];
    let mut unresolved = vec![];
    {
        let mut st = conn.prepare(
            "SELECT n.path, n.title, n.game, n.kind, l.target FROM memory_link l \
             LEFT JOIN memory_note n ON n.id = l.dst WHERE l.src = ?1 ORDER BY l.rowid",
        )?;
        let mut rows = st.query([id])?;
        while let Some(r) = rows.next()? {
            match r.get::<_, Option<String>>(0)? {
                Some(_) => links.push(note_ref(r)?),
                None => unresolved.push(r.get(4)?),
            }
        }
    }
    let mut seen = BTreeSet::new();
    links.retain(|l| seen.insert(l.path.clone()));
    let backlinks = {
        let mut st = conn.prepare(
            "SELECT DISTINCT n.path, n.title, n.game, n.kind FROM memory_link l \
             JOIN memory_note n ON n.id = l.src WHERE l.dst = ?1 ORDER BY n.path",
        )?;
        st.query_map([id], note_ref)?
            .collect::<Result<Vec<_>, _>>()?
    };
    let asset_ids: Vec<i64> =
        serde_json::from_str(asset_json.as_deref().unwrap_or("[]")).unwrap_or_default();
    let mut assets = vec![];
    for a in asset_ids {
        if let Some(x) = conn
            .query_row("SELECT id, name, kind FROM asset WHERE id = ?1", [a], |r| {
                Ok(AssetRef {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    kind: r.get(2)?,
                })
            })
            .optional()?
        {
            assets.push(x);
        }
    }
    note.file = cfg
        .environment(&note.environment)
        .map(|e| vault(e).join(format!("{}.md", note.path)))
        .unwrap_or_default();
    note.links = links;
    note.unresolved = unresolved;
    note.backlinks = backlinks;
    note.assets = assets;
    Ok(note)
}

/// The `title` property of a note's file: missions and reports are called `MISSION` or by their date.
pub fn front_title(env: &Environment, path: &str) -> Option<String> {
    let text = std::fs::read_to_string(vault(env).join(format!("{path}.md"))).ok()?;
    split_note(&text).0.scalar("title")
}

/// Syncs, then reads one note.
pub fn read(conn: &Connection, cfg: &Config, env: &Environment, key: &str) -> anyhow::Result<Note> {
    sync(conn, env)?;
    let id = find(conn, &env.name, key)?
        .with_context(|| format!("no note « {key} » in the memory of « {} »", env.name))?;
    read_id(conn, cfg, id)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Hit {
    #[serde(flatten)]
    pub note: NoteRef,
    pub updated: Option<String>,
    pub tags: Vec<String>,
    /// The matching passage (« » around the words found).
    pub snippet: String,
}

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub text: String,
    pub game: Option<String>,
    pub kind: Option<String>,
    pub limit: usize,
    /// Also notes a newer one replaced.
    pub include_outdated: bool,
    /// Only the notes of this employee's folder (`_equipe/<slug>/`: their notes, index, reports).
    pub employee: Option<String>,
}

/// One line of a note's text for result lists: no HTML comments (RoVibe's block markers), no
/// heading marks, whitespace collapsed, at most ~160 characters.
pub fn preview(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(a) = rest.find("<!--") {
        out.push_str(&rest[..a]);
        rest = match rest[a..].find("-->") {
            Some(b) => &rest[a + b + 3..],
            None => "",
        };
    }
    out.push_str(rest);
    // [[path|Label]] reads as Label, [[folder/Title]] as Title.
    let mut plain = String::new();
    let mut rest = out.as_str();
    while let Some(a) = rest.find("[[") {
        let Some(len) = rest[a + 2..].find("]]") else {
            break;
        };
        plain.push_str(&rest[..a]);
        let inner = &rest[a + 2..a + 2 + len];
        let label = match inner.split_once('|') {
            Some((_, l)) => l,
            None => inner.rsplit('/').next().unwrap_or(inner),
        };
        plain.push_str(label);
        rest = &rest[a + 4 + len..];
    }
    plain.push_str(rest);
    // A snippet can cut a link in half: clean what is left of it word by word.
    let plain = plain.replace("**", "").replace('`', "");
    let words: Vec<&str> = plain
        .split_whitespace()
        .filter(|w| !w.chars().all(|c| c == '#'))
        .map(|w| {
            let opened = w.starts_with("[[");
            let w = w.trim_start_matches("[[");
            let w = w.split("]]").next().unwrap_or(w);
            match w.split_once('|') {
                Some((_, label)) => label,
                None if opened => w.rsplit('/').next().unwrap_or(w),
                None => w,
            }
        })
        .filter(|w| !w.is_empty())
        .collect();
    let line = words.join(" ");
    if line.chars().count() > 160 {
        line.chars().take(160).collect::<String>() + "…"
    } else {
        line
    }
}

/// Full-text search (title, tags, body); without words, the most recently updated notes.
/// Index notes (lists of links) only come up when `kind` asks for them: they repeat every title.
pub fn search(conn: &Connection, env: &Environment, q: &Query) -> anyhow::Result<Vec<Hit>> {
    search_with(conn, env, q, &[])
}

/// [`search`], mixed with the notes closest in meaning (`near`, from [`crate::semantic::nearest`]):
/// reciprocal rank fusion of both lists.
pub fn search_with(
    conn: &Connection,
    env: &Environment,
    q: &Query,
    near: &[crate::semantic::Near],
) -> anyhow::Result<Vec<Hit>> {
    sync(conn, env)?;
    let terms = crate::assets::query_terms(&q.text);
    let limit = if q.limit == 0 { 20 } else { q.limit } as i64;
    let m = terms
        .iter()
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ");
    let base = format!(
        "n.environment = ?1 AND (?2 IS NULL OR n.game = ?2) AND (?3 IS NULL OR n.kind = ?3){}{}",
        if q.include_outdated {
            ""
        } else {
            " AND coalesce(n.status, '') <> 'outdated'"
        },
        match &q.employee {
            // Slugs are [a-z0-9-]; anything else is dropped rather than quoted.
            Some(e) => format!(
                " AND n.path LIKE '{}/{}/%'",
                crate::team::TEAM,
                e.chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect::<String>()
            ),
            None => String::new(),
        }
    );
    let sql = if terms.is_empty() {
        format!(
            "SELECT n.path, n.title, n.game, n.kind, n.updated, n.tags, substr(n.body, 1, 600) \
             FROM memory_note n WHERE {base} ORDER BY coalesce(n.updated, '') DESC, n.mtime DESC LIMIT ?5"
        )
    } else {
        format!(
            "SELECT n.path, n.title, n.game, n.kind, n.updated, n.tags, \
             snippet(memory_fts, 2, '«', '»', '…', 14) FROM memory_fts JOIN memory_note n ON n.id = memory_fts.rowid \
             WHERE memory_fts MATCH ?4 AND {base} AND (?3 IS NOT NULL OR coalesce(n.kind, '') NOT IN ('index', 'profile', 'playbook')) ORDER BY bm25(memory_fts, 10.0, 4.0, 1.0) LIMIT ?5"
        )
    };
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(params![env.name, q.game, q.kind, m, limit], |r| {
        Ok(Hit {
            note: note_ref(r)?,
            updated: r.get(4)?,
            tags: r
                .get::<_, Option<String>>(5)?
                .unwrap_or_default()
                .split_whitespace()
                .map(String::from)
                .collect(),
            snippet: preview(&r.get::<_, Option<String>>(6)?.unwrap_or_default()),
        })
    })?;
    let words: Vec<Hit> = rows.collect::<Result<_, _>>()?;
    if terms.is_empty() || near.is_empty() {
        return Ok(words);
    }
    let by_meaning = hits_by_id(
        conn,
        &format!(
            "{base} AND (?3 IS NOT NULL OR coalesce(n.kind, '') NOT IN ('index', 'profile', 'playbook'))"
        ),
        params![env.name, q.game, q.kind],
        near,
    )?;
    Ok(fuse_hits(words, by_meaning, limit as usize))
}

/// The notes of `near` that pass `filter` (SQL over `n`, with the given parameters), in order.
fn hits_by_id(
    conn: &Connection,
    filter: &str,
    p: &[&dyn rusqlite::ToSql],
    near: &[crate::semantic::Near],
) -> anyhow::Result<Vec<Hit>> {
    let mut st = conn.prepare(&format!(
        "SELECT n.path, n.title, n.game, n.kind, n.updated, n.tags, substr(n.body, 1, 600) \
         FROM memory_note n WHERE n.id = ?{} AND {filter}",
        p.len() + 1
    ))?;
    let mut out = vec![];
    for nb in near {
        let mut args: Vec<&dyn rusqlite::ToSql> = p.to_vec();
        args.push(&nb.ref_id);
        let hit = st
            .query_row(args.as_slice(), |r| {
                Ok(Hit {
                    note: note_ref(r)?,
                    updated: r.get(4)?,
                    tags: r
                        .get::<_, Option<String>>(5)?
                        .unwrap_or_default()
                        .split_whitespace()
                        .map(String::from)
                        .collect(),
                    snippet: preview(&r.get::<_, Option<String>>(6)?.unwrap_or_default()),
                })
            })
            .optional()?;
        out.extend(hit);
    }
    Ok(out)
}

/// Reciprocal rank fusion of word matches and meaning matches; a note found both ways keeps the
/// snippet of the word search (it shows the words).
fn fuse_hits(words: Vec<Hit>, meaning: Vec<Hit>, limit: usize) -> Vec<Hit> {
    let order = crate::semantic::fuse(&[
        words.iter().map(|h| h.note.path.clone()).collect(),
        meaning.iter().map(|h| h.note.path.clone()).collect(),
    ]);
    let mut all: HashMap<String, Hit> = HashMap::new();
    for h in meaning.into_iter().chain(words) {
        all.insert(h.note.path.clone(), h);
    }
    order
        .into_iter()
        .filter_map(|p| all.remove(&p))
        .take(limit)
        .collect()
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Node {
    #[serde(flatten)]
    pub note: NoteRef,
    /// Links away from the starting note (0 = the note itself).
    pub distance: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    /// Links between nodes, by path (from → to).
    pub edges: Vec<(String, String)>,
}

/// The neighbourhood of a note: notes it links to and that link to it, up to `depth` links away.
pub fn related(
    conn: &Connection,
    env: &Environment,
    key: &str,
    depth: u32,
    max_nodes: usize,
) -> anyhow::Result<Graph> {
    sync(conn, env)?;
    let start = find(conn, &env.name, key)?
        .with_context(|| format!("no note « {key} » in the memory of « {} »", env.name))?;
    let depth = depth.clamp(1, 3);
    let mut dist: BTreeMap<i64, u32> = BTreeMap::from([(start, 0)]);
    let mut queue = VecDeque::from([start]);
    let mut edges: BTreeSet<(i64, i64)> = BTreeSet::new();
    let mut st_out =
        conn.prepare("SELECT dst FROM memory_link WHERE src = ?1 AND dst IS NOT NULL")?;
    let mut st_in = conn.prepare("SELECT src FROM memory_link WHERE dst = ?1")?;
    let mut st_kind = conn.prepare("SELECT kind FROM memory_note WHERE id = ?1")?;
    while let Some(id) = queue.pop_front() {
        let d = dist[&id];
        // Index notes link to everything of their game: shown, never walked through (nor their
        // links to the other nodes drawn), or every neighbourhood would be the whole game.
        if id != start {
            let kind: Option<String> = st_kind.query_row([id], |r| r.get(0)).optional()?.flatten();
            if kind.as_deref() == Some("index") {
                continue;
            }
        }
        let outs: Vec<i64> = st_out
            .query_map([id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        let ins: Vec<i64> = st_in
            .query_map([id], |r| r.get(0))?
            .collect::<Result<_, _>>()?;
        for (other, edge) in outs
            .into_iter()
            .map(|o| (o, (id, o)))
            .chain(ins.into_iter().map(|i| (i, (i, id))))
        {
            if other == id {
                continue;
            }
            if id != start {
                let kind: Option<String> = st_kind
                    .query_row([other], |r| r.get(0))
                    .optional()?
                    .flatten();
                if kind.as_deref() == Some("index") {
                    continue;
                }
            }
            let known = dist.contains_key(&other);
            if !known && (d >= depth || dist.len() >= max_nodes) {
                continue;
            }
            edges.insert(edge);
            if !known {
                dist.insert(other, d + 1);
                queue.push_back(other);
            }
        }
    }
    let mut nodes = vec![];
    let mut paths = HashMap::new();
    for (id, d) in &dist {
        let r = conn.query_row(
            "SELECT path, title, game, kind FROM memory_note WHERE id = ?1",
            [id],
            note_ref,
        )?;
        paths.insert(*id, r.path.clone());
        nodes.push(Node {
            note: r,
            distance: *d,
        });
    }
    nodes.sort_by(|a, b| (a.distance, &a.note.path).cmp(&(b.distance, &b.note.path)));
    Ok(Graph {
        nodes,
        edges: edges
            .into_iter()
            .filter_map(|(a, b)| Some((paths.get(&a)?.clone(), paths.get(&b)?.clone())))
            .collect(),
    })
}

/// Notes that list an asset in their `assets` property.
pub fn notes_using_asset(conn: &Connection, asset_id: i64) -> anyhow::Result<Vec<NoteRef>> {
    let mut st = conn.prepare(
        "SELECT n.path, n.title, n.game, n.kind FROM memory_note n, json_each(n.assets) j \
         WHERE j.value = ?1 ORDER BY n.path",
    )?;
    Ok(st
        .query_map([asset_id], note_ref)?
        .collect::<Result<_, _>>()?)
}

// ---------------------------------------------------------------------------------------------
// Writing

/// A title usable as a file name and a link: no path separators or link syntax.
pub fn clean_title(t: &str) -> String {
    let s: String = t
        .chars()
        .map(|c| {
            if "/\\:*?\"<>|#^[]".contains(c) || c.is_control() {
                ' '
            } else {
                c
            }
        })
        .collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A vault-relative note path from what was asked: `Title` (in the game's folder, or `_shared`),
/// or `folder/Title`.
pub fn note_path(note: &str, game: Option<&str>) -> anyhow::Result<String> {
    let n = note.trim().trim_end_matches(".md").trim_matches('/');
    anyhow::ensure!(!n.is_empty(), "give the note a title");
    let parts: Vec<String> = n.split('/').map(clean_title).collect();
    if parts
        .iter()
        .any(|p| p.is_empty() || p == "." || p == ".." || p.starts_with('.'))
    {
        bail!("« {note} » is not a usable note path");
    }
    let rel = if parts.len() == 1 {
        format!("{}/{}", game.unwrap_or(SHARED), parts[0])
    } else {
        parts.join("/")
    };
    let p = Path::new(&rel);
    anyhow::ensure!(
        p.components().all(|c| matches!(c, Component::Normal(_))),
        "« {note} » is not a usable note path"
    );
    Ok(rel)
}

#[derive(Debug, Clone, Default)]
pub struct WriteNote {
    /// Title (or `folder/Title`) of the note to create or update.
    pub note: String,
    pub game: Option<String>,
    pub kind: Option<String>,
    pub body: String,
    /// Add `body` at the end instead of replacing the body.
    pub append: bool,
    pub tags: Option<Vec<String>>,
    pub files: Option<Vec<String>>,
    pub assets: Option<Vec<i64>>,
    /// `user` or `agent:<name>`.
    pub author: String,
    /// A note this one replaces (title or path): it is marked `status: outdated` with
    /// `superseded_by`, kept, and no longer comes up in searches, briefings or recalls.
    pub replaces: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Written {
    pub path: String,
    pub file: PathBuf,
    pub created: bool,
    /// Copy of the previous version, when there was one.
    pub previous: Option<PathBuf>,
    /// The note it replaced, now outdated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced: Option<String>,
}

pub fn today() -> String {
    let (y, m, d, _, _, _) = crate::util::civil(now());
    format!("{y:04}-{m:02}-{d:02}")
}

fn keep_history(root: &Path, rel: &str, old: &str) -> anyhow::Result<PathBuf> {
    let dest = root
        .join(HISTORY)
        .join(format!("{rel}.{}.md", crate::util::stamp(now())));
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&dest, old)?;
    Ok(dest)
}

/// Creates or updates a note. An existing note found by title or path is updated in place.
pub fn write(
    conn: &Connection,
    cfg: &Config,
    env: &Environment,
    w: &WriteNote,
) -> anyhow::Result<Written> {
    if let Some(k) = &w.kind {
        anyhow::ensure!(
            KINDS.contains(&k.as_str()),
            "kind « {k} » is not one of {}",
            KINDS.join(", ")
        );
    }
    if let Some(g) = &w.game {
        crate::games::get(conn, g)?;
    }
    sync(conn, env)?;
    let root = vault(env);
    let existing = match find(conn, &env.name, &w.note)? {
        // A bare title only matches a note of the same game (or shared) when a game is given.
        Some(id) => {
            let n = read_id(conn, cfg, id)?;
            let same_scope = w.note.contains('/')
                || w.game.is_none()
                || n.game.as_deref() == w.game.as_deref()
                || n.path.starts_with(&format!("{SHARED}/"));
            same_scope.then_some(n.path)
        }
        None => None,
    };
    let rel = match existing {
        Some(p) => p,
        None => note_path(&w.note, w.game.as_deref())?,
    };
    let file = root.join(format!("{rel}.md"));
    let old = std::fs::read_to_string(&file).ok();
    let (mut fm, old_body) = old.as_deref().map(split_note).unwrap_or_default();
    let created = old.is_none();
    if let Some(g) = w.game.clone().or_else(|| game_of(&rel, &fm)) {
        fm.set("game", FmValue::Scalar(g));
    }
    match (&w.kind, fm.scalar("kind")) {
        (Some(k), _) => fm.set("kind", FmValue::Scalar(k.clone())),
        (None, None) => fm.set("kind", FmValue::Scalar("note".into())),
        _ => {}
    }
    if let Some(t) = &w.tags {
        fm.set(
            "tags",
            FmValue::List(
                t.iter()
                    .map(|x| x.trim().trim_start_matches('#').to_string())
                    .collect(),
            ),
        );
    }
    if let Some(f) = &w.files {
        fm.set("files", FmValue::List(f.clone()));
    }
    if let Some(a) = &w.assets {
        fm.set(
            "assets",
            FmValue::List(a.iter().map(|x| x.to_string()).collect()),
        );
    }
    fm.set("updated", FmValue::Scalar(today()));
    fm.set("by", FmValue::Scalar(w.author.clone()));
    fm.remove("generated");
    // The old note must exist and be another one before anything is written.
    let replaced = match &w.replaces {
        Some(key) => {
            let id = find(conn, &env.name, key)?
                .with_context(|| format!("no note « {key} » to replace"))?;
            let p: String =
                conn.query_row("SELECT path FROM memory_note WHERE id = ?1", [id], |r| {
                    r.get(0)
                })?;
            anyhow::ensure!(p != rel, "a note cannot replace itself");
            fm.set("replaces", FmValue::Scalar(p.clone()));
            fm.set("valid_from", FmValue::Scalar(today()));
            fm.remove("status");
            Some(p)
        }
        None => None,
    };
    let body = if w.append && !old_body.trim().is_empty() {
        format!("{}\n\n{}\n", old_body.trim_end(), w.body.trim())
    } else {
        format!("{}\n", w.body.trim())
    };
    let previous = match &old {
        Some(o) if !w.append => Some(keep_history(&root, &rel, o)?),
        _ => None,
    };
    if let Some(p) = file.parent() {
        std::fs::create_dir_all(p)?;
    }
    crate::util::write_atomic(&file, join_note(&fm, &body).as_bytes())?;
    if let Some(old) = &replaced {
        mark_outdated(&root, old, &rel)?;
    }
    if let Some(g) = fm.scalar("game") {
        if crate::games::find(conn, &g)?.is_some() {
            refresh_game_index(conn, cfg, env, &g)?;
        }
    }
    sync(conn, env)?;
    let verb = if created { "New note" } else { "Note updated" };
    let mut msg = format!("{verb}: {rel} ({})", w.author);
    if let Some(old) = &replaced {
        msg.push_str(&format!(", replaces {old}"));
    }
    crate::vaultgit::commit_if(cfg.memory.git, &root, &msg);
    Ok(Written {
        path: rel,
        file,
        created,
        previous,
        replaced,
    })
}

/// Marks the note at `rel` as replaced by `by`: `status: outdated`, `superseded_by`, `valid_until`.
fn mark_outdated(root: &Path, rel: &str, by: &str) -> anyhow::Result<()> {
    let file = root.join(format!("{rel}.md"));
    let text = std::fs::read_to_string(&file).with_context(|| format!("reading {rel}"))?;
    let (mut fm, body) = split_note(&text);
    fm.set("status", FmValue::Scalar(OUTDATED.into()));
    fm.set("superseded_by", FmValue::Scalar(by.into()));
    fm.set("valid_until", FmValue::Scalar(today()));
    crate::util::write_atomic(&file, join_note(&fm, &body).as_bytes())?;
    Ok(())
}

/// Counts one use of a note by an agent: `reads` (it opened it) or `recalls` (RoVibe added it to a
/// message). Unused notes show which memory does not help.
pub fn count_use(conn: &Connection, env: &str, path: &str, recalled: bool) -> anyhow::Result<()> {
    let col = if recalled { "recalls" } else { "reads" };
    conn.execute(
        &format!(
            "UPDATE memory_note SET {col} = {col} + 1, last_used = ?3 WHERE environment = ?1 AND path = ?2"
        ),
        params![env, path, now()],
    )?;
    Ok(())
}

/// Moves a note to `.rovibe-history/` (a user action; agents cannot remove notes).
pub fn remove(conn: &Connection, env: &Environment, key: &str) -> anyhow::Result<PathBuf> {
    sync(conn, env)?;
    let id = find(conn, &env.name, key)?.with_context(|| format!("no note « {key} »"))?;
    let rel: String = conn.query_row("SELECT path FROM memory_note WHERE id = ?1", [id], |r| {
        r.get(0)
    })?;
    let root = vault(env);
    let file = root.join(format!("{rel}.md"));
    let text = std::fs::read_to_string(&file)?;
    let kept = keep_history(&root, &rel, &text)?;
    std::fs::remove_file(&file)?;
    sync(conn, env)?;
    crate::vaultgit::commit_existing(&root, &format!("Note removed: {rel}"));
    Ok(kept)
}

/// Replaces the text between the RoVibe markers (or appends a marked block).
pub fn replace_block(body: &str, begin: &str, end: &str, content: &str) -> String {
    let block = format!("{begin}\n{}\n{end}", content.trim_end());
    match (body.find(begin), body.find(end)) {
        (Some(a), Some(b)) if b > a => format!("{}{}{}", &body[..a], block, &body[b + end.len()..]),
        _ => {
            if body.trim().is_empty() {
                format!("{block}\n")
            } else {
                format!("{}\n\n{block}\n", body.trim_end())
            }
        }
    }
}

/// Start of the sentence a new index note opens with (left out of agent briefings).
const INDEX_INTRO: &str = "What agents and you know about this game:";

/// Path of a game's index note: `<slug>/<Game Name>`.
pub fn index_path(g: &crate::games::Game) -> String {
    format!("{}/{}", g.slug, clean_title(&g.name))
}

/// Creates the game's index note if needed and rewrites its list of notes (by kind).
pub fn refresh_game_index(
    conn: &Connection,
    cfg: &Config,
    env: &Environment,
    game: &str,
) -> anyhow::Result<PathBuf> {
    let g = crate::games::get(conn, game)?;
    let root = vault(env);
    let rel = index_path(&g);
    let file = root.join(format!("{rel}.md"));
    let old = std::fs::read_to_string(&file).ok();
    let (mut fm, body) = match &old {
        Some(t) => split_note(t),
        None => {
            let mut fm = FrontMatter::default();
            fm.set("game", FmValue::Scalar(g.slug.clone()));
            fm.set("kind", FmValue::Scalar("index".into()));
            let mut intro = format!(
                "# {}\n\n{INDEX_INTRO} its systems, decisions, lessons and modules. \
                 Write above or below the list; RoVibe keeps the list itself up to date.\n",
                g.name
            );
            if let (Some(u), Some(p)) = (g.universe_id, g.place_id) {
                intro.push_str(&format!("\nUniverse {u}, place {p}.\n"));
            }
            (fm, intro)
        }
    };
    // Notes of the game (files, not the index: the index is being written).
    let _ = cfg;
    let mut by_kind: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let prefix = format!("{}/", g.slug);
    let mut modules = false;
    for (p, _, _) in walk(&root) {
        if !p.starts_with(&prefix) || p == rel {
            continue;
        }
        if p.starts_with(&format!("{prefix}modules/")) || p == format!("{prefix}Modules") {
            modules = true;
            continue;
        }
        let kind = std::fs::read_to_string(root.join(format!("{p}.md")))
            .ok()
            .and_then(|t| split_note(&t).0.scalar("kind"))
            .unwrap_or_else(|| "note".into());
        by_kind.entry(kind).or_default().push(p);
    }
    let mut list = String::new();
    for k in KINDS {
        let Some(paths) = by_kind.get(k) else {
            continue;
        };
        let heading = match k {
            "system" => "Systems",
            "module" => "Modules",
            "asset-set" => "Asset sets",
            "decision" => "Decisions",
            "lesson" => "Lessons",
            "update" => "Updates",
            "index" => "Indexes",
            _ => "Notes",
        };
        list.push_str(&format!("\n## {heading}\n\n"));
        for p in paths {
            list.push_str(&format!("- {}\n", link_to(p)));
        }
    }
    if modules {
        list.push_str(&format!(
            "\n## Code\n\n- {}\n",
            link_to(&format!("{}/Modules", g.slug))
        ));
    }
    if list.is_empty() {
        list.push_str("\n_No notes yet._\n");
    }
    let new_body = replace_block(&body, AUTO_BEGIN, AUTO_END, &list);
    if fm.scalar("updated").is_none()
        || old.as_deref().map(split_note).map(|x| x.1) != Some(new_body.clone())
    {
        fm.set("updated", FmValue::Scalar(today()));
    }
    let text = join_note(&fm, &new_body);
    if old.as_deref() != Some(text.as_str()) {
        if let Some(p) = file.parent() {
            std::fs::create_dir_all(p)?;
        }
        crate::util::write_atomic(&file, text.as_bytes())?;
    }
    Ok(file)
}

// ---------------------------------------------------------------------------------------------
// Briefing for agents (SessionStart hook)

/// What an agent of `game` should know when it starts: the game's index note and the latest
/// decisions and lessons (the game's and shared ones). `None` when the vault knows nothing.
pub fn briefing(
    conn: &Connection,
    cfg: &Config,
    game: &str,
    max_chars: usize,
) -> anyhow::Result<Option<String>> {
    let g = crate::games::get(conn, game)?;
    let Some(env) = cfg.environment(&g.environment) else {
        return Ok(None);
    };
    sync(conn, env)?;
    let mut out = String::new();
    if let Some(id) = find(conn, &env.name, &index_path(&g))? {
        let n = read_id(conn, cfg, id)?;
        // Block markers, the title (already in the heading) and the intro written for people mean
        // nothing to an agent; headings go one level under "Game memory".
        let title = format!("# {}", g.name);
        let body: Vec<String> = n
            .body
            .lines()
            .filter(|l| {
                let t = l.trim();
                !t.starts_with("<!-- rovibe:") && t != title && !t.starts_with(INDEX_INTRO)
            })
            .map(|l| {
                if l.starts_with('#') {
                    format!("#{l}")
                } else {
                    l.to_string()
                }
            })
            .collect();
        out.push_str(&format!(
            "## Game memory: {}\n\n{}\n",
            g.name,
            body.join("\n").trim()
        ));
    }
    let mut st = conn.prepare(
        "SELECT path, kind, substr(body, 1, 400), updated FROM memory_note WHERE environment = ?1 \
         AND kind IN ('decision', 'lesson') AND coalesce(status, '') <> 'outdated' \
         AND (game = ?2 OR (game IS NULL AND path LIKE '_shared/%')) \
         ORDER BY coalesce(updated, '') DESC, mtime DESC LIMIT 6",
    )?;
    let rows: Vec<(String, String, String, Option<String>)> = st
        .query_map(params![env.name, g.slug], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<Result<_, _>>()?;
    if !rows.is_empty() {
        out.push_str("\n## Latest decisions and lessons\n\n");
        for (p, k, body, up) in rows {
            let first = crate::agents::summary(&body).unwrap_or_default();
            out.push_str(&format!(
                "- {} ({k}{}): {first}\n",
                link_to(&p),
                up.map(|u| format!(", {u}")).unwrap_or_default()
            ));
        }
    }
    if out.trim().is_empty() {
        return Ok(None);
    }
    let hint = "\nSearch this memory (memory_search, memory_read) before building a system: another game may already \
                have it. When you finish something worth knowing, record it with memory_write (what, where, why).\n";
    let room = max_chars.saturating_sub(hint.chars().count() + 2);
    if out.chars().count() > room {
        out = out.chars().take(room).collect::<String>() + "\n…";
    }
    out.push_str(hint);
    Ok(Some(out))
}

/// `obsidian://open?vault=<vault folder name>&file=<note path>`.
/// Kinds a recall leaves out: lists of links, and what the briefing already gives (an employee's
/// profile and playbook, the user's preferences).
const NOT_RECALLED: [&str; 4] = ["index", "profile", "playbook", "preference"];

/// Notes that may help with a message sent to an agent: full-text matches that hold at least half of
/// the message's words (two at least when it has two), the agent's game first. Other employees' own
/// notes are left out; their reports are not (what a colleague did is worth knowing).
pub fn recall(
    conn: &Connection,
    env: &Environment,
    text: &str,
    game: Option<&str>,
    employee: Option<&str>,
    max: usize,
) -> anyhow::Result<Vec<Hit>> {
    recall_with(conn, env, text, game, employee, max, &[], 1.0)
}

/// [`recall`], also with the notes of `near` (closest in meaning) whose similarity is at least
/// `min`, even when they share none of the message's words.
#[allow(clippy::too_many_arguments)]
pub fn recall_with(
    conn: &Connection,
    env: &Environment,
    text: &str,
    game: Option<&str>,
    employee: Option<&str>,
    max: usize,
    near: &[crate::semantic::Near],
    min: f32,
) -> anyhow::Result<Vec<Hit>> {
    let terms = crate::assets::query_terms(text);
    let near: Vec<crate::semantic::Near> =
        near.iter().filter(|n| n.score >= min).cloned().collect();
    if (terms.is_empty() && near.is_empty()) || max == 0 {
        return Ok(vec![]);
    }
    sync(conn, env)?;
    let m = terms
        .iter()
        .map(|t| format!("\"{}\"*", t.replace('"', "")))
        .collect::<Vec<_>>()
        .join(" OR ");
    let own = employee.map(|e| format!("{}/{e}/%", crate::team::TEAM));
    let team = format!("{}/%", crate::team::TEAM);
    let reports = format!("{}/%/rapports/%", crate::team::TEAM);
    let filter = format!(
        "n.environment = ?1 AND coalesce(n.status, '') <> 'outdated' AND coalesce(n.kind, '') NOT IN ({}) \
         AND (n.path NOT LIKE ?2 OR n.path LIKE ?3 OR n.path LIKE ?4)",
        NOT_RECALLED.map(|k| format!("'{k}'")).join(", ")
    );
    let by_meaning = hits_by_id(
        conn,
        &filter,
        params![env.name, team, reports, own.as_deref().unwrap_or("")],
        &near,
    )?;
    let words: Vec<Hit> = if terms.is_empty() {
        vec![]
    } else {
        let mut st = conn.prepare(&format!(
            "SELECT n.path, n.title, n.game, n.kind, n.updated, n.tags, \
             snippet(memory_fts, 2, '«', '»', '…', 14), n.body FROM memory_fts JOIN memory_note n ON n.id = memory_fts.rowid \
             WHERE memory_fts MATCH ?2 AND n.environment = ?1 AND coalesce(n.status, '') <> 'outdated' \
               AND coalesce(n.kind, '') NOT IN ({}) \
               AND (n.path NOT LIKE ?3 OR n.path LIKE ?4 OR n.path LIKE ?5) \
             ORDER BY bm25(memory_fts, 10.0, 4.0, 1.0) LIMIT 30",
            NOT_RECALLED.map(|k| format!("'{k}'")).join(", ")
        ))?;
        let rows = st.query_map(
            params![env.name, m, team, reports, own.as_deref().unwrap_or("")],
            |r| {
                Ok((
                    Hit {
                        note: note_ref(r)?,
                        updated: r.get(4)?,
                        tags: r
                            .get::<_, Option<String>>(5)?
                            .unwrap_or_default()
                            .split_whitespace()
                            .map(String::from)
                            .collect(),
                        snippet: preview(&r.get::<_, Option<String>>(6)?.unwrap_or_default()),
                    },
                    r.get::<_, String>(7)?,
                ))
            },
        )?;
        let need = terms.len().div_ceil(2).max(terms.len().min(2));
        let mut found: Vec<Hit> = vec![];
        for row in rows {
            let (hit, body) = row?;
            let words: BTreeSet<String> = crate::util::words(&format!(
                "{} {} {}",
                hit.note.title,
                hit.tags.join(" "),
                body
            ))
            .into_iter()
            .collect();
            let matched = terms
                .iter()
                .filter(|t| words.iter().any(|w| w.starts_with(t.as_str())))
                .count();
            if matched >= need {
                found.push(hit);
            }
        }
        found
    };
    let mut all = fuse_hits(words, by_meaning, usize::MAX);
    // The agent's game first, in the fused order.
    all.sort_by_key(|h| game.is_some() && h.note.game.is_some() && h.note.game.as_deref() != game);
    all.truncate(max);
    Ok(all)
}

/// The recall as context for the agent, or `None` when nothing matched.
pub fn recall_context(hits: &[Hit]) -> Option<String> {
    if hits.is_empty() {
        return None;
    }
    let mut out = String::from(
        "RoVibe memory notes that may help with this message (read one with memory_read when it matters; \
         ignore them otherwise):\n",
    );
    for h in hits {
        let mut what = vec![];
        if let Some(k) = &h.note.kind {
            what.push(k.clone());
        }
        if let Some(g) = &h.note.game {
            what.push(g.clone());
        }
        if let Some(u) = &h.updated {
            what.push(u.clone());
        }
        out.push_str(&format!(
            "- {} ({}): {}\n",
            link_to(&h.note.path),
            what.join(", "),
            h.snippet
        ));
    }
    Some(out)
}

pub fn obsidian_uri(env: &Environment, path: &str) -> String {
    let name = vault(env)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    format!("obsidian://open?vault={}&file={}", enc(&name), enc(path))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::games::NewGame;

    pub(crate) fn setup() -> (Connection, Config, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        let conn = crate::db::open_in_memory().unwrap();
        let mut cfg = Config::default();
        cfg.environments
            .push(Environment::new("main", &d.path().to_string_lossy()));
        cfg.active_environment = Some("main".into());
        for name in ["Boat Race", "Sky Islands"] {
            crate::games::add(
                &conn,
                &cfg,
                NewGame {
                    name: name.into(),
                    ..NewGame::default()
                },
            )
            .unwrap();
        }
        (conn, cfg, d)
    }

    #[test]
    fn front_matter_round_trip() {
        let text = "---\ngame: boat-race\nkind: system\ntags: [shop, \"ui, menus\"]\nfiles:\n  - src/Shop.luau\n  - src/Ui.luau\naliases:\n  nested: yes\ncssclasses: wide\n---\n\n# Shop\n\nSee [[Data]].\n";
        let (fm, body) = split_note(text);
        assert_eq!(fm.scalar("game").as_deref(), Some("boat-race"));
        assert_eq!(fm.list("tags"), ["shop", "ui, menus"]);
        assert_eq!(fm.list("files"), ["src/Shop.luau", "src/Ui.luau"]);
        assert!(matches!(fm.get("aliases"), Some(FmValue::Raw(_))));
        assert!(body.starts_with("# Shop"));
        let again = join_note(&fm, &body);
        let (fm2, body2) = split_note(&again);
        assert_eq!(fm, fm2);
        assert_eq!(body, body2);
        assert_eq!(
            FrontMatter::parse("tags: shop, economy").list("tags"),
            ["shop", "economy"]
        );
        let (none, b) = split_note("no front matter\n---\n");
        assert!(none.entries.is_empty() && b.starts_with("no front"));
    }

    #[test]
    fn links_and_resolution() {
        let body = "Uses [[Data|data store]] and [[boat-race/modules/Util#api]].\n```\n[[not a link]]\n```\nAnd `[[code]]`, ![[Diagram.png]] [[Data]]";
        assert_eq!(
            wikilinks(body),
            ["Data", "boat-race/modules/Util", "Diagram.png"]
        );
        let notes = vec![
            (1, "boat-race/Data".to_string(), "Data".to_string()),
            (2, "sky-islands/Data".to_string(), "Data".to_string()),
            (3, "boat-race/modules/Util".to_string(), "Util".to_string()),
            (4, "_shared/Lessons".to_string(), "Lessons".to_string()),
        ];
        assert_eq!(
            resolve_target("Data", Some("sky-islands/Shop"), &notes)
                .unwrap()
                .0,
            2
        );
        assert_eq!(
            resolve_target("data", Some("boat-race/x/y"), &notes)
                .unwrap()
                .0,
            1
        );
        assert_eq!(resolve_target("modules/Util", None, &notes).unwrap().0, 3);
        assert_eq!(resolve_target("lessons", None, &notes).unwrap().0, 4);
        assert!(resolve_target("Nope", None, &notes).is_none());
    }

    #[test]
    fn write_sync_search_read_related_remove() {
        let (conn, cfg, d) = setup();
        let env = cfg.default_environment().unwrap().clone();
        let w = write(
            &conn,
            &cfg,
            &env,
            &WriteNote {
                note: "Shop".into(),
                game: Some("boat-race".into()),
                kind: Some("system".into()),
                body: "# Shop\n\nSells boat skins. Prices live in [[Economy]]; saving uses [[Data saving]].".into(),
                tags: Some(vec!["#shop".into(), "economy".into()]),
                files: Some(vec!["src/server/Shop.server.luau".into()]),
                author: "agent:shop".into(),
                ..WriteNote::default()
            },
        )
        .unwrap();
        assert!(w.created);
        assert_eq!(w.path, "boat-race/Shop");
        assert!(d.path().join("_memory/boat-race/Shop.md").exists());
        // A note written by hand in Obsidian.
        std::fs::create_dir_all(d.path().join("_memory/_shared")).unwrap();
        std::fs::write(
            d.path().join("_memory/_shared/Data saving.md"),
            "---\nkind: lesson\n---\nAlways wrap DataStore calls in pcall with retries.\n",
        )
        .unwrap();
        let hits = search(
            &conn,
            &env,
            &Query {
                text: "boat skins".into(),
                ..Query::default()
            },
        )
        .unwrap();
        assert_eq!(hits[0].note.path, "boat-race/Shop");
        assert!(hits[0].snippet.contains("«"), "{}", hits[0].snippet);
        let hits = search(
            &conn,
            &env,
            &Query {
                text: "datastore".into(),
                kind: Some("lesson".into()),
                ..Query::default()
            },
        )
        .unwrap();
        assert_eq!(hits.len(), 1);

        let n = read(&conn, &cfg, &env, "Shop").unwrap();
        assert_eq!(n.kind.as_deref(), Some("system"));
        assert_eq!(n.tags, ["shop", "economy"]);
        assert_eq!(n.by.as_deref(), Some("agent:shop"));
        assert_eq!(n.links.len(), 1, "Data saving resolves");
        assert_eq!(n.unresolved, ["Economy"]);
        assert!(
            n.backlinks.iter().any(|b| b.path == "boat-race/Boat Race"),
            "listed by the game index"
        );
        let lesson = read(&conn, &cfg, &env, "data saving").unwrap();
        assert_eq!(lesson.backlinks[0].path, "boat-race/Shop");

        // The game index lists it.
        let idx = std::fs::read_to_string(d.path().join("_memory/boat-race/Boat Race.md")).unwrap();
        assert!(
            idx.contains("## Systems") && idx.contains("[[boat-race/Shop|Shop]]"),
            "{idx}"
        );

        let g = related(&conn, &env, "Data saving", 2, 50).unwrap();
        let paths: Vec<_> = g.nodes.iter().map(|n| n.note.path.as_str()).collect();
        assert_eq!(paths[0], "_shared/Data saving");
        assert!(paths.contains(&"boat-race/Shop"));
        // Index notes are not walked through (they link to everything), except from themselves.
        assert!(!paths.contains(&"boat-race/Boat Race"), "{paths:?}");
        let g = related(&conn, &env, "boat-race/Boat Race", 1, 50).unwrap();
        assert!(g.nodes.iter().any(|n| n.note.path == "boat-race/Shop"));

        // Append keeps the text; replace keeps the old version in history.
        write(
            &conn,
            &cfg,
            &env,
            &WriteNote {
                note: "Shop".into(),
                game: Some("boat-race".into()),
                body: "## 2026-12-05\nAdded a sale.".into(),
                append: true,
                author: "user".into(),
                ..WriteNote::default()
            },
        )
        .unwrap();
        let n = read(&conn, &cfg, &env, "boat-race/Shop").unwrap();
        assert!(n.body.contains("Sells boat skins") && n.body.contains("Added a sale"));
        assert_eq!(n.kind.as_deref(), Some("system"), "kept");
        let w = write(
            &conn,
            &cfg,
            &env,
            &WriteNote {
                note: "Shop".into(),
                game: Some("boat-race".into()),
                body: "Rewritten.".into(),
                author: "user".into(),
                ..WriteNote::default()
            },
        )
        .unwrap();
        assert!(!w.created);
        assert!(
            std::fs::read_to_string(w.previous.unwrap())
                .unwrap()
                .contains("Added a sale")
        );
        // Same title in another game: a new note there, not the boat one.
        let w = write(
            &conn,
            &cfg,
            &env,
            &WriteNote {
                note: "Shop".into(),
                game: Some("sky-islands".into()),
                body: "Island shop.".into(),
                author: "user".into(),
                ..WriteNote::default()
            },
        )
        .unwrap();
        assert_eq!(w.path, "sky-islands/Shop");

        // Edited by hand: picked up on the next call.
        std::fs::write(
            d.path().join("_memory/boat-race/Shop.md"),
            "---\nkind: system\n---\nHand edit about rafts.\n",
        )
        .unwrap();
        let hits = search(
            &conn,
            &env,
            &Query {
                text: "rafts".into(),
                ..Query::default()
            },
        )
        .unwrap();
        assert_eq!(hits.len(), 1);

        let kept = remove(&conn, &env, "boat-race/Shop").unwrap();
        assert!(kept.starts_with(d.path().join("_memory/.rovibe-history")));
        assert!(
            search(
                &conn,
                &env,
                &Query {
                    text: "rafts".into(),
                    ..Query::default()
                }
            )
            .unwrap()
            .is_empty()
        );

        assert!(note_path("../etc/passwd", None).is_err());
        assert_eq!(note_path("a:b", Some("g")).unwrap(), "g/a b");
        assert!(
            write(
                &conn,
                &cfg,
                &env,
                &WriteNote {
                    note: "X".into(),
                    kind: Some("poem".into()),
                    ..WriteNote::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn preview_is_one_clean_line() {
        assert_eq!(
            preview(
                "<!-- rovibe:scan:begin (x) -->\n# Shop\n\nSells   boat skins.\n<!-- rovibe:scan:end -->"
            ),
            "Shop Sells boat skins."
        );
        assert!(preview(&"word ".repeat(100)).ends_with('…'));
        assert_eq!(
            preview("…Rewards|Daily Rewards]] uses [[boat-race/modules/Da"),
            "…Rewards|Daily Rewards]] uses Da".replace("…Rewards|Daily Rewards]]", "Daily Rewards")
        );
    }

    #[test]
    fn briefing_has_index_and_lessons() {
        let (conn, cfg, _d) = setup();
        let env = cfg.default_environment().unwrap().clone();
        assert!(briefing(&conn, &cfg, "boat-race", 3000).unwrap().is_none());
        write(
            &conn,
            &cfg,
            &env,
            &WriteNote {
                note: "No pcall-less saves".into(),
                kind: Some("lesson".into()),
                body: "DataStore calls fail under load: always retry.".into(),
                author: "user".into(),
                ..WriteNote::default()
            },
        )
        .unwrap();
        write(
            &conn,
            &cfg,
            &env,
            &WriteNote {
                note: "Round loop".into(),
                game: Some("boat-race".into()),
                kind: Some("system".into()),
                body: "Rounds last 3 minutes.".into(),
                author: "user".into(),
                ..WriteNote::default()
            },
        )
        .unwrap();
        let b = briefing(&conn, &cfg, "boat-race", 3000).unwrap().unwrap();
        assert!(b.contains("Game memory: Boat Race"));
        assert!(b.contains("[[boat-race/Round loop|Round loop]]"));
        assert!(b.contains("DataStore calls fail under load"));
        assert!(b.contains("memory_search"));
        assert!({
            let short = briefing(&conn, &cfg, "boat-race", 300).unwrap().unwrap();
            short.chars().count() <= 300
                && short.contains("…")
                && short.trim_end().ends_with("(what, where, why).")
        });
    }

    #[test]
    fn obsidian_link() {
        let env = Environment::new("main", "/r");
        assert_eq!(
            obsidian_uri(&env, "boat-race/Data saving"),
            "obsidian://open?vault=_memory&file=boat-race%2FData%20saving"
        );
    }
}

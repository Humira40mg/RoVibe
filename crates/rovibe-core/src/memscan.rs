//! `rovibe memory scan` (plan §6.6): one note per script module of a game, with its `require()` /
//! `import` graph as links, so the vault holds a real dependency map of each game.
//!
//! Module notes live in `<vault>/<game>/modules/`. RoVibe only rewrites the marked block it writes;
//! anything a person or an agent adds around it stays. A module whose file is gone loses its note
//! when nobody wrote in it, otherwise the note is marked `missing`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::Context;
use rusqlite::Connection;
use serde::Serialize;

use crate::config::{Config, Environment};
use crate::memory::{self, FmValue, FrontMatter, link_to, replace_block, split_note};

const BEGIN: &str =
    "<!-- rovibe:scan:begin (written by `rovibe memory scan`, edits inside are replaced) -->";
const END: &str = "<!-- rovibe:scan:end -->";
const SKIP_DIRS: [&str; 7] = [
    "node_modules",
    "out",
    "Packages",
    "DevPackages",
    "ServerPackages",
    "include",
    "target",
];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Module {
    /// Name other code uses for it (file stem, or the folder of an `init` file).
    pub name: String,
    /// Note title (the name, with its folder when two modules share it).
    pub title: String,
    /// Path relative to the code folder.
    pub file: String,
    pub role: &'static str,
    pub lines: usize,
    pub requires: Vec<String>,
    pub api: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct ScanReport {
    pub game: String,
    pub language: String,
    pub modules: usize,
    pub links: usize,
    /// Required names that match no module of the game (packages, services…).
    pub external: Vec<String>,
    pub written: usize,
    pub removed: usize,
    pub missing: usize,
}

fn is_source(p: &Path) -> Option<&'static str> {
    let n = p.file_name()?.to_str()?;
    if n.ends_with(".d.ts") {
        return None;
    }
    if n.ends_with(".luau") || n.ends_with(".lua") {
        Some("luau")
    } else if n.ends_with(".ts") || n.ends_with(".tsx") {
        Some("ts")
    } else {
        None
    }
}

fn sources(code: &Path) -> Vec<(PathBuf, &'static str)> {
    let mut out = vec![];
    let mut stack = vec![code.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
            } else if let Some(l) = is_source(&p) {
                out.push((p, l));
            }
        }
    }
    out.sort();
    out
}

/// `Shop.server.luau` → (`Shop`, server script); `init.client.luau` → (folder name, client script).
fn module_name(p: &Path) -> (String, &'static str) {
    let file = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let mut stem = file;
    for ext in [".luau", ".lua", ".tsx", ".ts"] {
        if let Some(s) = stem.strip_suffix(ext) {
            stem = s;
            break;
        }
    }
    let (stem, role) = if let Some(s) = stem.strip_suffix(".server") {
        (s, "server script")
    } else if let Some(s) = stem.strip_suffix(".client") {
        (s, "client script")
    } else {
        (stem, "module")
    };
    let name = if stem == "init" || stem == "index" {
        p.parent()
            .and_then(|d| d.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| stem.to_string())
    } else {
        stem.to_string()
    };
    (name, role)
}

/// The instance name at the end of a Luau path expression: `script.Parent.Data`,
/// `RS:WaitForChild("Data")`, `Shared["Data"]`.
fn last_segment(expr: &str) -> Option<String> {
    let e = expr.trim().trim_end_matches(')').trim();
    // String index or call: take the last quoted string.
    if e.ends_with('"') || e.ends_with('\'') || e.ends_with(']') {
        let e = e.trim_end_matches(']').trim();
        let q = e.chars().last()?;
        let inner = &e[..e.len() - 1];
        let start = inner.rfind(q)?;
        let s = &inner[start + 1..];
        return (!s.is_empty()).then(|| s.to_string());
    }
    let seg = e.rsplit(['.', ':']).next()?.trim();
    (!seg.is_empty() && seg.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| seg.to_string())
}

/// The argument of every `require(...)` call, with balanced parentheses.
fn require_args(src: &str) -> Vec<String> {
    let mut out = vec![];
    let mut rest = src;
    while let Some(i) = rest.find("require") {
        let before_ok = rest[..i]
            .chars()
            .last()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.' || c == ':'));
        let after = &rest[i + 7..];
        let trimmed = after.trim_start();
        if before_ok && trimmed.starts_with('(') {
            let open = after.len() - trimmed.len();
            let mut depth = 0;
            let mut end = None;
            for (j, c) in after[open..].char_indices() {
                match c {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(open + j);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(e) = end {
                out.push(after[open + 1..e].trim().to_string());
                rest = &after[e..];
                continue;
            }
        }
        rest = after;
    }
    out
}

fn strip_comments_luau(src: &str) -> String {
    let mut out = String::new();
    let mut in_block = false;
    for line in src.lines() {
        let mut l = line;
        if in_block {
            match l.find("]]") {
                Some(i) => {
                    l = &l[i + 2..];
                    in_block = false;
                }
                None => continue,
            }
        }
        if let Some(i) = l.find("--[[") {
            out.push_str(&l[..i]);
            in_block = !l[i..].contains("]]");
            out.push('\n');
            continue;
        }
        match l.find("--") {
            Some(i) => out.push_str(&l[..i]),
            None => out.push_str(l),
        }
        out.push('\n');
    }
    out
}

/// Names a Luau file requires, and the functions it exposes (`function M.name`, `function M:name`).
pub fn luau_deps(src: &str) -> (Vec<String>, Vec<String>) {
    let (req, api) = luau_requires(src);
    (req.into_iter().map(|r| r.0).collect(), api)
}

/// The instance names along a path expression (`ReplicatedStorage.Shared.Util` → those three).
fn segments(expr: &str) -> Vec<String> {
    expr.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Hint marking a `script.X` require (not a path word: those are alphanumeric).
const CHILD: &str = "<child>";

/// Like `luau_deps`, with the words of each require path (to tell same-named modules apart).
fn luau_requires(src: &str) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    let code = strip_comments_luau(src);
    // `local X = <expr>` so that `require(X)` can be followed back.
    let mut locals: BTreeMap<String, String> = BTreeMap::new();
    for line in code.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("local ") {
            if let Some((name, expr)) = rest.split_once('=') {
                let name = name.trim();
                if name.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && !expr.contains("require")
                {
                    locals.insert(name.to_string(), expr.trim().to_string());
                }
            }
        }
    }
    let mut req: Vec<(String, Vec<String>)> = vec![];
    for a in require_args(&code) {
        // A plain variable (or one at the head of the path): use what it was set to.
        let head: String = a
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_')
            .collect();
        let expr = match locals.get(&head) {
            Some(e) => format!("{e}{}", &a[head.len()..]),
            None => a,
        };
        if let Some(s) = last_segment(&expr) {
            if s != "Parent" && !req.iter().any(|r| r.0 == s) {
                let lower = s.to_lowercase();
                let words = segments(&expr);
                // `script.X`: a child of this script, which only a folder module (init) has.
                let child = words.first().is_some_and(|w| w == "script")
                    && words.get(1).is_some_and(|w| w != "parent");
                let mut hints: Vec<String> = words
                    .into_iter()
                    .filter(|w| {
                        *w != lower
                            && ![
                                "script",
                                "parent",
                                "game",
                                "waitforchild",
                                "findfirstchild",
                                "getservice",
                            ]
                            .contains(&w.as_str())
                    })
                    .collect();
                if child {
                    hints.push(CHILD.to_string());
                }
                req.push((s, hints));
            }
        }
    }
    let mut api = vec![];
    for line in code.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("function ") {
            let sig = rest.split('(').next().unwrap_or("").trim();
            if sig.contains(['.', ':']) && !api.contains(&sig.to_string()) {
                api.push(sig.to_string());
            }
        }
    }
    (req, api)
}

/// Imports of a TypeScript file (module specifiers) and its exported names.
pub fn ts_deps(src: &str) -> (Vec<String>, Vec<String>) {
    let mut req = vec![];
    let mut api = vec![];
    for line in src.lines() {
        let t = line.trim();
        if t.starts_with("//") {
            continue;
        }
        if t.starts_with("import ") || t.starts_with("export ") && t.contains(" from ") {
            if let Some(i) = t.rfind(" from ") {
                let spec = t[i + 6..]
                    .trim()
                    .trim_end_matches(';')
                    .trim_matches(['"', '\'']);
                if !spec.is_empty() && !req.contains(&spec.to_string()) {
                    req.push(spec.to_string());
                }
            }
        }
        if let Some(rest) = t.strip_prefix("export ") {
            let rest = rest
                .trim_start_matches("default ")
                .trim_start_matches("abstract ");
            for kw in [
                "function ",
                "class ",
                "const ",
                "let ",
                "interface ",
                "type ",
                "enum ",
                "namespace ",
            ] {
                if let Some(r) = rest.strip_prefix(kw) {
                    let name: String = r
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if !name.is_empty() && !api.contains(&name) {
                        api.push(name);
                    }
                }
            }
        }
    }
    (req, api)
}

/// Reads the modules of a code folder and resolves their dependencies to module titles.
pub fn read_modules(code: &Path) -> anyhow::Result<(String, Vec<Module>, BTreeSet<String>)> {
    let files = sources(code);
    let luau = files.iter().filter(|f| f.1 == "luau").count();
    let ts = files.len() - luau;
    let lang = if ts > luau { "ts" } else { "luau" };
    let files: Vec<_> = files.into_iter().filter(|f| f.1 == lang).collect();
    // Raw entries: (name, role, rel, lines, raw requires, api, abs).
    let mut raw = vec![];
    for (p, _) in &files {
        let src = std::fs::read_to_string(p).unwrap_or_default();
        let (name, role) = module_name(p);
        let (req, api): (Vec<(String, Vec<String>)>, Vec<String>) = if lang == "ts" {
            let (r, a) = ts_deps(&src);
            (r.into_iter().map(|x| (x, vec![])).collect(), a)
        } else {
            luau_requires(&src)
        };
        let rel = p
            .strip_prefix(code)
            .unwrap_or(p)
            .to_string_lossy()
            .replace('\\', "/");
        raw.push((name, role, rel, src.lines().count(), req, api, p.clone()));
    }
    // Titles: the name, or `Name (folder)` when several modules share it.
    let mut count: BTreeMap<String, usize> = BTreeMap::new();
    for r in &raw {
        *count.entry(r.0.to_lowercase()).or_default() += 1;
    }
    type Raw = (
        String,
        &'static str,
        String,
        usize,
        Vec<(String, Vec<String>)>,
        Vec<String>,
        PathBuf,
    );
    let title_of = |r: &Raw| {
        if count[&r.0.to_lowercase()] > 1 {
            let dir = Path::new(&r.2)
                .parent()
                .and_then(|d| {
                    // For an init file the folder is the name: show its parent.
                    let d = if module_name(&r.6).0 == r.0
                        && r.6.file_stem().is_some_and(|s| {
                            s.to_string_lossy().starts_with("init")
                                || s.to_string_lossy().starts_with("index")
                        }) {
                        d.parent()?
                    } else {
                        d
                    };
                    d.file_name().map(|n| n.to_string_lossy().into_owned())
                })
                .unwrap_or_else(|| "root".into());
            memory::clean_title(&format!("{} ({dir})", r.0))
        } else {
            memory::clean_title(&r.0)
        }
    };
    let titles: Vec<String> = raw.iter().map(title_of).collect();
    let mut external = BTreeSet::new();
    let mut modules = vec![];
    for (i, r) in raw.iter().enumerate() {
        let dir = Path::new(&r.2)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mut deps = vec![];
        for (q, hints) in &r.4 {
            let target = if lang == "ts" {
                resolve_ts(
                    q,
                    &r.6,
                    code,
                    &raw.iter().map(|x| x.6.clone()).collect::<Vec<_>>(),
                )
            } else {
                // Same name: prefer the one whose folders the require path names, then the closest.
                let is_init =
                    r.6.file_stem()
                        .is_some_and(|s| s.to_string_lossy().starts_with("init"));
                let child_only = hints.iter().any(|h| h == CHILD);
                let cands: Vec<usize> = raw
                    .iter()
                    .enumerate()
                    .filter(|(j, x)| *j != i && x.0.eq_ignore_ascii_case(q))
                    .filter(|(_, x)| {
                        !child_only || (is_init && Path::new(&x.2).starts_with(&dir) && x.2 != r.2)
                    })
                    .map(|(j, _)| j)
                    .collect();
                cands.iter().copied().min_by_key(|j| {
                    let other = Path::new(&raw[*j].2)
                        .parent()
                        .map(Path::to_path_buf)
                        .unwrap_or_default();
                    let words: Vec<String> = other
                        .components()
                        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
                        .collect();
                    let named = hints.iter().filter(|h| words.contains(h)).count();
                    let common = dir
                        .components()
                        .zip(other.components())
                        .take_while(|(a, b)| a == b)
                        .count();
                    (usize::MAX - named, usize::MAX - common, raw[*j].2.clone())
                })
            };
            match target {
                Some(j) => {
                    if !deps.contains(&titles[j]) {
                        deps.push(titles[j].clone());
                    }
                }
                None => {
                    external.insert(q.clone());
                }
            }
        }
        modules.push(Module {
            name: r.0.clone(),
            title: titles[i].clone(),
            file: r.2.clone(),
            role: r.1,
            lines: r.3,
            requires: deps,
            api: r.5.clone(),
        });
    }
    Ok((lang.to_string(), modules, external))
}

/// `./shop`, `../shared/data`, `shared/data` (path from a source root) → index in `all`.
fn resolve_ts(spec: &str, from: &Path, code: &Path, all: &[PathBuf]) -> Option<usize> {
    if spec.starts_with('@') {
        return None;
    }
    let strip = |p: &Path| -> String {
        let s = p.to_string_lossy().replace('\\', "/");
        let s = s
            .trim_end_matches(".tsx")
            .trim_end_matches(".ts")
            .to_string();
        s.trim_end_matches("/index").to_string()
    };
    let wanted = if spec.starts_with('.') {
        let base = from.parent()?.join(spec);
        // Normalise `..` without touching the disk.
        let mut parts: Vec<String> = vec![];
        for c in base.components() {
            match c {
                std::path::Component::ParentDir => {
                    parts.pop();
                }
                std::path::Component::CurDir => {}
                o => parts.push(o.as_os_str().to_string_lossy().into_owned()),
            }
        }
        let joined = parts.join("/");
        let joined = if base.is_absolute() && !joined.starts_with('/') {
            format!("/{}", joined.trim_start_matches('/'))
        } else {
            joined
        };
        strip(Path::new(&joined))
    } else {
        spec.trim_end_matches('/').to_string()
    };
    let wanted = wanted.replace("//", "/");
    all.iter()
        .enumerate()
        .filter(|(_, p)| {
            let s = strip(p);
            if spec.starts_with('.') {
                s == wanted
            } else {
                let rel = strip(p.strip_prefix(code).unwrap_or(p));
                rel.ends_with(&format!("/{wanted}")) || rel == wanted
            }
        })
        .map(|(i, _)| i)
        .next()
}

fn module_body(m: &Module, game_index: &str, slug: &str) -> String {
    let mut s = format!(
        "{} of {} · `{}` · {} lines\n",
        match m.role {
            "server script" => "Server script",
            "client script" => "Client script",
            _ => "Module",
        },
        link_to(game_index),
        m.file,
        m.lines
    );
    if !m.requires.is_empty() {
        s.push_str(&format!(
            "\n**Requires:** {}\n",
            m.requires
                .iter()
                .map(|t| link_to(&format!("{slug}/modules/{t}")))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if !m.api.is_empty() {
        let shown: Vec<String> = m.api.iter().take(30).map(|a| format!("`{a}`")).collect();
        s.push_str(&format!(
            "\n**API:** {}{}\n",
            shown.join(", "),
            if m.api.len() > 30 { ", …" } else { "" }
        ));
    }
    s
}

/// Scans a game's code folder and writes its module notes and its `Modules` list.
pub fn scan(conn: &Connection, cfg: &Config, game: &str) -> anyhow::Result<ScanReport> {
    let g = crate::games::get(conn, game)?;
    let env: &Environment = cfg
        .environment(&g.environment)
        .with_context(|| format!("environment « {} » does not exist", g.environment))?;
    let code = crate::games::folders(cfg, &g)
        .get("code")
        .cloned()
        .filter(|p| p.is_dir())
        .with_context(|| format!("« {} » has no code folder on disk", g.slug))?;
    let (language, modules, external) = read_modules(&code)?;
    let root = memory::vault(env);
    let dir = root.join(&g.slug).join("modules");
    let index = memory::index_path(&g);
    let mut rep = ScanReport {
        game: g.slug.clone(),
        language,
        modules: modules.len(),
        links: modules.iter().map(|m| m.requires.len()).sum(),
        external: external.into_iter().collect(),
        ..ScanReport::default()
    };
    let mut keep = BTreeSet::new();
    for m in &modules {
        let file = dir.join(format!("{}.md", m.title));
        keep.insert(file.clone());
        let old = std::fs::read_to_string(&file).ok();
        let (mut fm, body) = old.as_deref().map(split_note).unwrap_or_default();
        fm.set("game", FmValue::Scalar(g.slug.clone()));
        fm.set("kind", FmValue::Scalar("module".into()));
        fm.set("files", FmValue::List(vec![m.file.clone()]));
        fm.set("generated", FmValue::Scalar("rovibe-scan".into()));
        fm.remove("missing");
        let new_body = replace_block(&body, BEGIN, END, &module_body(m, &index, &g.slug));
        let text = memory::join_note(&fm, &new_body);
        if old.as_deref() != Some(text.as_str()) {
            std::fs::create_dir_all(&dir)?;
            crate::util::write_atomic(&file, text.as_bytes())?;
            rep.written += 1;
        }
    }
    // Notes of modules that are gone.
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "md") || keep.contains(&p) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let (mut fm, body) = split_note(&text);
            if fm.scalar("generated").is_none() {
                continue; // written by someone: not ours to touch
            }
            let outside = match (body.find(BEGIN), body.find(END)) {
                (Some(a), Some(b)) => format!("{}{}", &body[..a], &body[b + END.len()..]),
                _ => body.clone(),
            };
            if outside.trim().is_empty() {
                std::fs::remove_file(&p)?;
                rep.removed += 1;
            } else if fm.scalar("missing").is_none() {
                fm.set("missing", FmValue::Raw("true".into()));
                let b = replace_block(
                    &body,
                    BEGIN,
                    END,
                    "The file of this module no longer exists.",
                );
                crate::util::write_atomic(&p, memory::join_note(&fm, &b).as_bytes())?;
                rep.missing += 1;
            }
        }
    }
    // The list of modules, by folder.
    let mut by_dir: BTreeMap<String, Vec<&Module>> = BTreeMap::new();
    for m in &modules {
        let d = Path::new(&m.file)
            .parent()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        by_dir.entry(d).or_default().push(m);
    }
    let mut list = format!(
        "Code of {} ({} modules, {} links between them).\n",
        link_to(&index),
        rep.modules,
        rep.links
    );
    for (d, ms) in &by_dir {
        list.push_str(&format!(
            "\n### `{}`\n\n",
            if d.is_empty() { "." } else { d }
        ));
        for m in ms {
            list.push_str(&format!(
                "- {} ({})\n",
                link_to(&format!("{}/modules/{}", g.slug, m.title)),
                m.role
            ));
        }
    }
    if !rep.external.is_empty() {
        list.push_str(&format!(
            "\nOutside this game's code: {}\n",
            rep.external
                .iter()
                .map(|e| format!("`{e}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    let mfile = root.join(&g.slug).join("Modules.md");
    let old = std::fs::read_to_string(&mfile).ok();
    let (mut fm, body) = old.as_deref().map(split_note).unwrap_or_default();
    fm.set("game", FmValue::Scalar(g.slug.clone()));
    fm.set("kind", FmValue::Scalar("index".into()));
    fm.set("generated", FmValue::Scalar("rovibe-scan".into()));
    let text = memory::join_note(&fm, &replace_block(&body, BEGIN, END, &list));
    if old.as_deref() != Some(text.as_str()) {
        std::fs::create_dir_all(root.join(&g.slug))?;
        crate::util::write_atomic(&mfile, text.as_bytes())?;
    }
    memory::refresh_game_index(conn, cfg, env, &g.slug)?;
    memory::sync(conn, env)?;
    let _ = FrontMatter::default();
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luau_requires() {
        let src = r#"
local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Shared = ReplicatedStorage:WaitForChild("Shared")
local Data = require(script.Parent.Data)
local Prices = require(Shared:WaitForChild("Prices"))
local Util = require(ReplicatedStorage.Shared["Util"])
local Knit = require(ReplicatedStorage.Packages.Knit)
-- local Old = require(script.Old)
--[[ require(script.Older) ]]
local Cfg = Shared.Config
local C = require(Cfg)
local M = {}
function M.buy(player, item) end
function M:open() end
local function helper() end
return M
"#;
        let (req, api) = luau_deps(src);
        assert_eq!(req, ["Data", "Prices", "Util", "Knit", "Config"]);
        assert_eq!(api, ["M.buy", "M:open"]);
    }

    #[test]
    fn script_children_only_for_folder_modules() {
        let d = tempfile::tempdir().unwrap();
        for (p, s) in [
            (
                "src/Util/init.luau",
                "local H = require(script.Helpers)\nreturn {}\n",
            ),
            ("src/Util/Helpers.luau", "return {}\n"),
            ("src/Store.luau", "return require(script.Helpers)\n"),
            ("src/Helpers.luau", "return {}\n"),
        ] {
            let f = d.path().join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, s).unwrap();
        }
        let (_, mods, external) = read_modules(d.path()).unwrap();
        let util = mods.iter().find(|m| m.name == "Util").unwrap();
        assert_eq!(util.requires, ["Helpers (Util)"]);
        // A plain file has no children: not its sibling.
        let store = mods.iter().find(|m| m.name == "Store").unwrap();
        assert!(store.requires.is_empty(), "{:?}", store.requires);
        assert!(external.contains("Helpers"));
    }

    #[test]
    fn ts_imports() {
        let src = "import { Players } from \"@rbxts/services\";\nimport { Data } from \"./data\";\nimport Prices from '../shared/prices';\nexport class Shop {}\nexport function buy() {}\nexport const PRICE = 3;";
        let (req, api) = ts_deps(src);
        assert_eq!(req, ["@rbxts/services", "./data", "../shared/prices"]);
        assert_eq!(api, ["Shop", "buy", "PRICE"]);
    }

    #[test]
    fn scan_writes_module_notes_and_keeps_edits() {
        let (conn, cfg, d) = crate::memory::tests::setup();
        let code = d.path().join("Boat Race/code/src");
        for (p, s) in [
            (
                "server/Shop.server.luau",
                "local Data = require(script.Parent.Data)\nlocal Util = require(game.ReplicatedStorage.Shared.Util)\n",
            ),
            (
                "server/Data.luau",
                "local M = {}\nfunction M.load() end\nreturn M\n",
            ),
            ("shared/Util/init.luau", "return {}\n"),
            ("client/Util.luau", "return {}\n"),
            (
                "client/Hud.client.luau",
                "local Util = require(script.Parent.Util)\n",
            ),
        ] {
            let f = code.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, s).unwrap();
        }
        let rep = scan(&conn, &cfg, "boat-race").unwrap();
        assert_eq!(rep.modules, 5);
        assert_eq!(rep.links, 3);
        let vault = d.path().join("_memory/boat-race");
        let shop = std::fs::read_to_string(vault.join("modules/Shop.md")).unwrap();
        assert!(
            shop.contains("Server script of [[boat-race/Boat Race|Boat Race]]"),
            "{shop}"
        );
        assert!(shop.contains("[[boat-race/modules/Data|Data]]"));
        assert!(
            shop.contains("[[boat-race/modules/Util (shared)|Util (shared)]]"),
            "{shop}"
        );
        let hud = std::fs::read_to_string(vault.join("modules/Hud.md")).unwrap();
        assert!(
            hud.contains("[[boat-race/modules/Util (client)|Util (client)]]"),
            "closest folder wins: {hud}"
        );
        assert!(
            std::fs::read_to_string(vault.join("modules/Data.md"))
                .unwrap()
                .contains("`M.load`")
        );
        let idx = std::fs::read_to_string(vault.join("Boat Race.md")).unwrap();
        assert!(idx.contains("[[boat-race/Modules|Modules]]"), "{idx}");

        // Someone writes in a module note; the file goes away: the note is kept, marked missing.
        let f = vault.join("modules/Data.md");
        let t = std::fs::read_to_string(&f).unwrap();
        std::fs::write(&f, format!("{t}\nLoads with retries since the outage.\n")).unwrap();
        std::fs::remove_file(code.join("server/Data.luau")).unwrap();
        std::fs::remove_file(code.join("client/Hud.client.luau")).unwrap();
        let rep = scan(&conn, &cfg, "boat-race").unwrap();
        assert_eq!((rep.missing, rep.removed), (1, 1));
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(t.contains("missing: true") && t.contains("Loads with retries"));
        assert!(!vault.join("modules/Hud.md").exists());
        // Rescan without changes writes nothing.
        assert_eq!(scan(&conn, &cfg, "boat-race").unwrap().written, 0);
        // The graph is in the index.
        let env = cfg.default_environment().unwrap().clone();
        let n = crate::memory::read(&conn, &cfg, &env, "boat-race/modules/Shop").unwrap();
        assert!(n.links.iter().any(|l| l.title == "Util (shared)"));
    }
}

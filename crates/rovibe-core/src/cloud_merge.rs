//! Bringing work found only in the place on Roblox into the game's sources, instead of erasing it.
//!
//! [`crate::drift`] finds what the cloud place holds that the place about to be sent does not (instances
//! added there since RoVibe's last upload, properties and scripts changed there). [`merge`] puts that
//! work into the world file (and the code folder for scripts Rojo owns), as a three-way merge between
//! RoVibe's last upload (the base), the newest cloud version and the world:
//!
//! - an instance added in the cloud is copied, with everything in it, under the same parent in the world;
//! - a property changed in the cloud is set in the world, unless the world changed it too (then the world
//!   keeps its own: a conflict, reported);
//! - a script edited in the cloud is written to its file in the code folder (or into the world when Rojo
//!   does not own it), unless that file changed too;
//! - a script added in the cloud under a folder Rojo owns becomes a new file next to its siblings.
//!
//! Nothing is deleted. What cannot be placed (its parent is missing or ambiguous in the world) is reported
//! and still blocks the upload. [`pull`] does all of it for a game: backup, merge, write, and a journal entry
//! that makes the merged cloud version the new base when nothing was left out.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Context;
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{InstanceBuilder, WeakDom, ustr};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::drift::{
    Index, Lost, SKIP_SERVICES, VOLATILE, canon, display_path, index, is_script_class, parent_key,
};

/// Journal action: cloud work was merged into the world (its `version`, when everything was, is the new
/// base of [`crate::drift::check`]).
pub const MERGED_ACTION: &str = "cloud.merged";

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Merged {
    /// Instances added under the world's existing parents (`Workspace/Boats/Skiff`), with how many
    /// instances each brought.
    pub added: Vec<(String, usize)>,
    /// Instances whose properties were set from the cloud (path, property names).
    pub changed: Vec<(String, Vec<String>)>,
    /// Scripts written to the code folder (path in the place, file).
    pub scripts_to_code: Vec<(String, PathBuf)>,
    /// Changed in both the cloud and the world: the world kept its own.
    pub conflicts: Vec<String>,
    /// Could not be placed (parent missing or ambiguous, file unknown).
    pub skipped: Vec<String>,
    /// Files to write in the code folder (applied by [`pull`]).
    #[serde(skip)]
    pub code_writes: Vec<(PathBuf, String)>,
}

impl Merged {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.changed.is_empty() && self.code_writes.is_empty()
    }

    /// Instances brought into the world, and scripts into the code.
    pub fn count(&self) -> usize {
        self.added.iter().map(|a| a.1).sum::<usize>() + self.changed.len() + self.code_writes.len()
    }

    pub fn summary(&self) -> String {
        let mut parts = vec![];
        let added: usize = self.added.iter().map(|a| a.1).sum();
        if added > 0 {
            parts.push(format!("{added} instance{} added", plural(added)));
        }
        if !self.changed.is_empty() {
            parts.push(format!(
                "{} changed",
                count_of(self.changed.len(), "instance")
            ));
        }
        if !self.code_writes.is_empty() {
            parts.push(format!(
                "{} written to the code folder",
                count_of(self.code_writes.len(), "script")
            ));
        }
        if !self.conflicts.is_empty() {
            parts.push(format!(
                "{} kept as the world has {}",
                count_of(self.conflicts.len(), "change"),
                if self.conflicts.len() > 1 {
                    "them"
                } else {
                    "it"
                }
            ));
        }
        if parts.is_empty() {
            "nothing to bring in".into()
        } else {
            parts.join(", ")
        }
    }
}

fn plural(n: usize) -> &'static str {
    if n > 1 { "s" } else { "" }
}

fn count_of(n: usize, what: &str) -> String {
    format!("{n} {what}{}", plural(n))
}

// ------------------------------------------------------------------------------------ the code folder

/// Where Rojo takes each script from, and which folder holds the files of each instance it owns
/// (from `rojo sourcemap`). Keys are those of [`crate::drift`]'s index (`Parent<Class>/Name<Script*>`).
#[derive(Debug, Default, Clone)]
pub struct CodeMap {
    pub script_files: HashMap<String, PathBuf>,
    pub dirs: HashMap<String, PathBuf>,
    /// `luau` or `lua`, as the project's files are named.
    pub ext: String,
}

#[derive(Deserialize)]
struct SourceNode {
    name: String,
    #[serde(rename = "className")]
    class_name: String,
    #[serde(default, rename = "filePaths")]
    file_paths: Vec<PathBuf>,
    #[serde(default)]
    children: Vec<SourceNode>,
}

fn is_lua(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "luau" || e == "lua")
}

fn is_init(p: &Path) -> bool {
    p.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("init."))
}

impl CodeMap {
    /// From the JSON `rojo sourcemap` prints; relative paths are taken from `root` (the project's folder).
    pub fn from_sourcemap(json: &str, root: &Path) -> anyhow::Result<CodeMap> {
        let top: SourceNode = serde_json::from_str(json).context("unexpected rojo sourcemap")?;
        let mut m = CodeMap::default();
        fn own_dir(n: &SourceNode, root: &Path) -> Option<PathBuf> {
            if let Some(init) = n.file_paths.iter().find(|p| is_lua(p) && is_init(p)) {
                return Some(root.join(init).parent()?.to_path_buf());
            }
            for c in &n.children {
                if let Some(f) = c.file_paths.iter().find(|p| is_lua(p) && !is_init(p)) {
                    return Some(root.join(f).parent()?.to_path_buf());
                }
                if let Some(d) = own_dir(c, root) {
                    return Some(d.parent()?.to_path_buf());
                }
            }
            None
        }
        fn walk(
            n: &SourceNode,
            parent: &str,
            root: &Path,
            m: &mut CodeMap,
            counts: &mut (i32, i32),
        ) {
            let class = if is_script_class(&n.class_name) {
                "Script*"
            } else {
                n.class_name.as_str()
            };
            let key = if parent.is_empty() {
                format!("{}<{class}>", n.name)
            } else {
                format!("{parent}/{}<{class}>", n.name)
            };
            if let Some(f) = n.file_paths.iter().find(|p| is_lua(p)) {
                if f.extension().is_some_and(|e| e == "lua") {
                    counts.1 += 1;
                } else {
                    counts.0 += 1;
                }
                if is_script_class(&n.class_name) {
                    m.script_files.insert(key.clone(), root.join(f));
                }
            }
            if let Some(d) = own_dir(n, root) {
                m.dirs.insert(key.clone(), d);
            }
            for c in &n.children {
                walk(c, &key, root, m, counts);
            }
        }
        let mut counts = (0, 0);
        // The DataModel itself is not part of the keys.
        for c in &top.children {
            walk(c, "", root, &mut m, &mut counts);
        }
        m.ext = if counts.1 > counts.0 { "lua" } else { "luau" }.into();
        Ok(m)
    }

    /// `rojo sourcemap` of the project; None when Rojo is missing or fails, or the project is
    /// roblox-ts (its Luau files are compiled from TypeScript and would be overwritten).
    pub fn of_project(cfg: &crate::Config, project: &Path) -> Option<CodeMap> {
        let root = project.parent()?;
        if root.join("tsconfig.json").exists() {
            return None;
        }
        let rojo = crate::util::find_program(&cfg.studio.rojo)?;
        let o = std::process::Command::new(rojo)
            .arg("sourcemap")
            .arg(project)
            .current_dir(root)
            .output()
            .ok()?;
        if !o.status.success() {
            return None;
        }
        CodeMap::from_sourcemap(&String::from_utf8_lossy(&o.stdout), root).ok()
    }
}

// ------------------------------------------------------------------------------------ the merge

fn same(a: Option<&Variant>, b: Option<&Variant>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x == y || canon(x) == canon(y),
        (None, None) => true,
        _ => false,
    }
}

fn source_of(i: &rbx_dom_weak::Instance) -> Option<&str> {
    match i.properties.get(&ustr("Source")) {
        Some(Variant::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

/// Text compared without line-ending and trailing-newline differences (Rojo, Studio and editors differ).
fn same_text(a: &str, b: &str) -> bool {
    let n = |s: &str| s.replace("\r\n", "\n").trim_end().to_string();
    n(a) == n(b)
}

/// A comparable fingerprint of an instance: class, name and its non-volatile properties.
fn fingerprint(dom: &WeakDom, r: Ref) -> String {
    let Some(i) = dom.get_by_ref(r) else {
        return String::new();
    };
    let mut props: Vec<String> = i
        .properties
        .iter()
        .filter(|(k, v)| {
            !VOLATILE.contains(&k.as_str()) && !matches!(v, Variant::Ref(_) | Variant::UniqueId(_))
        })
        .map(|(k, v)| format!("{k}={}", canon(v)))
        .collect();
    props.sort();
    format!(
        "{}|{}|{}|{}",
        i.class,
        i.name,
        i.children().len(),
        props.join(";")
    )
}

/// Which of the cloud's instances at `key` are the `n` added ones: those matching none of `others`
/// (the base's and the world's instances there), in order.
fn pick_added(
    cloud: &WeakDom,
    cix: &Index,
    others: &[(&WeakDom, &Index)],
    key: &str,
    n: usize,
) -> Vec<Ref> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    for (dom, ix) in others {
        let mut here: HashMap<String, usize> = HashMap::new();
        for r in ix.all.get(key).into_iter().flatten() {
            *here.entry(fingerprint(dom, *r)).or_default() += 1;
        }
        for (k, v) in here {
            let e = seen.entry(k).or_default();
            *e = (*e).max(v);
        }
    }
    let mut picked = vec![];
    let all = cix.all.get(key).cloned().unwrap_or_default();
    for r in &all {
        let f = fingerprint(cloud, *r);
        match seen.get_mut(&f) {
            Some(k) if *k > 0 => *k -= 1,
            _ => picked.push(*r),
        }
    }
    // Same fingerprints everywhere (only their contents differ): the last ones.
    if picked.len() < n {
        for r in all.iter().rev() {
            if picked.len() >= n {
                break;
            }
            if !picked.contains(r) {
                picked.push(*r);
            }
        }
    }
    picked.truncate(n);
    picked
}

fn script_suffix(class: &str) -> &'static str {
    match class {
        "Script" => ".server",
        "LocalScript" => ".client",
        _ => "",
    }
}

/// Puts into `world` (and `code`) the work `cloud` has since `base` that `sent` (the world with its code,
/// as it would be uploaded) does not have. `world` is the world file as it is on disk (without the code
/// Rojo owns).
pub fn merge(
    base: &WeakDom,
    cloud: &WeakDom,
    sent: &WeakDom,
    world: &mut WeakDom,
    code: Option<&CodeMap>,
) -> Merged {
    let (b, c, s) = (index(base), index(cloud), index(sent));
    let mut out = Merged::default();
    let get = |ix: &Index, k: &str| ix.count.get(k).copied().unwrap_or(0);

    // ---- Instances added in the cloud, at their highest missing ancestor.
    let mut missing: BTreeMap<String, usize> = BTreeMap::new();
    for (k, &cn) in &c.count {
        let (bn, sn) = (get(&b, k), get(&s, k));
        if cn > bn && cn > sn {
            missing.insert(k.clone(), (cn - bn).min(cn - sn));
        }
    }
    let tops: Vec<(String, usize)> = missing
        .iter()
        .filter(|(k, _)| {
            let mut p = parent_key(k);
            while let Some(pk) = p {
                if missing.contains_key(pk) {
                    return false;
                }
                p = parent_key(pk);
            }
            true
        })
        .map(|(k, n)| (k.clone(), *n))
        .collect();
    let mut wix = index(world);
    for (k, n) in tops {
        let pk = parent_key(&k);
        // A service Studio adds by itself (empty, at the top) is no work.
        if pk.is_none() && !missing.keys().any(|x| x.starts_with(&format!("{k}/"))) {
            continue;
        }
        if pk.is_none()
            && SKIP_SERVICES
                .iter()
                .any(|s| k.starts_with(&format!("{s}<")))
        {
            continue;
        }
        let picked = pick_added(cloud, &c, &[(base, &b), (sent, &s)], &k, n);
        for r in picked {
            let Some(inst) = cloud.get_by_ref(r) else {
                continue;
            };
            let size = cloud.descendants_of(r).count();
            let path = display_path(&k);
            // A lone script under a folder Rojo owns: a new file there.
            if is_script_class(&inst.class) && inst.children().is_empty() {
                if let Some((dir, code)) = code.and_then(|m| Some((m.dirs.get(pk?)?, m))) {
                    let file = dir.join(format!(
                        "{}{}.{}",
                        inst.name,
                        script_suffix(&inst.class),
                        code.ext
                    ));
                    let ok_name = !inst.name.is_empty()
                        && !inst.name.contains(['/', '\\', '\0'])
                        && !inst.name.starts_with('.');
                    if ok_name && !file.exists() {
                        out.code_writes.push((
                            file.clone(),
                            source_of(inst).unwrap_or_default().to_string(),
                        ));
                        out.scripts_to_code.push((path, file));
                        continue;
                    }
                }
            }
            let parent = match pk {
                None => Some(world.root_ref()),
                Some(pk) => wix.unique.get(pk).copied().or_else(|| {
                    // The parent comes from the code (a folder Rojo owns), not in the world file: make
                    // it there, as a plain copy without children, so the code merges onto it.
                    if get(&s, pk) == 1 && !wix.count.contains_key(pk) {
                        ensure_chain(sent, &s, world, pk)
                    } else {
                        None
                    }
                }),
            };
            match parent {
                Some(p) => {
                    let new = cloud.clone_into_external(r, world);
                    world.transfer_within(new, p);
                    out.added.push((path, size));
                }
                None => out.skipped.push(format!(
                    "{path} ({}): its parent is not in the world, or not only once",
                    inst.class
                )),
            }
        }
        wix = index(world);
    }

    // ---- Properties and scripts changed in the cloud (paths unique in base and cloud).
    let mut keys: Vec<&String> = c.unique.keys().collect();
    keys.sort();
    for k in keys {
        let cr = c.unique[k];
        let Some(br) = b.unique.get(k) else { continue };
        let (Some(ci), Some(bi)) = (cloud.get_by_ref(cr), base.get_by_ref(*br)) else {
            continue;
        };
        let path = display_path(k);
        if is_script_class(&ci.class) {
            let (Some(cs), Some(bs)) = (source_of(ci), source_of(bi)) else {
                continue;
            };
            if cs == bs {
                continue;
            }
            // Already as the cloud has it in what would be sent.
            if let Some(si) = s.unique.get(k).and_then(|r| sent.get_by_ref(*r)) {
                if source_of(si).is_some_and(|x| same_text(x, cs)) {
                    continue;
                }
            }
            if let Some(file) = code.and_then(|m| m.script_files.get(k)) {
                match std::fs::read_to_string(file) {
                    Ok(now) if same_text(&now, bs) => {
                        out.code_writes.push((file.clone(), cs.to_string()));
                        out.scripts_to_code.push((path, file.clone()));
                    }
                    Ok(_) => out.conflicts.push(format!(
                        "{path}: script edited in the cloud and in {}",
                        file.display()
                    )),
                    Err(_) => out
                        .skipped
                        .push(format!("{path}: {} cannot be read", file.display())),
                }
                continue;
            }
            match wix.unique.get(k).copied() {
                Some(wr) => {
                    let wi = world.get_by_ref_mut(wr).unwrap();
                    if source_of(wi).is_none_or(|w| same_text(w, bs)) {
                        wi.properties
                            .insert(ustr("Source"), Variant::String(cs.to_string()));
                        out.changed.push((path, vec!["Source".into()]));
                    } else {
                        out.conflicts.push(format!(
                            "{path}: script edited in the cloud and in the world"
                        ));
                    }
                }
                None if s.count.contains_key(k) => out.skipped.push(format!(
                    "{path}: script edited in the cloud; its file in the code folder is unknown"
                )),
                None => {}
            }
            continue;
        }
        let Some(wr) = wix.unique.get(k).copied() else {
            continue;
        };
        let wi_props = world.get_by_ref(wr).unwrap().properties.clone();
        let mut set = vec![];
        let mut clash = vec![];
        for (p, vc) in &ci.properties {
            if VOLATILE.contains(&p.as_str())
                || matches!(vc, Variant::Ref(_) | Variant::UniqueId(_))
            {
                continue;
            }
            // A property one writer does not write is no change.
            let Some(vb) = bi.properties.get(p) else {
                continue;
            };
            if same(Some(vc), Some(vb)) {
                continue;
            }
            let vw = wi_props.get(p);
            if vw.is_none() || same(vw, Some(vb)) {
                set.push((*p, vc.clone()));
            } else if !same(vw, Some(vc)) {
                clash.push(p.to_string());
            }
        }
        if !clash.is_empty() {
            out.conflicts.push(format!(
                "{path}: {} changed in the cloud and in the world",
                clash.join(", ")
            ));
        }
        if !set.is_empty() {
            let names = set.iter().map(|(p, _)| p.to_string()).collect();
            let wi = world.get_by_ref_mut(wr).unwrap();
            for (p, v) in set {
                wi.properties.insert(p, v);
            }
            out.changed.push((path, names));
        }
    }
    out
}

/// Makes the instance at `key` of `sent` exist in `world` (copies of it and its missing ancestors,
/// without children). Its parent must be unique in both.
fn ensure_chain(sent: &WeakDom, s: &Index, world: &mut WeakDom, key: &str) -> Option<Ref> {
    let wix = index(world);
    if let Some(r) = wix.unique.get(key) {
        return Some(*r);
    }
    if wix.count.contains_key(key) {
        return None;
    }
    let sr = *s.unique.get(key)?;
    let parent = match parent_key(key) {
        None => world.root_ref(),
        Some(pk) => ensure_chain(sent, s, world, pk)?,
    };
    let si = sent.get_by_ref(sr)?;
    let mut b = InstanceBuilder::new(si.class).with_name(si.name.as_str());
    for (k, v) in &si.properties {
        if !matches!(v, Variant::Ref(_)) {
            b = b.with_property(*k, v.clone());
        }
    }
    Some(world.insert(parent, b))
}

// ------------------------------------------------------------------------------------ a game

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pulled {
    pub game: String,
    /// RoVibe's last version (the base) and the cloud version merged.
    pub base_version: i64,
    pub cloud_version: i64,
    pub merged: Merged,
    pub summary: String,
    /// The world before the merge.
    pub backup: Option<PathBuf>,
    /// What the place to send still lacks of the cloud's work after the merge (blocks uploads).
    pub remaining: Vec<Lost>,
}

/// Brings the cloud place's work that the world lacks into the world and the code folder, for `g`.
/// None when there is nothing to bring (in step, or no key / no version of RoVibe's to compare with).
/// The world must not be open in Studio (its next save would undo the merge): callers check.
pub fn pull(
    paths: &crate::Paths,
    cfg: &crate::Config,
    conn: &rusqlite::Connection,
    g: &crate::games::Game,
) -> anyhow::Result<Option<Pulled>> {
    let Some(place) = g.place_id else {
        return Ok(None);
    };
    let Some(key) = crate::secrets::get(paths, &cfg.sync.key)
        .ok()
        .flatten()
        .map(|k| k.0)
    else {
        return Ok(None);
    };
    let rv = crate::drift::rovibe_version(conn, g.id)?;
    let acc = crate::drift::accepted_version(conn, g.id)?;
    let Some(base) = rv.map(|r| r.0).max(acc.map(|a| a.0)) else {
        return Ok(None);
    };
    let versions = crate::drift::list_versions(&key, place)?;
    let Some(latest) = versions.iter().map(|v| v.number).max() else {
        return Ok(None);
    };
    if latest <= base {
        return Ok(None);
    }
    let cache = paths.state_dir.join("cloud").join(&g.slug);
    let base_f = crate::drift::download_version(&key, place, base, &cache)?;
    let cloud_f = crate::drift::download_version(&key, place, latest, &cache)?;
    let (bd, cd) = (
        crate::place_import::read_place(&base_f)?,
        crate::place_import::read_place(&cloud_f)?,
    );
    let prepared = crate::place_build::prepare(paths, cfg, g, None)?;
    let sent = crate::place_import::read_place(&prepared.file)?;
    let world_f = prepared.world.clone();
    let mut world = crate::place_import::read_place(&world_f)?;
    let code = crate::place_build::project_of(cfg, g).and_then(|p| CodeMap::of_project(cfg, &p));
    let merged = merge(&bd, &cd, &sent, &mut world, code.as_ref());

    let mut backup = None;
    if !merged.is_empty() {
        backup = Some(crate::worlds::backup(conn, cfg, g, crate::util::now())?.path);
        if !merged.added.is_empty() || !merged.changed.is_empty() {
            let ext = world_f
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("rbxl");
            let tmp = world_f.with_extension(format!("rovibe-merge.{ext}"));
            crate::place_import::write_place(&world, &tmp)?;
            std::fs::rename(&tmp, &world_f)
                .with_context(|| format!("replacing {}", world_f.display()))?;
        }
        for (file, text) in &merged.code_writes {
            if let Some(d) = file.parent() {
                std::fs::create_dir_all(d)?;
            }
            crate::util::write_atomic(file, text.as_bytes())
                .with_context(|| format!("writing {}", file.display()))?;
        }
    }
    // What is still missing, with the merged world and code.
    let after = crate::place_build::prepare(paths, cfg, g, None)?;
    let remaining = crate::drift::lost(&bd, &cd, &crate::place_import::read_place(&after.file)?);
    let pulled = Pulled {
        game: g.slug.clone(),
        base_version: base,
        cloud_version: latest,
        summary: merged.summary(),
        merged,
        backup,
        remaining,
    };
    let mut detail = serde_json::to_value(&pulled)?;
    // Only a complete merge moves the base: otherwise what is left keeps blocking uploads.
    if pulled.remaining.is_empty() {
        detail["version"] = Value::from(latest);
    }
    crate::journal::log(conn, "system", Some(g.id), MERGED_ACTION, &detail)?;
    Ok(Some(pulled))
}

/// Whether Studio has the game's world open as RoVibe opened it (a merge then waits: Studio's next save
/// would undo it).
pub fn world_open_in_studio(conn: &rusqlite::Connection, game_id: i64) -> bool {
    conn.query_row(
        "SELECT count(*) FROM studio_session WHERE game_id = ?1 AND closed_at IS NULL AND kind = 'world'",
        [game_id],
        |r| r.get::<_, i64>(0),
    )
    .unwrap_or(0)
        > 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;

    fn script(class: &str, name: &str, src: &str) -> InstanceBuilder {
        InstanceBuilder::new(class)
            .with_name(name)
            .with_property("Source", Variant::String(src.into()))
    }

    fn part(name: &str, t: f32) -> InstanceBuilder {
        InstanceBuilder::new("Part")
            .with_name(name)
            .with_property("Transparency", t)
    }

    /// The place as Roblox has it: world + code.
    fn full(floor_t: f32, main: &str, extra: impl FnOnce(&mut WeakDom, Ref, Ref)) -> WeakDom {
        let mut d = WeakDom::new(InstanceBuilder::new("DataModel"));
        let r = d.root_ref();
        let ws = d.insert(
            r,
            InstanceBuilder::new("Workspace")
                .with_name("Workspace")
                .with_child(part("Floor", floor_t))
                .with_child(InstanceBuilder::new("Model").with_name("Inn")),
        );
        let sss = d.insert(
            r,
            InstanceBuilder::new("ServerScriptService")
                .with_name("ServerScriptService")
                .with_child(script("Script", "Main", main)),
        );
        extra(&mut d, ws, sss);
        d
    }

    /// The world file: the same without the scripts Rojo owns.
    fn world_file(floor_t: f32) -> WeakDom {
        let mut d = WeakDom::new(InstanceBuilder::new("DataModel"));
        let r = d.root_ref();
        d.insert(
            r,
            InstanceBuilder::new("Workspace")
                .with_name("Workspace")
                .with_child(part("Floor", floor_t))
                .with_child(InstanceBuilder::new("Model").with_name("Inn"))
                .with_child(InstanceBuilder::new("Model").with_name("NewDock")),
        );
        d.insert(
            r,
            InstanceBuilder::new("ServerScriptService").with_name("ServerScriptService"),
        );
        d
    }

    fn code_dom(main: &str) -> WeakDom {
        let mut d = WeakDom::new(InstanceBuilder::new("DataModel"));
        let r = d.root_ref();
        d.insert(
            r,
            InstanceBuilder::new("ServerScriptService")
                .with_name("ServerScriptService")
                .with_child(script("Script", "Main", main)),
        );
        d
    }

    fn find<'a>(d: &'a WeakDom, path: &str) -> Option<&'a rbx_dom_weak::Instance> {
        d.descendants()
            .find(|i| d.full_path_of(i.referent(), ".") == path)
    }

    fn code_map(dir: &Path) -> CodeMap {
        let json = serde_json::json!({
            "name": "Game", "className": "DataModel", "filePaths": ["default.project.json"],
            "children": [{
                "name": "ServerScriptService", "className": "ServerScriptService",
                "children": [{ "name": "Main", "className": "Script", "filePaths": ["src/server/Main.server.luau"] }]
            }]
        });
        CodeMap::from_sourcemap(&json.to_string(), dir).unwrap()
    }

    #[test]
    fn sourcemap_gives_script_files_and_folders() {
        let dir = Path::new("/game/code");
        let json = serde_json::json!({
            "name": "Game", "className": "DataModel", "filePaths": ["default.project.json"],
            "children": [
                { "name": "ServerScriptService", "className": "ServerScriptService", "children": [
                    { "name": "Main", "className": "Script", "filePaths": ["src/server/Main.server.lua"] },
                    { "name": "Systems", "className": "ModuleScript", "filePaths": ["src/server/Systems/init.lua"], "children": [
                        { "name": "Boats", "className": "ModuleScript", "filePaths": ["src/server/Systems/Boats.lua"] }
                    ]},
                    { "name": "Empty", "className": "Folder", "children": [
                        { "name": "Deep", "className": "Folder", "children": [
                            { "name": "X", "className": "LocalScript", "filePaths": ["src/server/Empty/Deep/X.client.lua"] }
                        ]}
                    ]}
                ]}
            ]
        });
        let m = CodeMap::from_sourcemap(&json.to_string(), dir).unwrap();
        assert_eq!(m.ext, "lua");
        assert_eq!(
            m.script_files["ServerScriptService<ServerScriptService>/Main<Script*>"],
            dir.join("src/server/Main.server.lua")
        );
        assert_eq!(
            m.dirs["ServerScriptService<ServerScriptService>"],
            dir.join("src/server")
        );
        assert_eq!(
            m.dirs["ServerScriptService<ServerScriptService>/Systems<Script*>"],
            dir.join("src/server/Systems")
        );
        assert_eq!(
            m.dirs["ServerScriptService<ServerScriptService>/Empty<Folder>"],
            dir.join("src/server/Empty")
        );
    }

    #[test]
    fn cloud_work_is_brought_into_the_world_and_the_code() {
        let tmp = tempfile::tempdir().unwrap();
        let main_file = tmp.path().join("src/server/Main.server.luau");
        std::fs::create_dir_all(main_file.parent().unwrap()).unwrap();
        std::fs::write(&main_file, "print(1)\n").unwrap();
        let code = code_map(tmp.path());

        let base = full(0.0, "print(1)", |_, _, _| {});
        // In the cloud: a folder of 3 parts, the floor made transparent, Main edited, a new script.
        let cloud = full(0.5, "print(2)", |d, ws, sss| {
            d.insert(
                ws,
                InstanceBuilder::new("Folder")
                    .with_name("BoatSkins")
                    .with_children((0..3).map(|i| part(&format!("Hull{i}"), 0.0))),
            );
            d.insert(sss, script("Script", "Waves", "-- waves"));
        });
        let mut world = world_file(0.0);
        let mut sent = world_file(0.0);
        crate::place_build::merge(&code_dom("print(1)"), &mut sent);

        let m = merge(&base, &cloud, &sent, &mut world, Some(&code));
        assert_eq!(
            m.added,
            vec![("Workspace/BoatSkins".to_string(), 4)],
            "{m:#?}"
        );
        assert_eq!(
            m.changed,
            vec![(
                "Workspace/Floor".to_string(),
                vec!["Transparency".to_string()]
            )]
        );
        assert!(m.conflicts.is_empty() && m.skipped.is_empty(), "{m:#?}");
        let writes: HashMap<_, _> = m.code_writes.iter().cloned().collect();
        assert_eq!(writes[&main_file], "print(2)");
        assert_eq!(
            writes[&tmp.path().join("src/server/Waves.server.luau")],
            "-- waves"
        );
        // The world kept its own work and got the cloud's.
        assert!(find(&world, "Workspace.NewDock").is_some());
        assert_eq!(
            find(&world, "Workspace.BoatSkins")
                .unwrap()
                .children()
                .len(),
            3
        );
        assert_eq!(
            find(&world, "Workspace.Floor").unwrap().properties[&ustr("Transparency")],
            Variant::Float32(0.5)
        );
        // Nothing of the cloud is lost any more once the code files are written.
        let mut after = world.clone_for_test();
        let mut code_after = code_dom("print(2)");
        let sss = code_after.root().children()[0];
        code_after.insert(sss, script("Script", "Waves", "-- waves"));
        crate::place_build::merge(&code_after, &mut after);
        assert!(crate::drift::lost(&base, &cloud, &after).is_empty());
    }

    #[test]
    fn the_world_keeps_what_it_changed_too() {
        let base = full(0.0, "print(1)", |_, _, _| {});
        let cloud = full(0.5, "print(1)", |_, _, _| {});
        let mut world = world_file(0.8);
        let sent = world_file(0.8);
        let m = merge(&base, &cloud, &sent, &mut world, None);
        assert!(m.changed.is_empty(), "{m:#?}");
        assert_eq!(m.conflicts.len(), 1);
        assert!(m.conflicts[0].contains("Transparency"));
        assert_eq!(
            find(&world, "Workspace.Floor").unwrap().properties[&ustr("Transparency")],
            Variant::Float32(0.8)
        );
    }

    #[test]
    fn a_script_edited_in_both_places_is_a_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let main_file = tmp.path().join("src/server/Main.server.luau");
        std::fs::create_dir_all(main_file.parent().unwrap()).unwrap();
        std::fs::write(&main_file, "print('agent')").unwrap();
        let base = full(0.0, "print(1)", |_, _, _| {});
        let cloud = full(0.0, "print(2)", |_, _, _| {});
        let mut world = world_file(0.0);
        let mut sent = world_file(0.0);
        crate::place_build::merge(&code_dom("print('agent')"), &mut sent);
        let m = merge(
            &base,
            &cloud,
            &sent,
            &mut world,
            Some(&code_map(tmp.path())),
        );
        assert!(m.code_writes.is_empty(), "{m:#?}");
        assert_eq!(m.conflicts.len(), 1, "{m:#?}");
    }

    #[test]
    fn among_same_named_instances_only_the_new_one_is_added() {
        let two = |d: &mut WeakDom, ws: Ref, _: Ref| {
            d.insert(ws, part("Rock", 0.1));
            d.insert(ws, part("Rock", 0.2));
        };
        let base = full(0.0, "print(1)", two);
        let cloud = full(0.0, "print(1)", |d, ws, s| {
            two(d, ws, s);
            d.insert(ws, part("Rock", 0.7));
        });
        let mut world = world_file(0.0);
        let ws = world.root().children()[0];
        world.insert(ws, part("Rock", 0.1));
        world.insert(ws, part("Rock", 0.2));
        let sent = {
            let mut s = world_file(0.0);
            let ws = s.root().children()[0];
            s.insert(ws, part("Rock", 0.1));
            s.insert(ws, part("Rock", 0.2));
            s
        };
        let m = merge(&base, &cloud, &sent, &mut world, None);
        assert_eq!(m.added, vec![("Workspace/Rock".to_string(), 1)], "{m:#?}");
        let rocks: Vec<f32> = world
            .descendants()
            .filter(|i| i.name == "Rock")
            .map(|i| match i.properties[&ustr("Transparency")] {
                Variant::Float32(x) => x,
                _ => -1.0,
            })
            .collect();
        assert_eq!(rocks.len(), 3);
        assert!(rocks.contains(&0.7));
    }

    #[test]
    fn nothing_new_in_the_cloud_changes_nothing() {
        let base = full(0.0, "print(1)", |_, _, _| {});
        let cloud = full(0.0, "print(1)", |_, _, _| {});
        let mut world = world_file(0.3);
        let sent = world_file(0.3);
        let m = merge(&base, &cloud, &sent, &mut world, None);
        assert!(
            m.is_empty() && m.conflicts.is_empty() && m.skipped.is_empty(),
            "{m:#?}"
        );
    }

    trait CloneForTest {
        fn clone_for_test(&self) -> WeakDom;
    }

    impl CloneForTest for WeakDom {
        fn clone_for_test(&self) -> WeakDom {
            let mut d = WeakDom::new(InstanceBuilder::new("DataModel"));
            for c in self.root().children().to_vec() {
                let n = self.clone_into_external(c, &mut d);
                let root = d.root_ref();
                d.transfer_within(n, root);
            }
            d
        }
    }
}

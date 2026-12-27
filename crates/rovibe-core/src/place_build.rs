//! The place that goes to Roblox. An imported game keeps its code in a Rojo project (`code/`) and the
//! rest in its world file, which then has no scripts of its own: Rojo puts them back while you work
//! in Studio (`rojo serve`). Uploading the world file alone would send a game without code, so every
//! upload (`publish_saved`, the window's Publish) goes through [`prepare`]: the world plus the code,
//! built with `rojo build` and merged the way `rojo serve` syncs (instances Rojo does not know are kept),
//! then checked to hold scripts. A place without any script is never sent.
//!
//! The merged place is kept under `<state>/uploads/` and reused while neither the world nor the code
//! changed, so sending the same game again costs nothing.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

use anyhow::{Context, bail};
use rbx_dom_weak::WeakDom;
use rbx_dom_weak::types::Ref;
use serde::{Deserialize, Serialize};

use crate::Paths;
use crate::config::Config;
use crate::games::{self, Game};
use crate::place_import::{is_script, read_place, write_place};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Prepared {
    /// What to upload.
    pub file: PathBuf,
    pub size_bytes: u64,
    /// Scripts in it.
    pub scripts: usize,
    /// The world file it was built from.
    pub world: PathBuf,
    /// The Rojo project merged in, if any.
    pub code: Option<PathBuf>,
    /// Scripts that came from the code.
    pub code_scripts: usize,
    /// Reused from an earlier upload (nothing changed since).
    #[serde(default)]
    pub reused: bool,
}

#[derive(Serialize, Deserialize)]
struct Cache {
    signature: String,
    prepared: Prepared,
}

pub fn uploads_dir(paths: &Paths) -> PathBuf {
    paths.state_dir.join("uploads")
}

/// The game's Rojo project, if its code folder has one.
pub fn project_of(cfg: &Config, g: &Game) -> Option<PathBuf> {
    games::folders(cfg, g)
        .get("code")
        .map(|c| c.join("default.project.json"))
        .filter(|p| p.is_file())
}

pub fn count_scripts(dom: &WeakDom) -> usize {
    dom.descendants().filter(|i| is_script(i)).count()
}

/// Size and modification time of a file, and of every file under a folder (skipping `.git`,
/// `node_modules`, hidden folders and `skip`): changes when anything changed.
fn signature(world: &Path, code_dir: &Path, skip: Option<&Path>) -> String {
    fn stamp(p: &Path) -> String {
        std::fs::metadata(p)
            .map(|m| {
                let t = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                format!("{}:{t}", m.len())
            })
            .unwrap_or_default()
    }
    fn walk(dir: &Path, skip: Option<&Path>, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let name = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if p.is_dir() {
                if name.starts_with('.') || name == "node_modules" || skip == Some(p.as_path()) {
                    continue;
                }
                walk(&p, skip, out);
            } else {
                out.push(format!("{}={}", p.display(), stamp(&p)));
            }
        }
    }
    let mut parts = vec![format!("{}={}", world.display(), stamp(world))];
    walk(code_dir, skip, &mut parts);
    let mut h: u64 = 0xcbf29ce484222325;
    for b in parts.join("\n").bytes() {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}-{}", parts.len())
}

/// The file to upload for `g` (`file`: one given by the caller; else the world file). The world file
/// gets the game's code merged in; any place without scripts is refused.
pub fn prepare(
    paths: &Paths,
    cfg: &Config,
    g: &Game,
    file: Option<&Path>,
) -> anyhow::Result<Prepared> {
    let (base, _) = crate::places::place_file(cfg, g, file)?;
    let world = games::world_file(cfg, g);
    let is_world = file.is_none()
        || world.as_ref().is_some_and(|w| {
            w == &base || std::fs::canonicalize(w).ok() == std::fs::canonicalize(&base).ok()
        });
    let project = if is_world { project_of(cfg, g) } else { None };

    let prepared = match project {
        None => {
            let dom = read_place(&base)?;
            Prepared {
                size_bytes: std::fs::metadata(&base)?.len(),
                scripts: count_scripts(&dom),
                file: base.clone(),
                world: base.clone(),
                code: None,
                code_scripts: 0,
                reused: false,
            }
        }
        Some(project) => {
            let code_dir = project.parent().unwrap_or(Path::new(".")).to_path_buf();
            let dir = uploads_dir(paths);
            std::fs::create_dir_all(&dir)?;
            let ext = base
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("rbxl")
                .to_ascii_lowercase();
            let out = dir.join(format!("{}.{ext}", g.slug));
            let cache_file = dir.join(format!("{}.json", g.slug));
            // What roblox-ts compiles is made again by `build`: only its sources count.
            let compiled = crate::robloxts::is_project(&code_dir).then(|| code_dir.join("out"));
            let sig = signature(&base, &code_dir, compiled.as_deref());
            let cached: Option<Cache> = std::fs::read_to_string(&cache_file)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            match cached {
                Some(c) if c.signature == sig && out.is_file() && c.prepared.file == out => {
                    Prepared {
                        reused: true,
                        ..c.prepared
                    }
                }
                _ => {
                    let p = build(cfg, &base, &project, &out)?;
                    let _ = crate::util::write_atomic(
                        &cache_file,
                        serde_json::to_string_pretty(&Cache {
                            signature: sig,
                            prepared: p.clone(),
                        })?
                        .as_bytes(),
                    );
                    p
                }
            }
        }
    };
    if prepared.scripts == 0 {
        bail!(
            "{} has no scripts: sending it would replace the game on Roblox with one that does \
             nothing. {}",
            prepared.file.display(),
            if prepared.code.is_some() {
                "Its code folder gave none either: check the Rojo project (default.project.json)."
            } else {
                "If the game's code lives in a Rojo project, put default.project.json in its code \
                 folder (rovibe game show), or open the place in Studio with the code synced and save it."
            }
        );
    }
    if crate::worlds::size_verdict(cfg, prepared.size_bytes) == crate::worlds::SizeVerdict::TooBig {
        bail!(
            "{} is {:.0} MB, over the limit of {} MB (studio.world_max_mb)",
            prepared.file.display(),
            prepared.size_bytes as f64 / 1048576.0,
            cfg.studio.world_max_mb
        );
    }
    Ok(prepared)
}

#[derive(Debug, Clone, Serialize)]
pub struct Injected {
    pub world: PathBuf,
    pub backup: Option<PathBuf>,
    /// Scripts whose source changed or that were added.
    pub scripts_changed: usize,
    pub scripts: usize,
}

fn script_sources(dom: &WeakDom) -> std::collections::BTreeMap<String, String> {
    let src = rbx_dom_weak::ustr("Source");
    dom.descendants()
        .filter(|i| is_script(i))
        .map(|i| {
            let s = match i.properties.get(&src) {
                Some(rbx_dom_weak::types::Variant::String(s)) => s.clone(),
                Some(v) => format!("{v:?}"),
                None => String::new(),
            };
            (dom.full_path_of(i.referent(), "/"), s)
        })
        .collect()
}

/// Puts the scripts of the game's code folder into its world file (as an upload does), so that the
/// world opened in Studio runs the current code. The world is backed up first, and kept as it is when
/// its scripts are already the code's, or when the merge would lose any instance. None: no Rojo
/// project, or nothing to change. Studio must not have the world open (its next save would undo it).
pub fn inject_code(
    conn: &rusqlite::Connection,
    cfg: &Config,
    g: &Game,
) -> anyhow::Result<Option<Injected>> {
    let Some(project) = project_of(cfg, g) else {
        return Ok(None);
    };
    let world = games::world_file(cfg, g).context("the game has no world file")?;
    anyhow::ensure!(world.is_file(), "no world file at {}", world.display());
    let ext = world
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("rbxl")
        .to_ascii_lowercase();
    let out = world.with_extension(format!("rovibe-code.{ext}"));
    let built = build(cfg, &world, &project, &out);
    let result = (|| -> anyhow::Result<Option<Injected>> {
        let p = built?;
        let (before, after) = (read_place(&world)?, read_place(&p.file)?);
        let (sb, sa) = (script_sources(&before), script_sources(&after));
        let changed = sa.iter().filter(|(k, v)| sb.get(*k) != Some(*v)).count();
        if changed == 0 {
            return Ok(None);
        }
        let others = |d: &WeakDom| d.descendants().filter(|i| !is_script(i)).count();
        anyhow::ensure!(
            others(&after) >= others(&before),
            "putting the code in would lose instances of the world ({} → {}): left as it is",
            others(&before),
            others(&after)
        );
        let backup = crate::worlds::backup(conn, cfg, g, crate::util::now())
            .ok()
            .map(|b| b.path);
        std::fs::rename(&p.file, &world)
            .with_context(|| format!("replacing {}", world.display()))?;
        Ok(Some(Injected {
            world: world.clone(),
            backup,
            scripts_changed: changed,
            scripts: sa.len(),
        }))
    })();
    let _ = std::fs::remove_file(&out);
    result
}

/// `rojo build` of the project, merged onto the world, written to `out`.
fn build(cfg: &Config, world: &Path, project: &Path, out: &Path) -> anyhow::Result<Prepared> {
    let rojo = crate::util::find_program(&cfg.studio.rojo).with_context(|| {
        format!(
            "Rojo (« {} ») is needed to put the game's code into the place before sending it: \
             install it, or set [studio] rojo in config.toml",
            cfg.studio.rojo
        )
    })?;
    let dir = project.parent().unwrap_or(Path::new("."));
    // roblox-ts: `out/` may be missing, or older than the code.
    if crate::robloxts::is_project(dir) {
        let errors = crate::robloxts::compile(dir)?;
        if !errors.is_empty() {
            bail!(
                "the game's TypeScript does not compile ({} error(s)):{}",
                errors.len(),
                crate::checks::findings_text(&errors, 5)
            );
        }
    }
    let built = out.with_extension("code.rbxl");
    let _ = std::fs::remove_file(&built);
    let o = Command::new(&rojo)
        .arg("build")
        .arg(project)
        .arg("--output")
        .arg(&built)
        .current_dir(dir)
        .output()
        .with_context(|| format!("running {}", rojo.display()))?;
    if !o.status.success() || !built.is_file() {
        let err = String::from_utf8_lossy(&o.stderr);
        let out_txt = String::from_utf8_lossy(&o.stdout);
        bail!(
            "rojo build failed ({}): {}{}",
            o.status,
            err.trim(),
            if err.trim().is_empty() {
                out_txt.trim()
            } else {
                ""
            }
        );
    }
    let code = read_place(&built);
    let _ = std::fs::remove_file(&built);
    let code = code?;
    let mut dom = read_place(world)?;
    let code_scripts = count_scripts(&code);
    merge(&code, &mut dom);
    // Same extension as `out`: it decides binary or XML.
    let ext = out.extension().and_then(|e| e.to_str()).unwrap_or("rbxl");
    let tmp_out = out.with_extension(format!("partial.{ext}"));
    write_place(&dom, &tmp_out)?;
    std::fs::rename(&tmp_out, out)?;
    Ok(Prepared {
        file: out.to_path_buf(),
        size_bytes: std::fs::metadata(out)?.len(),
        scripts: count_scripts(&dom),
        world: world.to_path_buf(),
        code: Some(project.to_path_buf()),
        code_scripts,
        reused: false,
    })
}

/// Puts `code` onto `world` as `rojo serve` does with `$ignoreUnknownInstances`: an instance of the
/// code replaces the properties of the world's instance at the same place (same name; for scripts any
/// script class), its children are merged the same way, and the world's other instances stay.
pub fn merge(code: &WeakDom, world: &mut WeakDom) {
    let (croot, wroot) = (code.root_ref(), world.root_ref());
    merge_children(code, croot, world, wroot);
}

fn matching(world: &WeakDom, parent: Ref, name: &str, class: &str) -> Option<Ref> {
    let script = crate::place_import::SCRIPT_CLASSES.contains(&class);
    world
        .get_by_ref(parent)?
        .children()
        .iter()
        .copied()
        .filter_map(|r| world.get_by_ref(r))
        .find(|i| {
            i.name == name
                && (i.class == class
                    || (script && crate::place_import::SCRIPT_CLASSES.contains(&i.class.as_str())))
        })
        .map(|i| i.referent())
}

fn merge_children(code: &WeakDom, cparent: Ref, world: &mut WeakDom, wparent: Ref) {
    let children: Vec<Ref> = code
        .get_by_ref(cparent)
        .map(|i| i.children().to_vec())
        .unwrap_or_default();
    for c in children {
        let Some(ci) = code.get_by_ref(c) else {
            continue;
        };
        match matching(world, wparent, &ci.name, ci.class.as_str()) {
            Some(w) => {
                let (class, props) = (ci.class, ci.properties.clone());
                if let Some(wi) = world.get_by_ref_mut(w) {
                    wi.class = class;
                    for (k, v) in props {
                        wi.properties.insert(k, v);
                    }
                }
                merge_children(code, c, world, w);
            }
            None => {
                let new = code.clone_into_external(c, world);
                world.transfer_within(new, wparent);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;
    use rbx_dom_weak::types::Variant;

    fn script(class: &str, name: &str, src: &str) -> InstanceBuilder {
        InstanceBuilder::new(class)
            .with_name(name)
            .with_property("Source", Variant::String(src.into()))
    }

    #[test]
    fn merge_like_rojo_serve() {
        // World: decor, an empty ServerScriptService with a world-only folder, an old copy of a script.
        let mut world = WeakDom::new(InstanceBuilder::new("DataModel"));
        let wr = world.root_ref();
        world.insert(
            wr,
            InstanceBuilder::new("Workspace")
                .with_name("Workspace")
                .with_child(InstanceBuilder::new("Part").with_name("Floor")),
        );
        world.insert(
            wr,
            InstanceBuilder::new("ServerScriptService")
                .with_name("ServerScriptService")
                .with_child(InstanceBuilder::new("Folder").with_name("Keep"))
                .with_child(script("Script", "Main", "old")),
        );
        assert_eq!(count_scripts(&world), 1);
        // Code (rojo build): Main (new source), a module in a new folder, and ReplicatedStorage.
        let mut code = WeakDom::new(InstanceBuilder::new("DataModel"));
        let cr = code.root_ref();
        code.insert(
            cr,
            InstanceBuilder::new("ServerScriptService")
                .with_name("ServerScriptService")
                .with_child(script("Script", "Main", "new"))
                .with_child(
                    InstanceBuilder::new("Folder")
                        .with_name("Systems")
                        .with_child(script("ModuleScript", "Boats", "return {}")),
                ),
        );
        code.insert(
            cr,
            InstanceBuilder::new("ReplicatedStorage")
                .with_name("ReplicatedStorage")
                .with_child(script("ModuleScript", "Shared", "return 1")),
        );
        merge(&code, &mut world);
        let path = |p: &str| {
            world
                .descendants()
                .find(|i| world.full_path_of(i.referent(), ".") == p)
                .map(|i| i.referent())
        };
        assert!(path("Workspace.Floor").is_some());
        assert!(path("ServerScriptService.Keep").is_some());
        let main = world
            .get_by_ref(path("ServerScriptService.Main").unwrap())
            .unwrap();
        assert_eq!(
            main.properties.get(&rbx_dom_weak::ustr("Source")),
            Some(&Variant::String("new".into()))
        );
        assert!(path("ServerScriptService.Systems.Boats").is_some());
        assert!(path("ReplicatedStorage.Shared").is_some());
        // Main replaced in place, not duplicated.
        assert_eq!(count_scripts(&world), 3);
    }
}

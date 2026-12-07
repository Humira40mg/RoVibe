//! Import of a place built directly in Studio (plan §6.5, step 2): its code becomes a Rojo project in
//! Luau, everything else stays in a world file Rojo syncs onto. The original file is never modified.
//!
//! Only scripts that Rojo can own without side effects are extracted: those under the code services
//! (ServerScriptService, ReplicatedStorage, ReplicatedFirst, ServerStorage, StarterPlayerScripts,
//! StarterCharacterScripts) whose ancestors up to the service are Folders or scripts. Scripts inside
//! parts, models or UI, scripts with attributes, tags or non-script children, and names that cannot
//! be file names stay in the world untouched and are listed in the report, for the restructuring
//! agent (step 3) to handle by hand.

use std::collections::{BTreeMap, HashMap};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{Instance, WeakDom, ustr};
use serde::Serialize;

/// Code services and the path of each in the Rojo tree (`StarterPlayer` children are nested).
const CODE_ROOTS: [(&str, &[&str]); 6] = [
    ("ServerScriptService", &["ServerScriptService"]),
    ("ReplicatedStorage", &["ReplicatedStorage"]),
    ("ReplicatedFirst", &["ReplicatedFirst"]),
    ("ServerStorage", &["ServerStorage"]),
    (
        "StarterPlayerScripts",
        &["StarterPlayer", "StarterPlayerScripts"],
    ),
    (
        "StarterCharacterScripts",
        &["StarterPlayer", "StarterCharacterScripts"],
    ),
];

pub(crate) const SCRIPT_CLASSES: [&str; 3] = ["Script", "LocalScript", "ModuleScript"];

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LeftInWorld {
    /// Full path in the place, e.g. `Workspace.Lava.KillScript`.
    pub path: String,
    pub why: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ImportReport {
    pub source: PathBuf,
    pub original_copy: PathBuf,
    pub world: PathBuf,
    pub project: PathBuf,
    pub scripts_extracted: usize,
    pub files: Vec<PathBuf>,
    pub left_in_world: Vec<LeftInWorld>,
}

pub fn read_place(path: &Path) -> anyhow::Result<WeakDom> {
    let f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut head = [0u8; 8];
    {
        use std::io::Read;
        let mut r = std::fs::File::open(path)?;
        let n = r.read(&mut head)?;
        anyhow::ensure!(n >= 8, "{} is not a place file", path.display());
    }
    if &head == b"<roblox!" {
        rbx_binary::from_reader(BufReader::new(f))
            .with_context(|| format!("reading {} (binary place)", path.display()))
    } else if head.starts_with(b"<roblox") {
        rbx_xml::from_reader_default(BufReader::new(f))
            .with_context(|| format!("reading {} (XML place)", path.display()))
    } else {
        bail!("{} is not a .rbxl or .rbxlx place file", path.display())
    }
}

pub(crate) fn write_place(dom: &WeakDom, path: &Path) -> anyhow::Result<()> {
    let f = std::fs::File::create(path).with_context(|| format!("creating {}", path.display()))?;
    let w = std::io::BufWriter::new(f);
    let top = dom.root().children().to_vec();
    if path.extension().and_then(|e| e.to_str()) == Some("rbxlx") {
        rbx_xml::to_writer_default(w, dom, &top)?;
    } else {
        rbx_binary::to_writer(w, dom, &top)?;
    }
    Ok(())
}

pub(crate) fn is_script(i: &Instance) -> bool {
    SCRIPT_CLASSES.contains(&i.class.as_str())
}

/// File-name safe and not a Rojo special name.
fn name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 120
        && !name.starts_with('.')
        && !name.ends_with(' ')
        && !name.ends_with('.')
        && !name
            .chars()
            .any(|c| "/\\:*?\"<>|".contains(c) || c.is_control())
        && !["init", "default.project"].contains(&name.to_ascii_lowercase().as_str())
        && !name.ends_with(".server")
        && !name.ends_with(".client")
        && !name.ends_with(".meta")
}

fn source_of(i: &Instance) -> Option<String> {
    match i.properties.get(&ustr("Source"))? {
        Variant::String(s) => Some(s.clone()),
        Variant::BinaryString(b) => Some(String::from_utf8_lossy(b.as_ref()).into_owned()),
        _ => None,
    }
}

fn has_tags_or_attributes(i: &Instance) -> bool {
    let tags = matches!(i.properties.get(&ustr("Tags")), Some(Variant::Tags(t)) if !t.is_empty());
    let attrs = matches!(i.properties.get(&ustr("Attributes")), Some(Variant::Attributes(a)) if !a.is_empty());
    tags || attrs
}

/// Script properties Rojo needs in a `.meta.json` (only values that differ from the defaults).
fn script_meta(i: &Instance) -> serde_json::Map<String, serde_json::Value> {
    let mut props = serde_json::Map::new();
    if i.class != "ModuleScript" {
        let disabled = matches!(
            i.properties.get(&ustr("Disabled")),
            Some(Variant::Bool(true))
        ) || matches!(
            i.properties.get(&ustr("Enabled")),
            Some(Variant::Bool(false))
        );
        if disabled {
            props.insert("Enabled".into(), false.into());
        }
    }
    if i.class == "Script" {
        if let Some(Variant::Enum(e)) = i.properties.get(&ustr("RunContext")) {
            // Enum.RunContext: Legacy = 0, Server = 1, Client = 2, Plugin = 3.
            let name = match e.to_u32() {
                1 => Some("Server"),
                2 => Some("Client"),
                3 => Some("Plugin"),
                _ => None,
            };
            if let Some(n) = name {
                props.insert("RunContext".into(), n.into());
            }
        }
    }
    props
}

fn suffix(class: &str) -> &'static str {
    match class {
        "Script" => ".server.luau",
        "LocalScript" => ".client.luau",
        _ => ".luau",
    }
}

struct Walk<'a> {
    dom: &'a WeakDom,
    extracted: Vec<Ref>,
    files: Vec<PathBuf>,
    left: Vec<LeftInWorld>,
}

impl Walk<'_> {
    fn path_of(&self, r: Ref) -> String {
        self.dom.full_path_of(r, ".")
    }

    fn leave(&mut self, r: Ref, why: &str) {
        let path = self.path_of(r);
        self.left.push(LeftInWorld {
            path,
            why: why.into(),
        });
    }

    /// Every script under `r` (itself included) left in the world, with the same reason.
    fn leave_all(&mut self, r: Ref, why: &str) {
        let refs: Vec<Ref> = std::iter::once(r)
            .chain(self.dom.descendants_of(r).map(|d| d.referent()))
            .filter(|x| self.dom.get_by_ref(*x).is_some_and(is_script))
            .collect();
        for x in refs {
            self.leave(x, why);
        }
    }

    /// True if the script `r` and all its descendants can be written as files.
    fn script_tree_ok(&self, r: Ref) -> Result<(), &'static str> {
        let i = self.dom.get_by_ref(r).unwrap();
        if !name_ok(&i.name) {
            return Err("its name cannot be a file name");
        }
        if has_tags_or_attributes(i) {
            return Err("it has tags or attributes");
        }
        if i.properties
            .get(&ustr("LinkedSource"))
            .is_some_and(|v| matches!(v, Variant::ContentId(c) if !c.as_str().is_empty()))
        {
            return Err("it uses a linked source");
        }
        let mut seen = std::collections::HashSet::new();
        for c in i.children() {
            let ci = self.dom.get_by_ref(*c).unwrap();
            if !is_script(ci) {
                return Err("it has children that are not scripts");
            }
            if !seen.insert(ci.name.to_lowercase()) {
                return Err("two children share a name");
            }
            self.script_tree_ok(*c)?;
        }
        Ok(())
    }

    fn write_script(&mut self, r: Ref, dir: &Path) -> anyhow::Result<()> {
        let i = self.dom.get_by_ref(r).unwrap();
        let src = source_of(i).unwrap_or_default();
        let meta = script_meta(i);
        let children = i.children().to_vec();
        if children.is_empty() {
            let file = dir.join(format!("{}{}", i.name, suffix(&i.class)));
            std::fs::write(&file, src)?;
            self.files.push(file);
            if !meta.is_empty() {
                let m = dir.join(format!("{}.meta.json", i.name));
                std::fs::write(
                    &m,
                    serde_json::to_string_pretty(&serde_json::json!({ "properties": meta }))?,
                )?;
                self.files.push(m);
            }
        } else {
            let sub = dir.join(&i.name);
            std::fs::create_dir_all(&sub)?;
            let file = sub.join(format!("init{}", suffix(&i.class)));
            std::fs::write(&file, src)?;
            self.files.push(file);
            if !meta.is_empty() {
                let m = sub.join("init.meta.json");
                std::fs::write(
                    &m,
                    serde_json::to_string_pretty(&serde_json::json!({ "properties": meta }))?,
                )?;
                self.files.push(m);
            }
            for c in children {
                self.write_script(c, &sub)?;
            }
        }
        self.extracted.push(r);
        Ok(())
    }

    /// Walks a container (service or Folder) whose scripts go to `dir`. Returns true if anything
    /// was written under it.
    fn container(&mut self, r: Ref, dir: &Path) -> anyhow::Result<bool> {
        let children = self.dom.get_by_ref(r).unwrap().children().to_vec();
        // Sibling names that collide (case-insensitive file systems, or plain duplicates).
        let mut count: HashMap<String, usize> = HashMap::new();
        for c in &children {
            *count
                .entry(self.dom.get_by_ref(*c).unwrap().name.to_lowercase())
                .or_default() += 1;
        }
        let mut wrote = false;
        for c in children {
            let ci = self.dom.get_by_ref(c).unwrap();
            let dup = count[&ci.name.to_lowercase()] > 1;
            if is_script(ci) {
                if dup {
                    self.leave_all(c, "another instance has the same name");
                    continue;
                }
                match self.script_tree_ok(c) {
                    Ok(()) => {
                        std::fs::create_dir_all(dir)?;
                        self.write_script(c, dir)?;
                        wrote = true;
                    }
                    Err(why) => self.leave_all(c, why),
                }
            } else if ci.class == "Folder" {
                let has_scripts = self.dom.descendants_of(c).any(is_script);
                if !has_scripts {
                    continue;
                }
                if dup || !name_ok(&ci.name) || has_tags_or_attributes(ci) {
                    self.leave_all(c, "the folder's name or attributes cannot be represented");
                    continue;
                }
                let sub = dir.join(&ci.name);
                if self.container(c, &sub)? {
                    // Rojo must not delete the folder's other contents, which stay in the world.
                    let meta = sub.join("init.meta.json");
                    std::fs::write(&meta, "{\n  \"ignoreUnknownInstances\": true\n}\n")?;
                    self.files.push(meta);
                    wrote = true;
                }
            } else if self.dom.descendants_of(c).any(is_script) {
                self.leave_all(
                    c,
                    &format!(
                        "inside a {} (only Folders are turned into folders)",
                        ci.class
                    ),
                );
            }
        }
        Ok(wrote)
    }
}

fn child_named<'a>(dom: &'a WeakDom, parent: Ref, class: &str) -> Option<&'a Instance> {
    dom.get_by_ref(parent)?
        .children()
        .iter()
        .filter_map(|c| dom.get_by_ref(*c))
        .find(|i| i.class == class)
}

/// Imports `source` into `code_dir` (a new Rojo project) and `world` (the place without the extracted
/// scripts). A read-only copy of the original goes to `backups_dir`. Refuses to overwrite anything.
pub fn import_place(
    source: &Path,
    code_dir: &Path,
    world: &Path,
    backups_dir: &Path,
    project_name: &str,
) -> anyhow::Result<ImportReport> {
    let src_dir = code_dir.join("src");
    if src_dir.exists() && std::fs::read_dir(&src_dir)?.next().is_some() {
        bail!(
            "{} already has code: import into an empty folder",
            src_dir.display()
        );
    }
    anyhow::ensure!(
        !code_dir.join("default.project.json").exists(),
        "{} already has a default.project.json",
        code_dir.display()
    );
    anyhow::ensure!(!world.exists(), "{} already exists", world.display());

    let mut dom = read_place(source)?;
    let root = dom.root_ref();

    // 1. The untouched original, read-only.
    std::fs::create_dir_all(backups_dir)?;
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("rbxl");
    let original = backups_dir.join(format!(
        "original-{}.{ext}",
        crate::util::stamp(crate::util::now())
    ));
    std::fs::copy(source, &original)?;
    let mut perm = std::fs::metadata(&original)?.permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&original, perm)?;

    // 2. Scripts → files.
    let mut walk = Walk {
        dom: &dom,
        extracted: vec![],
        files: vec![],
        left: vec![],
    };
    let mut mapped: Vec<(&[&str], PathBuf)> = vec![];
    for (class, tree_path) in CODE_ROOTS {
        let r = if tree_path.len() == 2 {
            child_named(&dom, root, "StarterPlayer")
                .and_then(|sp| child_named(&dom, sp.referent(), class))
        } else {
            child_named(&dom, root, class)
        };
        let Some(r) = r.map(|i| i.referent()) else {
            continue;
        };
        let dir = src_dir.join(tree_path.join("/"));
        if walk.container(r, &dir)? {
            mapped.push((tree_path, dir));
        }
    }
    // Scripts anywhere else stay in the world.
    let elsewhere: Vec<Ref> = dom
        .descendants()
        .filter(|i| is_script(i))
        .map(|i| i.referent())
        .filter(|r| {
            !walk.extracted.contains(r) && !walk.left.iter().any(|l| l.path == walk.path_of(*r))
        })
        .collect();
    for r in elsewhere {
        let in_code_root = dom
            .ancestors_of(r)
            .any(|a| CODE_ROOTS.iter().any(|(c, _)| a.class == *c));
        if !in_code_root {
            walk.leave(r, "outside the code services (parts, models, UI…)");
        }
    }
    let Walk {
        extracted,
        mut files,
        mut left,
        ..
    } = walk;

    // 3. Rojo project: each mapped service syncs its folder without deleting what Rojo does not know.
    let mut tree = serde_json::Map::new();
    tree.insert("$className".into(), "DataModel".into());
    let mut starter_player = serde_json::Map::new();
    for (tree_path, dir) in &mapped {
        let rel = dir
            .strip_prefix(code_dir)
            .unwrap()
            .to_string_lossy()
            .to_string();
        let node = serde_json::json!({
            "$className": tree_path.last().unwrap(),
            "$path": rel,
            "$ignoreUnknownInstances": true,
        });
        if tree_path.len() == 2 {
            starter_player.insert(tree_path[1].to_string(), node);
        } else {
            tree.insert(tree_path[0].to_string(), node);
        }
    }
    if !starter_player.is_empty() {
        starter_player.insert("$className".into(), "StarterPlayer".into());
        starter_player.insert("$ignoreUnknownInstances".into(), true.into());
        tree.insert(
            "StarterPlayer".into(),
            serde_json::Value::Object(starter_player),
        );
    }
    let project = code_dir.join("default.project.json");
    std::fs::create_dir_all(code_dir)?;
    std::fs::write(
        &project,
        serde_json::to_string_pretty(&serde_json::json!({ "name": project_name, "tree": tree }))?
            + "\n",
    )?;
    files.push(project.clone());

    // 4. World without the extracted scripts (Rojo puts them back from the files).
    let n = extracted.len();
    for r in &extracted {
        if dom.get_by_ref(*r).is_some() {
            dom.destroy(*r);
        }
    }
    if let Some(parent) = world.parent() {
        std::fs::create_dir_all(parent)?;
    }
    write_place(&dom, world)?;

    left.sort_by(|a, b| a.path.cmp(&b.path));
    left.dedup();
    let report = ImportReport {
        source: source.to_path_buf(),
        original_copy: original,
        world: world.to_path_buf(),
        project,
        scripts_extracted: n,
        files,
        left_in_world: left,
    };
    let md = report_markdown(&report, code_dir);
    std::fs::write(code_dir.join("IMPORT.md"), md)?;
    Ok(report)
}

fn report_markdown(r: &ImportReport, code_dir: &Path) -> String {
    let mut s = String::from("# Import report\n\n");
    s += &format!(
        "Imported from `{}`. The original is kept read-only at `{}`.\n\n",
        r.source.display(),
        r.original_copy.display()
    );
    s += &format!(
        "- {} scripts extracted into `src/` (Luau, Rojo layout).\n- World without them: `{}` — \
         open it in Studio and run `rojo serve` to sync the code onto it. Uploads from RoVibe put the code \
         back in themselves (`rojo build`, merged onto the world); never upload this file by other means.\n\n",
        r.scripts_extracted,
        r.world.display()
    );
    if r.left_in_world.is_empty() {
        s += "Every script was extracted.\n";
    } else {
        s += "## Scripts left in the world\n\nThese still live inside the place; move them by hand if needed.\n\n";
        let mut by_why: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for l in &r.left_in_world {
            by_why.entry(&l.why).or_default().push(&l.path);
        }
        for (why, paths) in by_why {
            s += &format!("### {why}\n\n");
            for p in paths {
                s += &format!("- `{p}`\n");
            }
            s += "\n";
        }
    }
    let _ = code_dir;
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;
    use rbx_dom_weak::types::{Attributes, Enum};

    fn script(class: &str, name: &str, src: &str) -> InstanceBuilder {
        InstanceBuilder::new(class)
            .with_name(name)
            .with_property("Source", src.to_string())
    }

    fn sample() -> WeakDom {
        let dm = InstanceBuilder::new("DataModel")
            .with_child(
                InstanceBuilder::new("ServerScriptService")
                    .with_name("ServerScriptService")
                    .with_child(script("Script", "Main", "print('server')"))
                    .with_child(
                        script("Script", "Rounds", "-- rounds")
                            .with_property("Disabled", true)
                            .with_property("RunContext", Enum::from_u32(1)),
                    )
                    .with_child(
                        InstanceBuilder::new("Folder")
                            .with_name("Systems")
                            .with_child(
                                script("ModuleScript", "Shop", "return {}").with_child(script(
                                    "ModuleScript",
                                    "Prices",
                                    "return {1}",
                                )),
                            )
                            .with_child(InstanceBuilder::new("RemoteEvent").with_name("Buy")),
                    )
                    .with_child(script("Script", "Dup", "a"))
                    .with_child(script("ModuleScript", "Dup", "b"))
                    .with_child(
                        script("ModuleScript", "Tagged", "x")
                            .with_property("Attributes", Attributes::new().with("Speed", 3.0f64)),
                    ),
            )
            .with_child(
                InstanceBuilder::new("StarterPlayer")
                    .with_name("StarterPlayer")
                    .with_child(
                        InstanceBuilder::new("StarterPlayerScripts")
                            .with_name("StarterPlayerScripts")
                            .with_child(script("LocalScript", "Camera", "-- cam")),
                    ),
            )
            .with_child(
                InstanceBuilder::new("Workspace")
                    .with_name("Workspace")
                    .with_child(
                        InstanceBuilder::new("Part")
                            .with_name("Lava")
                            .with_child(script("Script", "Kill", "-- kill")),
                    ),
            )
            .with_child(
                InstanceBuilder::new("ReplicatedStorage")
                    .with_name("ReplicatedStorage")
                    .with_child(
                        InstanceBuilder::new("Model")
                            .with_name("Car")
                            .with_child(script("Script", "Drive", "-- drive")),
                    ),
            );
        WeakDom::new(dm)
    }

    #[test]
    fn extracts_code_services_and_leaves_the_rest() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("Old Game.rbxlx");
        let dom = sample();
        write_place(&dom, &src).unwrap();
        let code = dir.path().join("Old Game/code");
        let world = dir.path().join("Old Game/worlds/world.rbxl");
        let backups = dir.path().join("Old Game/worlds/backups");
        let r = import_place(&src, &code, &world, &backups, "old-game").unwrap();

        let read = |p: &str| std::fs::read_to_string(code.join(p)).unwrap();
        assert_eq!(
            read("src/ServerScriptService/Main.server.luau"),
            "print('server')"
        );
        assert_eq!(
            read("src/ServerScriptService/Systems/Shop/init.luau"),
            "return {}"
        );
        assert_eq!(
            read("src/ServerScriptService/Systems/Shop/Prices.luau"),
            "return {1}"
        );
        assert!(
            read("src/ServerScriptService/Systems/init.meta.json")
                .contains("ignoreUnknownInstances")
        );
        let meta: serde_json::Value =
            serde_json::from_str(&read("src/ServerScriptService/Rounds.meta.json")).unwrap();
        assert_eq!(meta["properties"]["Enabled"], false);
        assert_eq!(meta["properties"]["RunContext"], "Server");
        assert_eq!(
            read("src/StarterPlayer/StarterPlayerScripts/Camera.client.luau"),
            "-- cam"
        );
        assert_eq!(r.scripts_extracted, 5);

        let project: serde_json::Value =
            serde_json::from_str(&read("default.project.json")).unwrap();
        assert_eq!(
            project["tree"]["ServerScriptService"]["$path"],
            "src/ServerScriptService"
        );
        assert_eq!(
            project["tree"]["ServerScriptService"]["$ignoreUnknownInstances"],
            true
        );
        assert_eq!(
            project["tree"]["StarterPlayer"]["StarterPlayerScripts"]["$path"],
            "src/StarterPlayer/StarterPlayerScripts"
        );
        assert!(project["tree"].get("ReplicatedStorage").is_none());

        let left: Vec<&str> = r.left_in_world.iter().map(|l| l.path.as_str()).collect();
        for p in [
            "ServerScriptService.Dup",
            "ServerScriptService.Tagged",
            "Workspace.Lava.Kill",
            "ReplicatedStorage.Car.Drive",
        ] {
            assert!(left.iter().any(|l| l.ends_with(p)), "{p} not in {left:?}");
        }
        assert!(read("IMPORT.md").contains("Lava"));

        // The world keeps everything but the extracted scripts; the original is untouched.
        let w = read_place(&world).unwrap();
        let names: Vec<&str> = w.descendants().map(|i| i.name.as_str()).collect();
        assert!(names.contains(&"Kill") && names.contains(&"Buy") && names.contains(&"Systems"));
        assert!(!names.contains(&"Main") && !names.contains(&"Shop") && !names.contains(&"Camera"));
        assert!(r.original_copy.metadata().unwrap().permissions().readonly());
        let o = read_place(&src).unwrap();
        assert!(o.descendants().any(|i| i.name == "Main"));

        // Never twice into the same folder.
        assert!(import_place(&src, &code, &world, &backups, "old-game").is_err());
    }
}

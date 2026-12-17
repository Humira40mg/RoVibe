//! `place_lint`: checks a game's world file (`.rbxl`) without Studio, in a second, even while another agent
//! holds Studio. It looks for what often goes wrong in places built by hand or by AI: parts that fall at the
//! start, scripts that never run where they are, scripts living only in the world, empty asset ids, too many
//! shadow lights, parts too large for physics and streaming.

use std::collections::BTreeMap;
use std::path::Path;

use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{Instance, WeakDom};
use serde::Serialize;

const PART_CLASSES: [&str; 9] = [
    "Part",
    "MeshPart",
    "UnionOperation",
    "IntersectOperation",
    "NegateOperation",
    "WedgePart",
    "CornerWedgePart",
    "TrussPart",
    "SpawnLocation",
];
const LIGHTS: [&str; 3] = ["PointLight", "SpotLight", "SurfaceLight"];
/// Joints and constraints that hold an unanchored part in place (or move it on purpose).
const HOLDERS: [&str; 14] = [
    "Weld",
    "WeldConstraint",
    "Motor6D",
    "Motor",
    "Snap",
    "ManualWeld",
    "RigidConstraint",
    "HingeConstraint",
    "BallSocketConstraint",
    "RopeConstraint",
    "PrismaticConstraint",
    "AlignPosition",
    "LinearVelocity",
    "VehicleSeat",
];
/// Services whose contents are templates, not part of the running world.
const STORAGE: [&str; 3] = ["ServerStorage", "ReplicatedStorage", "Lighting"];
const MAX_EXAMPLES: usize = 5;
const SHADOW_LIGHTS_MAX: usize = 40;
const STREAMING_PARTS: usize = 10_000;
const PARTS_MAX: usize = 60_000;
const HUGE: f32 = 2048.0;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    /// `error` (breaks the game), `warning` (likely wrong), `info`.
    pub severity: String,
    pub what: String,
    pub count: usize,
    pub examples: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Report {
    pub file: String,
    pub instances: usize,
    pub parts: usize,
    pub scripts: usize,
    pub findings: Vec<Finding>,
}

impl Report {
    pub fn text(&self) -> String {
        let mut out = format!(
            "{}: {} instances, {} parts, {} scripts in the world file.\n",
            self.file, self.instances, self.parts, self.scripts
        );
        if self.findings.is_empty() {
            out.push_str("Nothing found.\n");
        }
        for f in &self.findings {
            out.push_str(&format!("- {}: {} ({})", f.severity, f.what, f.count));
            if !f.examples.is_empty() {
                out.push_str(&format!(": {}", f.examples.join(", ")));
                if f.count > f.examples.len() {
                    out.push_str(", …");
                }
            }
            out.push('\n');
        }
        out
    }
}

fn prop<'a>(i: &'a Instance, name: &str) -> Option<&'a Variant> {
    i.properties.get(&rbx_dom_weak::ustr(name))
}

fn bool_prop(i: &Instance, name: &str) -> Option<bool> {
    match prop(i, name) {
        Some(Variant::Bool(b)) => Some(*b),
        _ => None,
    }
}

fn content(i: &Instance, names: &[&str]) -> Option<String> {
    for n in names {
        match prop(i, n) {
            Some(Variant::ContentId(c)) => return Some(c.as_str().to_string()),
            Some(Variant::Content(c)) => {
                if c.as_object().is_some() {
                    return Some("object".into());
                }
                return Some(c.as_uri().unwrap_or_default().to_string());
            }
            Some(Variant::String(s)) => return Some(s.clone()),
            _ => {}
        }
    }
    None
}

#[derive(Default)]
struct Acc {
    items: BTreeMap<&'static str, (String, Vec<String>, usize)>,
}

impl Acc {
    fn add(&mut self, key: &'static str, severity: &str, path: &str) {
        let e = self
            .items
            .entry(key)
            .or_insert_with(|| (severity.to_string(), vec![], 0));
        e.2 += 1;
        if e.1.len() < MAX_EXAMPLES {
            e.1.push(path.to_string());
        }
    }
}

/// Checks a world file.
pub fn lint(file: &Path) -> anyhow::Result<Report> {
    let dom = crate::place_import::read_place(file)?;
    Ok(lint_dom(&dom, &file.to_string_lossy()))
}

pub fn lint_dom(dom: &WeakDom, file: &str) -> Report {
    let mut r = Report {
        file: file.to_string(),
        ..Report::default()
    };
    let mut acc = Acc::default();
    let mut shadow_lights = 0usize;
    let mut streaming: Option<bool> = None;
    // (ref, path, service, inside a character/model that moves on purpose, inside a tool/accessory)
    let mut stack: Vec<(Ref, String, String, bool)> = vec![];
    for c in dom.root().children() {
        if let Some(i) = dom.get_by_ref(*c) {
            if i.class == "Workspace" {
                streaming = bool_prop(i, "StreamingEnabled");
            }
            stack.push((*c, i.name.to_string(), i.class.to_string(), false));
        }
    }
    while let Some((rf, path, service, moving)) = stack.pop() {
        let Some(i) = dom.get_by_ref(rf) else {
            continue;
        };
        r.instances += 1;
        let class = i.class.as_str();
        let children: Vec<&Instance> = i
            .children()
            .iter()
            .filter_map(|c| dom.get_by_ref(*c))
            .collect();
        let moving_here = moving
            || matches!(class, "Tool" | "Accessory" | "Accoutrement" | "Hat")
            || (class == "Model"
                && children
                    .iter()
                    .any(|c| matches!(c.class.as_str(), "Humanoid" | "AnimationController")));
        let in_storage = STORAGE.contains(&service.as_str());
        if PART_CLASSES.contains(&class) {
            r.parts += 1;
            let held = children.iter().any(|c| HOLDERS.contains(&c.class.as_str()))
                || HOLDERS.contains(&class);
            if bool_prop(i, "Anchored") == Some(false) && !moving_here && !held && !in_storage {
                acc.add("unanchored", "warning", &path);
            }
            if let Some(Variant::Vector3(s)) = prop(i, "Size") {
                if s.x > HUGE || s.y > HUGE || s.z > HUGE {
                    acc.add("huge", "warning", &path);
                }
            }
            if class == "MeshPart"
                && content(i, &["MeshId", "MeshContent"]).is_some_and(|c| c.is_empty())
            {
                acc.add("empty_mesh", "warning", &path);
            }
        }
        match class {
            "Script" | "LocalScript" | "ModuleScript" => {
                r.scripts += 1;
                let source = match prop(i, "Source") {
                    Some(Variant::String(s)) => s.trim().len(),
                    _ => 0,
                };
                if source > 0 {
                    acc.add("world_scripts", "info", &path);
                }
                let run_context = match prop(i, "RunContext") {
                    Some(Variant::Enum(e)) => e.to_u32(),
                    _ => 0,
                };
                if class == "LocalScript"
                    && matches!(
                        service.as_str(),
                        "Workspace" | "ServerScriptService" | "ServerStorage"
                    )
                    && !moving_here
                {
                    acc.add("local_never_runs", "error", &path);
                }
                if class == "Script"
                    && run_context == 0
                    && matches!(
                        service.as_str(),
                        "ReplicatedStorage" | "ReplicatedFirst" | "StarterGui" | "StarterPack"
                    )
                {
                    acc.add("script_never_runs", "warning", &path);
                }
            }
            "Decal" | "Texture" => {
                if content(i, &["Texture", "TextureContent"]).is_some_and(|c| c.is_empty()) {
                    acc.add("empty_texture", "warning", &path);
                }
            }
            "Sound" => {
                if content(i, &["SoundId", "AudioContent"]).is_some_and(|c| c.is_empty()) {
                    acc.add("empty_sound", "warning", &path);
                }
            }
            c if LIGHTS.contains(&c)
                && bool_prop(i, "Shadows") == Some(true)
                && bool_prop(i, "Enabled") != Some(false) =>
            {
                shadow_lights += 1;
            }
            _ => {}
        }
        for c in i.children() {
            if let Some(ci) = dom.get_by_ref(*c) {
                stack.push((
                    *c,
                    format!("{path}.{}", ci.name),
                    service.clone(),
                    moving_here,
                ));
            }
        }
    }
    let what = |k: &str| -> &'static str {
        match k {
            "unanchored" => {
                "unanchored parts with no weld or constraint: they fall or drift when the game starts"
            }
            "huge" => "parts larger than 2048 studs on a side (physics and streaming trouble)",
            "empty_mesh" => "MeshParts with no mesh",
            "world_scripts" => {
                "scripts that live only in the world file, not in the code folder (agents do not see them in the code)"
            }
            "local_never_runs" => {
                "LocalScripts where they never run (Workspace outside a character, server services)"
            }
            "script_never_runs" => "Scripts (legacy run context) in a place where they never run",
            "empty_texture" => "Decals or Textures with no image",
            "empty_sound" => "Sounds with no audio",
            _ => "other",
        }
    };
    for (k, (sev, ex, n)) in acc.items {
        r.findings.push(Finding {
            severity: sev,
            what: what(k).into(),
            count: n,
            examples: ex,
        });
    }
    if shadow_lights > SHADOW_LIGHTS_MAX {
        r.findings.push(Finding {
            severity: "warning".into(),
            what: format!("{shadow_lights} lights cast shadows (more than {SHADOW_LIGHTS_MAX} costs frames on phones)"),
            count: shadow_lights,
            examples: vec![],
        });
    }
    if streaming == Some(false) && r.parts > STREAMING_PARTS {
        r.findings.push(Finding {
            severity: "warning".into(),
            what: format!(
                "Workspace.StreamingEnabled is off with {} parts: phones load the whole map",
                r.parts
            ),
            count: 1,
            examples: vec![],
        });
    }
    if r.parts > PARTS_MAX {
        r.findings.push(Finding {
            severity: "info".into(),
            what: format!("{} parts in the world: heavy for phones", r.parts),
            count: r.parts,
            examples: vec![],
        });
    }
    let rank = |s: &str| match s {
        "error" => 0,
        "warning" => 1,
        _ => 2,
    };
    r.findings
        .sort_by_key(|f| (rank(&f.severity), std::cmp::Reverse(f.count)));
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use rbx_dom_weak::InstanceBuilder;
    use rbx_dom_weak::types::Vector3;

    #[test]
    fn finds_the_usual_mistakes() {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        let ws = dom.insert(
            root,
            InstanceBuilder::new("Workspace").with_property("StreamingEnabled", false),
        );
        dom.insert(
            ws,
            InstanceBuilder::new("Part")
                .with_name("Loose")
                .with_property("Anchored", false)
                .with_property("Size", Vector3::new(4.0, 1.0, 2.0)),
        );
        let welded = dom.insert(
            ws,
            InstanceBuilder::new("Part")
                .with_name("Welded")
                .with_property("Anchored", false),
        );
        dom.insert(welded, InstanceBuilder::new("WeldConstraint"));
        let npc = dom.insert(ws, InstanceBuilder::new("Model").with_name("Npc"));
        dom.insert(npc, InstanceBuilder::new("Humanoid"));
        dom.insert(
            npc,
            InstanceBuilder::new("Part")
                .with_name("Torso")
                .with_property("Anchored", false),
        );
        dom.insert(
            ws,
            InstanceBuilder::new("Part")
                .with_name("Floor")
                .with_property("Anchored", true)
                .with_property("Size", Vector3::new(5000.0, 1.0, 5000.0)),
        );
        dom.insert(
            ws,
            InstanceBuilder::new("LocalScript")
                .with_name("Lost")
                .with_property("Source", "print('hi')"),
        );
        let rs = dom.insert(root, InstanceBuilder::new("ReplicatedStorage"));
        dom.insert(
            rs,
            InstanceBuilder::new("Part")
                .with_name("Template")
                .with_property("Anchored", false),
        );
        dom.insert(
            rs,
            InstanceBuilder::new("Sound")
                .with_name("Click")
                .with_property("SoundId", rbx_dom_weak::types::ContentId::from("")),
        );
        let r = lint_dom(&dom, "world.rbxl");
        let t = r.text();
        assert_eq!(r.parts, 5, "{t}");
        let find = |w: &str| r.findings.iter().find(|f| f.what.starts_with(w));
        let loose = find("unanchored").expect(&t);
        assert_eq!(loose.count, 1, "{t}");
        assert_eq!(loose.examples, vec!["Workspace.Loose".to_string()]);
        assert_eq!(find("parts larger").expect(&t).count, 1);
        assert_eq!(find("LocalScripts where").expect(&t).severity, "error");
        assert!(find("scripts that live only").is_some(), "{t}");
        assert!(find("Sounds with no audio").is_some(), "{t}");
        assert_eq!(r.findings[0].severity, "error", "errors first: {t}");
    }
}

//! `roblox_api`: answers "does this class have this member, is it deprecated, what does it take?" from
//! Roblox's own API dump (the JSON Studio publishes, mirrored by the Roblox Client Tracker), downloaded once
//! and refreshed weekly. Agents check an API here instead of inventing one.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::Context;
use serde_json::Value;

use crate::paths::Paths;

pub const DUMP_URL: &str =
    "https://raw.githubusercontent.com/MaximumADHD/Roblox-Client-Tracker/roblox/API-Dump.json";
const MAX_AGE_S: u64 = 7 * 86_400;
const MAX_LISTED: usize = 60;

pub fn dump_file(paths: &Paths) -> PathBuf {
    paths.data_dir.join("roblox").join("API-Dump.json")
}

/// The API dump, downloaded when missing or older than a week (the old one is kept when the download
/// fails).
pub fn ensure(paths: &Paths) -> anyhow::Result<PathBuf> {
    let f = dump_file(paths);
    let age = std::fs::metadata(&f)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .map(|d| d.as_secs());
    if age.is_some_and(|a| a < MAX_AGE_S) {
        return Ok(f);
    }
    let got = (|| -> anyhow::Result<String> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        let text = agent
            .get(DUMP_URL)
            .call()?
            .body_mut()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_string()?;
        let v: Value = serde_json::from_str(&text).context("not JSON")?;
        anyhow::ensure!(v["Classes"].is_array(), "not a Roblox API dump");
        Ok(text)
    })();
    match got {
        Ok(text) => {
            if let Some(d) = f.parent() {
                std::fs::create_dir_all(d)?;
            }
            crate::util::write_atomic(&f, text.as_bytes())?;
            Ok(f)
        }
        Err(e) if f.is_file() => {
            eprintln!("rovibe: Roblox API not refreshed ({e:#}); using the old copy");
            Ok(f)
        }
        Err(e) => Err(e).context(format!("downloading the Roblox API ({DUMP_URL})")),
    }
}

pub fn load(file: &Path) -> anyhow::Result<Value> {
    let t = std::fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))?;
    serde_json::from_str(&t).context("the Roblox API file is not valid JSON")
}

fn tags(v: &Value) -> Vec<String> {
    v["Tags"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t.as_str().map(str::to_string))
        .collect()
}

/// Replacements for common deprecated names (the dump rarely says what replaces them).
const REPLACEMENTS: [(&str, &str); 22] = [
    ("Velocity", "AssemblyLinearVelocity"),
    ("RotVelocity", "AssemblyAngularVelocity"),
    ("Remove", "Destroy"),
    ("FindPartOnRay", "workspace:Raycast"),
    (
        "FindPartOnRayWithIgnoreList",
        "workspace:Raycast with RaycastParams",
    ),
    (
        "FindPartOnRayWithWhitelist",
        "workspace:Raycast with RaycastParams",
    ),
    ("BodyVelocity", "LinearVelocity"),
    ("BodyPosition", "AlignPosition"),
    ("BodyGyro", "AlignOrientation"),
    ("BodyAngularVelocity", "AngularVelocity"),
    ("BodyForce", "VectorForce"),
    ("BodyThrust", "VectorForce"),
    ("RocketPropulsion", "LinearVelocity and AlignOrientation"),
    ("Hint", "a TextLabel in a ScreenGui"),
    ("Message", "a TextLabel in a ScreenGui"),
    ("GetPlayers", "Players:GetPlayers"),
    ("LoadAnimation", "Animator:LoadAnimation"),
    ("SetPrimaryPartCFrame", "PivotTo"),
    ("GetPrimaryPartCFrame", "GetPivot"),
    ("TranslateBy", "PivotTo"),
    ("MoveTo", "PivotTo (on a Model)"),
    ("IsLoaded", "game.Loaded / game:IsLoaded() (DataModel only)"),
];

/// Luau globals that are not in the API dump.
const GLOBALS: [(&str, &str); 6] = [
    ("wait", "deprecated global: use task.wait"),
    ("spawn", "deprecated global: use task.spawn"),
    ("delay", "deprecated global: use task.delay"),
    (
        "tick",
        "use os.clock (timing) or os.time / DateTime (dates)",
    ),
    ("elapsedTime", "deprecated: use os.clock"),
    (
        "Instance.new",
        "Instance.new(className): any class without the NotCreatable tag",
    ),
];

/// The replacement Roblox names for a deprecated member, if any.
fn preferred(v: &Value) -> Option<String> {
    if let Some(r) = v["Name"]
        .as_str()
        .and_then(|n| REPLACEMENTS.iter().find(|(o, _)| *o == n))
    {
        return Some(r.1.to_string());
    }
    v["Tags"].as_array()?.iter().find_map(|t| {
        let p = &t["PreferredDescriptor"];
        p["Name"].as_str().map(|n| match p["MemberType"].as_str() {
            Some(k) => format!("{n} ({k})"),
            None => n.to_string(),
        })
    })
}

fn type_name(t: &Value) -> String {
    match t["Category"].as_str() {
        Some("Primitive") if t["Name"] == "null" => "nil".into(),
        Some("Enum") => format!("Enum.{}", t["Name"].as_str().unwrap_or("?")),
        _ => t["Name"].as_str().unwrap_or("?").to_string(),
    }
}

fn security(m: &Value) -> Option<String> {
    let s = &m["Security"];
    let levels: Vec<&str> = match s {
        Value::String(x) => vec![x.as_str()],
        Value::Object(o) => o.values().filter_map(|v| v.as_str()).collect(),
        _ => vec![],
    };
    levels
        .into_iter()
        .find(|l| *l != "None")
        .map(|l| l.to_string())
}

fn signature(m: &Value) -> String {
    let kind = m["MemberType"].as_str().unwrap_or("?");
    let name = m["Name"].as_str().unwrap_or("?");
    match kind {
        "Property" => format!(".{name}: {}", type_name(&m["ValueType"])),
        "Function" | "Callback" => {
            let params: Vec<String> = m["Parameters"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    let mut s = format!(
                        "{}: {}",
                        p["Name"].as_str().unwrap_or("?"),
                        type_name(&p["Type"])
                    );
                    if let Some(d) = p["Default"].as_str() {
                        s.push_str(&format!(" = {d}"));
                    }
                    s
                })
                .collect();
            let ret = match &m["ReturnType"] {
                Value::Array(a) => a.iter().map(type_name).collect::<Vec<_>>().join(", "),
                t => type_name(t),
            };
            let sep = if kind == "Function" { ":" } else { "." };
            format!("{sep}{name}({}) -> {ret}", params.join(", "))
        }
        "Event" => {
            let params: Vec<String> = m["Parameters"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    format!(
                        "{}: {}",
                        p["Name"].as_str().unwrap_or("?"),
                        type_name(&p["Type"])
                    )
                })
                .collect();
            format!(".{name}:Connect(function({}))", params.join(", "))
        }
        _ => name.to_string(),
    }
}

fn member_text(class: &str, m: &Value) -> String {
    let kind = m["MemberType"].as_str().unwrap_or("?");
    let mut out = format!("{class}{} ({kind})", signature(m));
    let t = tags(m);
    let notes: Vec<&str> = t
        .iter()
        .map(String::as_str)
        .filter(|t| {
            matches!(
                *t,
                "Deprecated"
                    | "ReadOnly"
                    | "Yields"
                    | "NotReplicated"
                    | "Hidden"
                    | "CustomLuaState"
            )
        })
        .collect();
    if !notes.is_empty() {
        out.push_str(&format!(" [{}]", notes.join(", ")));
    }
    if t.iter().any(|t| t == "Deprecated") {
        match preferred(m) {
            Some(p) => out.push_str(&format!(" — deprecated: use {p}")),
            None if m["Name"]
                .as_str()
                .is_some_and(|n| n.starts_with(|c: char| c.is_ascii_lowercase())) =>
            {
                out.push_str(" — deprecated lower-case alias: use the capitalised name")
            }
            None => out.push_str(" — deprecated: do not use in new code"),
        }
    }
    if let Some(s) = security(m) {
        out.push_str(&format!(
            " — security {s}: game scripts cannot use it (plugins or the engine only)"
        ));
    }
    if let Some(ts) = m["ThreadSafety"].as_str() {
        if ts == "Safe" || ts == "ReadSafe" {
            out.push_str(&format!(" (parallel Luau: {ts})"));
        }
    }
    out
}

fn find_class<'a>(api: &'a Value, name: &str) -> Option<&'a Value> {
    let l = name.to_lowercase();
    api["Classes"]
        .as_array()?
        .iter()
        .find(|c| c["Name"].as_str().is_some_and(|n| n.to_lowercase() == l))
}

fn find_enum<'a>(api: &'a Value, name: &str) -> Option<&'a Value> {
    let l = name.to_lowercase();
    api["Enums"]
        .as_array()?
        .iter()
        .find(|c| c["Name"].as_str().is_some_and(|n| n.to_lowercase() == l))
}

/// Superclasses, nearest first.
fn ancestors<'a>(api: &'a Value, c: &'a Value) -> Vec<&'a Value> {
    let mut out = vec![];
    let mut cur = c;
    while let Some(s) = cur["Superclass"].as_str() {
        if s == "<<<ROOT>>>" {
            break;
        }
        match find_class(api, s) {
            Some(p) if out.len() < 20 => {
                out.push(p);
                cur = p;
            }
            _ => break,
        }
    }
    out
}

/// Names close to `q` among classes (and enums with `Enum.`), for "did you mean".
fn close_names(api: &Value, q: &str, key: &str) -> Vec<String> {
    let l = q.to_lowercase();
    let mut out: Vec<(usize, String)> = api[key]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["Name"].as_str())
        .filter_map(|n| {
            let nl = n.to_lowercase();
            let d = if nl.contains(&l) || l.contains(&nl) {
                nl.len().abs_diff(l.len())
            } else {
                let common = nl
                    .chars()
                    .zip(l.chars())
                    .take_while(|(a, b)| a == b)
                    .count();
                if common >= 3 {
                    100 - common
                } else {
                    return None;
                }
            };
            Some((d, n.to_string()))
        })
        .collect();
    out.sort();
    out.into_iter().take(5).map(|(_, n)| n).collect()
}

/// Looks up `Class`, `Class.Member` (or `Class:Member`), `Enum.Name`, `Enum.Name.Item`, or a member name
/// alone (every class that has it).
pub fn lookup(api: &Value, query: &str) -> String {
    let q = query
        .trim()
        .trim_start_matches("game:GetService(")
        .trim_end_matches(')');
    let q = q.trim_matches(['"', '\'']);
    if let Some((g, note)) = GLOBALS.iter().find(|(g, _)| *g == q) {
        return format!("{g}: {note}");
    }
    let parts: Vec<&str> = q.split(['.', ':']).filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return "Give a class (Humanoid), a member (Humanoid.MoveTo) or an enum (Enum.Material)."
            .into();
    }
    if parts[0] == "Enum" {
        let Some(name) = parts.get(1) else {
            return "Give the enum's name: Enum.Material".into();
        };
        let Some(e) = find_enum(api, name) else {
            let close = close_names(api, name, "Enums");
            return format!(
                "No enum « {name} » in the Roblox API.{}",
                if close.is_empty() {
                    String::new()
                } else {
                    format!(" Close: {}", close.join(", "))
                }
            );
        };
        let en = e["Name"].as_str().unwrap_or("?");
        let items: Vec<&Value> = e["Items"].as_array().into_iter().flatten().collect();
        if let Some(item) = parts.get(2) {
            let l = item.to_lowercase();
            return match items
                .iter()
                .find(|i| i["Name"].as_str().is_some_and(|n| n.to_lowercase() == l))
            {
                Some(i) => {
                    let mut s = format!(
                        "Enum.{en}.{} = {}",
                        i["Name"].as_str().unwrap_or("?"),
                        i["Value"]
                    );
                    if tags(i).iter().any(|t| t == "Deprecated") {
                        s.push_str(" [Deprecated]");
                    }
                    s
                }
                None => format!(
                    "Enum.{en} has no item « {item} ». Items: {}",
                    items
                        .iter()
                        .filter_map(|i| i["Name"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            };
        }
        let mut s = format!("Enum.{en}");
        if tags(e).iter().any(|t| t == "Deprecated") {
            s.push_str(" [Deprecated]");
        }
        s.push_str(": ");
        s.push_str(
            &items
                .iter()
                .map(|i| {
                    let mut x = format!("{} ({})", i["Name"].as_str().unwrap_or("?"), i["Value"]);
                    if tags(i).iter().any(|t| t == "Deprecated") {
                        x.push_str(" deprecated");
                    }
                    x
                })
                .collect::<Vec<_>>()
                .join(", "),
        );
        return s;
    }
    match find_class(api, parts[0]) {
        Some(c) => {
            let cname = c["Name"].as_str().unwrap_or("?").to_string();
            let mut chain = vec![c];
            chain.extend(ancestors(api, c));
            if let Some(member) = parts.get(1) {
                let l = member.to_lowercase();
                for k in &chain {
                    if let Some(m) = k["Members"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|m| m["Name"].as_str().is_some_and(|n| n.to_lowercase() == l))
                    {
                        let owner = k["Name"].as_str().unwrap_or("?");
                        let mut s = member_text(&cname, m);
                        if owner != cname {
                            s.push_str(&format!(" (inherited from {owner})"));
                        }
                        return s;
                    }
                }
                let mut close: Vec<String> = chain
                    .iter()
                    .flat_map(|k| k["Members"].as_array().into_iter().flatten())
                    .filter_map(|m| m["Name"].as_str())
                    .filter(|n| {
                        let nl = n.to_lowercase();
                        nl.contains(&l) || l.contains(&nl) || nl.starts_with(&l[..l.len().min(4)])
                    })
                    .map(str::to_string)
                    .collect();
                close.sort();
                close.dedup();
                close.truncate(8);
                return format!(
                    "{cname} has no member « {member} » (nor its superclasses {}).{}",
                    chain[1..]
                        .iter()
                        .filter_map(|k| k["Name"].as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    if close.is_empty() {
                        String::new()
                    } else {
                        format!(" Close: {}", close.join(", "))
                    }
                );
            }
            class_text(c, &chain)
        }
        None if parts.len() == 1 => member_everywhere(api, parts[0]),
        None => {
            let close = close_names(api, parts[0], "Classes");
            format!(
                "No class « {} » in the Roblox API.{}",
                parts[0],
                if close.is_empty() {
                    String::new()
                } else {
                    format!(" Close: {}", close.join(", "))
                }
            )
        }
    }
}

fn class_text(c: &Value, chain: &[&Value]) -> String {
    let cname = c["Name"].as_str().unwrap_or("?");
    let mut out = cname.to_string();
    if chain.len() > 1 {
        out.push_str(&format!(
            " (inherits {})",
            chain[1..]
                .iter()
                .filter_map(|k| k["Name"].as_str())
                .collect::<Vec<_>>()
                .join(" → ")
        ));
    }
    let t = tags(c);
    if !t.is_empty() {
        out.push_str(&format!(" [{}]", t.join(", ")));
    }
    if t.iter().any(|t| t == "Service") {
        out.push_str(&format!(" — get it with game:GetService(\"{cname}\")"));
    }
    if t.iter().any(|t| t == "NotCreatable") {
        out.push_str(" — Instance.new cannot create it");
    }
    if t.iter().any(|t| t == "Deprecated") {
        match preferred(c) {
            Some(p) => out.push_str(&format!(" — deprecated: use {p}")),
            None => out.push_str(" — deprecated"),
        }
    }
    out.push('\n');
    let mut hidden = 0;
    for kind in ["Property", "Function", "Event", "Callback"] {
        let mut names = vec![];
        for m in c["Members"].as_array().into_iter().flatten() {
            if m["MemberType"] != kind {
                continue;
            }
            let mt = tags(m);
            if mt.iter().any(|t| t == "Deprecated" || t == "Hidden") || security(m).is_some() {
                hidden += 1;
                continue;
            }
            names.push(m["Name"].as_str().unwrap_or("?").to_string());
        }
        if names.is_empty() {
            continue;
        }
        let total = names.len();
        names.truncate(MAX_LISTED);
        out.push_str(&format!(
            "{}: {}{}\n",
            match kind {
                "Property" => "Properties",
                "Function" => "Methods",
                "Event" => "Events",
                _ => "Callbacks",
            },
            names.join(", "),
            if total > MAX_LISTED { ", …" } else { "" }
        ));
    }
    if hidden > 0 {
        out.push_str(&format!(
            "({hidden} deprecated, hidden or plugin-only members not listed; ask for one by name.)\n"
        ));
    }
    if chain.len() > 1 {
        out.push_str("Members of the superclasses apply too: ask `Class.Member` for one.\n");
    }
    out
}

fn member_everywhere(api: &Value, name: &str) -> String {
    let l = name.to_lowercase();
    let mut hits = vec![];
    for c in api["Classes"].as_array().into_iter().flatten() {
        for m in c["Members"].as_array().into_iter().flatten() {
            if m["Name"].as_str().is_some_and(|n| n.to_lowercase() == l) {
                hits.push(member_text(c["Name"].as_str().unwrap_or("?"), m));
            }
        }
    }
    if hits.is_empty() {
        let close = close_names(api, name, "Classes");
        return format!(
            "Nothing named « {name} » in the Roblox API (no class, no member).{}",
            if close.is_empty() {
                String::new()
            } else {
                format!(" Classes with a close name: {}", close.join(", "))
            }
        );
    }
    let n = hits.len();
    hits.truncate(15);
    format!(
        "« {name} » is a member of {n} class(es):\n{}{}",
        hits.join("\n"),
        if n > 15 { "\n…" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn api() -> Value {
        serde_json::json!({
            "Classes": [
                {"Name": "Instance", "Superclass": "<<<ROOT>>>", "Tags": ["NotCreatable"], "Members": [
                    {"MemberType": "Function", "Name": "FindFirstChild", "Security": "None",
                     "Parameters": [{"Name": "name", "Type": {"Category": "Primitive", "Name": "string"}},
                                    {"Name": "recursive", "Type": {"Category": "Primitive", "Name": "bool"}, "Default": "false"}],
                     "ReturnType": {"Category": "Class", "Name": "Instance"}},
                    {"MemberType": "Function", "Name": "children", "Security": "None", "Tags": ["Deprecated",
                        {"PreferredDescriptor": {"MemberType": "Function", "Name": "GetChildren"}}],
                     "Parameters": [], "ReturnType": {"Category": "Group", "Name": "Objects"}}
                ]},
                {"Name": "Humanoid", "Superclass": "Instance", "Members": [
                    {"MemberType": "Property", "Name": "WalkSpeed", "Security": {"Read": "None", "Write": "None"},
                     "ValueType": {"Category": "Primitive", "Name": "float"}},
                    {"MemberType": "Event", "Name": "Died", "Security": "None", "Parameters": []},
                    {"MemberType": "Function", "Name": "SecretThing", "Security": "PluginSecurity",
                     "Parameters": [], "ReturnType": {"Category": "Primitive", "Name": "null"}}
                ]},
                {"Name": "Players", "Superclass": "Instance", "Tags": ["NotCreatable", "Service"], "Members": []}
            ],
            "Enums": [{"Name": "Material", "Items": [{"Name": "Plastic", "Value": 256}, {"Name": "Wood", "Value": 512}]}]
        })
    }

    #[test]
    fn answers_classes_members_and_enums() {
        let a = api();
        let t = lookup(&a, "Humanoid");
        assert!(t.contains("Humanoid (inherits Instance)"), "{t}");
        assert!(t.contains("Properties: WalkSpeed"), "{t}");
        assert!(!t.contains("SecretThing"), "{t}");
        assert!(t.contains("1 deprecated, hidden or plugin-only"), "{t}");
        let t = lookup(&a, "humanoid:FindFirstChild");
        assert!(
            t.contains("Humanoid:FindFirstChild(name: string, recursive: bool = false) -> Instance (Function) (inherited from Instance)"),
            "{t}"
        );
        let t = lookup(&a, "Humanoid.children");
        assert!(t.contains("deprecated: use GetChildren (Function)"), "{t}");
        let t = lookup(&a, "Humanoid.SecretThing");
        assert!(t.contains("security PluginSecurity"), "{t}");
        let t = lookup(&a, "Humanoid.JumpPowerr");
        assert!(t.contains("has no member"), "{t}");
        let t = lookup(&a, "Humanoids");
        assert!(t.contains("close name: Humanoid"), "{t}");
        assert!(lookup(&a, "Players").contains("game:GetService(\"Players\")"));
        assert_eq!(lookup(&a, "Enum.Material.Wood"), "Enum.Material.Wood = 512");
        assert!(lookup(&a, "Enum.Material").contains("Plastic (256)"));
        assert!(lookup(&a, "WalkSpeed").contains("Humanoid.WalkSpeed: float"));
        assert!(lookup(&a, "Died").contains("Humanoid.Died:Connect(function())"));
        assert!(lookup(&a, "wait").contains("task.wait"));
    }

    #[test]
    #[ignore = "needs the network"]
    fn real_dump() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths {
            config_dir: d.path().join("c"),
            data_dir: d.path().join("d"),
            state_dir: d.path().join("s"),
        };
        let api = load(&ensure(&p).unwrap()).unwrap();
        let t = lookup(&api, "Humanoid.MoveTo");
        assert!(t.contains("location: Vector3"), "{t}");
    }
}

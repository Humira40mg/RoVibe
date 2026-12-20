//! The game map: what an agent needs to know about a game before it changes it, read from the Rojo project,
//! the Luau code and the world file, without any AI.
//!
//! - **Scripts**: every script of the project, where it lives in the place, which modules it requires (the
//!   real file behind `script.Parent.Util` or `ReplicatedStorage.Shared.Util`).
//! - **Remotes**: each RemoteEvent / RemoteFunction, who fires it, who listens, and whether the server checks
//!   what the client sends.
//! - **Data**: the DataStore and MemoryStore names the code opens, and where.
//! - **Tags and attributes**: those the code reads or sets, and how many objects of the world carry them.
//! - **Problems**: a tag read but carried by nothing, a remote fired that nobody hears, a server handler that
//!   trusts the client, a `require` of something that is not in the project.
//!
//! The Luau files are parsed with `full_moon`; instance paths follow the Rojo project (`default.project.json`)
//! with Rojo's file naming rules, so no tool needs to be installed. The map is cached per game (state folder)
//! and rebuilt when a file or the world changes.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Context;
use full_moon::ast::{self, Expression, FunctionArgs, Index, Prefix, Suffix, Var};
use full_moon::node::Node;
use full_moon::tokenizer::{TokenReference, TokenType};
use full_moon::visitors::Visitor;
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::games::Game;
use crate::paths::Paths;

/// Folders never mapped: installed packages and build output.
const SKIP_DIRS: [&str; 9] = [
    "Packages",
    "DevPackages",
    "ServerPackages",
    "roblox_packages",
    "_Index",
    "node_modules",
    "out",
    "include",
    "target",
];
const REMOTE_CLASSES: [&str; 3] = ["RemoteEvent", "RemoteFunction", "UnreliableRemoteEvent"];
/// Words in a server handler that show it checks what the client sent.
const CHECK_WORDS: [&str; 12] = [
    "typeof(",
    "type(",
    "assert(",
    "tonumber(",
    ":IsA(",
    "math.clamp(",
    "t.",
    "validate",
    "Validate",
    "check",
    "Check",
    "error(",
];
const MAP_VERSION: u32 = 2;
/// World files above this size are not read for the map (it is built at session start).
const WORLD_MAX_BYTES: u64 = 150_000_000;
/// The longest map summary in a session's briefing.
pub const BRIEFING_CHARS: usize = 3500;

/// A place in the code.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Site {
    pub file: String,
    pub line: usize,
}

impl std::fmt::Display for Site {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Script {
    /// Relative to the code folder.
    pub file: String,
    /// Where it is in the place (`ServerScriptService.Server.Shop`).
    pub path: String,
    /// Script, LocalScript or ModuleScript.
    pub class: String,
    pub lines: usize,
    /// Files (or instance paths, when not in the project) it requires.
    pub requires: Vec<String>,
    pub required_by: Vec<String>,
    /// Could not be parsed (the map skips it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Handler {
    pub site: Site,
    /// `server` or `client`.
    pub side: String,
    /// Values the other side sends (the player is not counted on the server).
    pub args: Option<usize>,
    /// Whether the handler visibly checks them (None: could not tell).
    pub checks: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Remote {
    pub name: String,
    /// Instance path when known.
    pub path: Option<String>,
    pub class: Option<String>,
    /// Where it is declared: `project`, `world`.
    pub declared: Vec<String>,
    /// Fired (or invoked) from the client.
    pub from_client: Vec<Site>,
    /// Fired (or invoked) from the server.
    pub from_server: Vec<Site>,
    pub handlers: Vec<Handler>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DataKey {
    /// DataStore, OrderedDataStore, GlobalDataStore, SortedMap, Queue, HashMap.
    pub kind: String,
    pub name: String,
    pub sites: Vec<Site>,
}

/// A tag or an attribute.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    pub name: String,
    pub read: Vec<Site>,
    pub set: Vec<Site>,
    /// Objects of the world (and of the project) that carry it.
    pub objects: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GameMap {
    pub version: u32,
    pub game: String,
    pub code: String,
    pub world: Option<String>,
    /// Why the world was not read, when it was not.
    pub world_note: Option<String>,
    pub scripts: Vec<Script>,
    pub remotes: Vec<Remote>,
    pub data: Vec<DataKey>,
    pub tags: Vec<Mark>,
    pub attributes: Vec<Mark>,
    pub problems: Vec<String>,
    /// What the cache was built from.
    pub digest: String,
}

// ---------------------------------------------------------------------------------------------
// The Rojo project: instance path ↔ file

/// An instance of the project: dotted path, class, file it comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectItem {
    /// For people: names joined with dots.
    pub path: String,
    /// The names from the service down (a name may hold a dot: `Shop.spec`).
    pub segs: Vec<String>,
    pub class: String,
    pub file: Option<String>,
    pub attributes: Vec<String>,
    pub tags: Vec<String>,
}

impl ProjectItem {
    fn new(segs: &[String], class: &str, file: Option<String>) -> Self {
        ProjectItem {
            path: segs.join("."),
            segs: segs.to_vec(),
            class: class.to_string(),
            file,
            attributes: vec![],
            tags: vec![],
        }
    }
}

/// Rojo's script files: instance name and class.
fn script_kind(file_name: &str) -> Option<(&str, &'static str)> {
    for ext in [".luau", ".lua"] {
        if let Some(stem) = file_name.strip_suffix(ext) {
            if let Some(s) = stem.strip_suffix(".server") {
                return Some((s, "Script"));
            }
            if let Some(s) = stem.strip_suffix(".client") {
                return Some((s, "LocalScript"));
            }
            return Some((stem, "ModuleScript"));
        }
    }
    None
}

/// The instances a Rojo project makes from `root/default.project.json`.
pub fn project_items(root: &Path) -> anyhow::Result<Vec<ProjectItem>> {
    let f = root.join("default.project.json");
    let v: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(&f).with_context(|| format!("reading {}", f.display()))?,
    )
    .with_context(|| format!("{} is not valid JSON", f.display()))?;
    let mut out = vec![];
    // The tree's root is the DataModel (its children are services) in a game; a library's root is the
    // library itself, named after the project.
    let tree = &v["tree"];
    if tree["$className"].as_str() != Some("DataModel") {
        let name = v["name"].as_str().unwrap_or("Project");
        project_node(root, name, tree, &[], &mut out);
        return Ok(out);
    }
    for (name, child) in tree.as_object().into_iter().flatten() {
        if name.starts_with('$') {
            continue;
        }
        project_node(root, name, child, &[], &mut out);
    }
    Ok(out)
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root)
        .unwrap_or(p)
        .to_string_lossy()
        .replace('\\', "/")
}

fn str_list(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| t.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn project_node(
    root: &Path,
    name: &str,
    node: &serde_json::Value,
    parent: &[String],
    out: &mut Vec<ProjectItem>,
) {
    let mut segs = parent.to_vec();
    segs.push(name.to_string());
    let mut class = node["$className"].as_str().map(str::to_string);
    if let Some(p) = node["$path"].as_str() {
        let full = root.join(p);
        if full.is_dir() {
            let c = dir_items(root, &full, &segs, out);
            class = class.or(c);
        } else if let Some(fname) = full.file_name().and_then(|n| n.to_str()) {
            if let Some((_, k)) = script_kind(fname) {
                class = Some(k.to_string());
                out.push(ProjectItem::new(&segs, k, Some(rel(root, &full))));
            }
        }
    }
    let props = &node["$properties"];
    let attributes: Vec<String> = node["$attributes"]
        .as_object()
        .or(props["Attributes"].as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    let tags = str_list(&props["Tags"]);
    match out.iter_mut().find(|i| i.segs == segs) {
        Some(i) => {
            i.attributes.extend(attributes);
            i.tags.extend(tags);
        }
        None => {
            let class = class.unwrap_or_else(|| {
                if parent.is_empty() {
                    name.to_string()
                } else {
                    "Folder".into()
                }
            });
            let mut i = ProjectItem::new(&segs, &class, None);
            i.attributes = attributes;
            i.tags = tags;
            out.push(i);
        }
    }
    for (k, child) in node.as_object().into_iter().flatten() {
        if !k.starts_with('$') {
            project_node(root, k, child, &segs, out);
        }
    }
}

/// The instances of a folder mapped by `$path`; returns the folder's own class when an `init` script makes it
/// a script.
fn dir_items(
    root: &Path,
    dir: &Path,
    segs: &[String],
    out: &mut Vec<ProjectItem>,
) -> Option<String> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    let mut own = None;
    let child = |n: &str| {
        let mut c = segs.to_vec();
        c.push(n.to_string());
        c
    };
    for e in entries {
        let p = e.path();
        let Some(n) = p.file_name().and_then(|n| n.to_str()).map(str::to_string) else {
            continue;
        };
        if n.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            if SKIP_DIRS.contains(&n.as_str()) {
                continue;
            }
            let c = child(&n);
            let class = dir_items(root, &p, &c, out);
            if !out.iter().any(|i| i.segs == c) {
                out.push(ProjectItem::new(
                    &c,
                    class.as_deref().unwrap_or("Folder"),
                    None,
                ));
            }
            continue;
        }
        if let Some((stem, kind)) = script_kind(&n) {
            if stem == "init" {
                own = Some(kind.to_string());
                out.push(ProjectItem::new(segs, kind, Some(rel(root, &p))));
            } else {
                out.push(ProjectItem::new(&child(stem), kind, Some(rel(root, &p))));
            }
        } else if let Some(stem) = n.strip_suffix(".model.json") {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(
                &std::fs::read_to_string(&p).unwrap_or_default(),
            ) {
                model_json(&v, &child(stem), &rel(root, &p), out);
            }
        }
    }
    own
}

fn model_json(v: &serde_json::Value, segs: &[String], file: &str, out: &mut Vec<ProjectItem>) {
    let class = v["className"]
        .as_str()
        .or(v["ClassName"].as_str())
        .unwrap_or("Folder");
    let mut i = ProjectItem::new(segs, class, Some(file.to_string()));
    i.attributes = v["attributes"]
        .as_object()
        .or(v["Attributes"].as_object())
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    i.tags = str_list(&v["properties"]["Tags"]);
    out.push(i);
    for c in v["children"]
        .as_array()
        .or(v["Children"].as_array())
        .into_iter()
        .flatten()
    {
        let name = c["name"].as_str().or(c["Name"].as_str()).unwrap_or("?");
        let mut cs = segs.to_vec();
        cs.push(name.to_string());
        model_json(c, &cs, file, out);
    }
}

// ---------------------------------------------------------------------------------------------
// One Luau file

/// A piece of an access chain such as `game:GetService("X").Folder:WaitForChild("Y")`.
#[derive(Debug, Clone, PartialEq)]
enum Seg {
    Name(String),
    Field(String),
    Method(String, Vec<Arg>),
    Call(Vec<Arg>),
    Other,
}

#[derive(Debug, Clone, PartialEq, Default)]
struct Arg {
    /// A string literal.
    lit: Option<String>,
    /// A plain name (`onBuy`).
    name: Option<String>,
    /// An inline function: its body's text and parameter count.
    func: Option<(String, usize)>,
}

fn token_text(t: &TokenReference) -> String {
    t.token().to_string()
}

fn string_lit(t: &TokenReference) -> Option<String> {
    match t.token_type() {
        TokenType::StringLiteral { literal, .. } => Some(literal.to_string()),
        _ => None,
    }
}

fn unwrap_expr(e: &Expression) -> &Expression {
    match e {
        Expression::Parentheses { expression, .. } => unwrap_expr(expression),
        Expression::TypeAssertion { expression, .. } => unwrap_expr(expression),
        e => e,
    }
}

fn arg_of(e: &Expression) -> Arg {
    match unwrap_expr(e) {
        Expression::String(t) => Arg {
            lit: string_lit(t),
            ..Arg::default()
        },
        Expression::Var(Var::Name(t)) => Arg {
            name: Some(token_text(t)),
            ..Arg::default()
        },
        Expression::Function(f) => Arg {
            func: Some((f.body().block().to_string(), f.body().parameters().len())),
            ..Arg::default()
        },
        _ => Arg::default(),
    }
}

fn args_of(a: &FunctionArgs) -> Vec<Arg> {
    match a {
        FunctionArgs::Parentheses { arguments, .. } => arguments.iter().map(arg_of).collect(),
        FunctionArgs::String(t) => vec![Arg {
            lit: string_lit(t),
            ..Arg::default()
        }],
        _ => vec![Arg::default()],
    }
}

fn chain(prefix: &Prefix, suffixes: &[Suffix]) -> Vec<Seg> {
    let mut out = match prefix {
        Prefix::Name(t) => vec![Seg::Name(token_text(t))],
        Prefix::Expression(e) => match unwrap_expr(e) {
            Expression::Var(v) => var_chain(v),
            Expression::FunctionCall(fc) => {
                chain(fc.prefix(), &fc.suffixes().cloned().collect::<Vec<_>>())
            }
            _ => vec![Seg::Other],
        },
        _ => vec![Seg::Other],
    };
    for s in suffixes {
        out.push(match s {
            Suffix::Index(Index::Dot { name, .. }) => Seg::Field(token_text(name)),
            Suffix::Index(Index::Brackets { expression, .. }) => match arg_of(expression).lit {
                Some(l) => Seg::Field(l),
                None => Seg::Other,
            },
            Suffix::Call(ast::Call::MethodCall(m)) => {
                Seg::Method(token_text(m.name()), args_of(m.args()))
            }
            Suffix::Call(ast::Call::AnonymousCall(a)) => Seg::Call(args_of(a)),
            _ => Seg::Other,
        });
    }
    out
}

fn var_chain(v: &Var) -> Vec<Seg> {
    match v {
        Var::Name(t) => vec![Seg::Name(token_text(t))],
        Var::Expression(ve) => chain(ve.prefix(), &ve.suffixes().cloned().collect::<Vec<_>>()),
        _ => vec![Seg::Other],
    }
}

fn expr_chain(e: &Expression) -> Option<Vec<Seg>> {
    match unwrap_expr(e) {
        Expression::Var(v) => Some(var_chain(v)),
        Expression::FunctionCall(fc) => Some(chain(
            fc.prefix(),
            &fc.suffixes().cloned().collect::<Vec<_>>(),
        )),
        _ => None,
    }
}

/// A handler found in a file: side, remote path (when followed), remote label, line, values, checks them.
type HandlerFact = (
    String,
    Option<Vec<String>>,
    String,
    usize,
    Option<usize>,
    Option<bool>,
);

/// What a file's code does, before paths are matched with the project.
#[derive(Debug, Default)]
struct Facts {
    requires: Vec<(Option<Vec<String>>, String, usize)>,
    fires: Vec<(String, Option<Vec<String>>, String, usize)>,
    handlers: Vec<HandlerFact>,
    data: Vec<(String, String, usize)>,
    tags: Vec<(String, bool, usize)>,
    attributes: Vec<(String, bool, usize)>,
    creates_remotes: bool,
}

struct Walker<'a> {
    me: Vec<String>,
    aliases: HashMap<String, Option<Vec<String>>>,
    functions: HashMap<String, (String, usize)>,
    facts: &'a mut Facts,
    server: bool,
}

const SERVICES_GLOBALS: [(&str, &str); 1] = [("workspace", "Workspace")];

impl Walker<'_> {
    /// The instance path a chain leads to, when it can be followed.
    fn resolve(&self, segs: &[Seg]) -> Option<Vec<String>> {
        let mut it = segs.iter();
        let mut path: Vec<String> = match it.next()? {
            Seg::Name(n) if n == "game" => vec![],
            Seg::Name(n) if n == "script" => self.me.clone(),
            Seg::Name(n) => {
                if let Some(a) = self.aliases.get(n) {
                    a.clone()?
                } else if let Some((_, s)) = SERVICES_GLOBALS.iter().find(|(g, _)| g == n) {
                    vec![s.to_string()]
                } else {
                    return None;
                }
            }
            _ => return None,
        };
        for s in it {
            match s {
                Seg::Field(f) if f == "Parent" => {
                    path.pop()?;
                }
                Seg::Field(f) => path.push(f.clone()),
                Seg::Method(m, a)
                    if matches!(
                        m.as_str(),
                        "GetService" | "WaitForChild" | "FindFirstChild" | "FindService"
                    ) =>
                {
                    path.push(a.first()?.lit.clone()?)
                }
                Seg::Method(m, a) if m == "FindFirstAncestor" => {
                    let n = a.first()?.lit.clone()?;
                    while path.last() != Some(&n) {
                        path.pop()?;
                    }
                }
                _ => return None,
            }
        }
        Some(path)
    }

    fn line(n: &impl Node) -> usize {
        n.start_position().map(|p| p.line()).unwrap_or(0)
    }

    /// A short name for an object nobody can follow (`remotes.Buy` → `Buy`).
    fn label(segs: &[Seg]) -> String {
        segs.iter()
            .rev()
            .find_map(|s| match s {
                Seg::Field(f) => Some(f.clone()),
                Seg::Method(m, a) if m == "WaitForChild" || m == "FindFirstChild" => {
                    a.first().and_then(|a| a.lit.clone())
                }
                Seg::Name(n) => Some(n.clone()),
                _ => None,
            })
            .unwrap_or_else(|| "?".into())
    }

    fn handler_of(&self, a: Option<&Arg>) -> (Option<usize>, Option<bool>) {
        let f = a.and_then(|a| {
            a.func
                .clone()
                .or_else(|| a.name.as_ref().and_then(|n| self.functions.get(n).cloned()))
        });
        match f {
            Some((body, params)) => {
                let args = if self.server {
                    params.saturating_sub(1)
                } else {
                    params
                };
                let checks = if args == 0 {
                    Some(true)
                } else {
                    Some(CHECK_WORDS.iter().any(|w| body.contains(w)))
                };
                (Some(args), checks)
            }
            None => (None, None),
        }
    }

    fn on_chain(&mut self, segs: &[Seg], line: usize) {
        // Every call along the chain: `a:B("x"):C()`.
        for (i, s) in segs.iter().enumerate() {
            if let Seg::Method(m, args) = s {
                self.on_method(&segs[..i], m, args, line);
            }
        }
    }

    fn on_method(&mut self, obj: &[Seg], m: &str, args: &[Arg], line: usize) {
        let lit = |i: usize| args.get(i).and_then(|a| a.lit.clone());
        let resolved = self.resolve(obj);
        let obj_is = |svc: &str| {
            resolved.as_deref() == Some(&[svc.to_string()][..])
                || matches!(obj.last(), Some(Seg::Name(n)) if n.contains(svc))
        };
        match m {
            "FireServer" | "InvokeServer" | "FireClient" | "FireAllClients" | "InvokeClient" => {
                self.facts.fires.push((
                    if m.ends_with("Server") {
                        "client".into()
                    } else {
                        "server".into()
                    },
                    resolved,
                    Self::label(obj),
                    line,
                ));
            }
            "Connect" | "Once" | "ConnectParallel" => {
                if let Some(Seg::Field(ev)) = obj.last() {
                    let side = match ev.as_str() {
                        "OnServerEvent" => "server",
                        "OnClientEvent" => "client",
                        _ => return,
                    };
                    let remote = &obj[..obj.len() - 1];
                    let (n, checks) = self.handler_of(args.first());
                    self.facts.handlers.push((
                        side.into(),
                        self.resolve(remote),
                        Self::label(remote),
                        line,
                        n,
                        if side == "server" { checks } else { None },
                    ));
                }
            }
            "GetDataStore" | "GetOrderedDataStore" => {
                if let Some(n) = lit(0) {
                    let kind = if m == "GetDataStore" {
                        "DataStore"
                    } else {
                        "OrderedDataStore"
                    };
                    let name = match lit(1) {
                        Some(scope) => format!("{n} (scope {scope})"),
                        None => n,
                    };
                    self.facts.data.push((kind.into(), name, line));
                }
            }
            "GetGlobalDataStore" => {
                self.facts
                    .data
                    .push(("GlobalDataStore".into(), "(global)".into(), line))
            }
            "GetSortedMap" | "GetQueue" | "GetHashMap" if obj_is("MemoryStore") => {
                if let Some(n) = lit(0) {
                    self.facts
                        .data
                        .push((m.trim_start_matches("Get").into(), n, line));
                }
            }
            "GetTagged" | "GetInstanceAddedSignal" | "GetInstanceRemovedSignal" => {
                if let Some(t) = lit(0) {
                    self.facts.tags.push((t, false, line));
                }
            }
            "HasTag" | "AddTag" | "RemoveTag" => {
                let i = if obj_is("CollectionService") { 1 } else { 0 };
                if let Some(t) = lit(i) {
                    self.facts.tags.push((t, m != "HasTag", line));
                }
            }
            "GetAttribute" | "GetAttributeChangedSignal" | "SetAttribute" => {
                if let Some(a) = lit(0) {
                    self.facts.attributes.push((a, m == "SetAttribute", line));
                }
            }
            _ => {}
        }
    }

    fn on_require(&mut self, args: &[Arg], arg_expr: Option<&Expression>, line: usize) {
        let resolved = arg_expr.and_then(expr_chain).and_then(|c| self.resolve(&c));
        let label = arg_expr
            .map(|e| e.to_string().trim().to_string())
            .or_else(|| args.first().and_then(|a| a.lit.clone()))
            .unwrap_or_default();
        self.facts.requires.push((resolved, label, line));
    }
}

impl Visitor for Walker<'_> {
    fn visit_local_assignment(&mut self, la: &ast::LocalAssignment) {
        for (name, e) in la.names().iter().zip(la.expressions().iter()) {
            let r = expr_chain(e).and_then(|c| self.resolve(&c));
            // `local Remote = Instance.new("RemoteEvent")`
            if let Expression::FunctionCall(fc) = unwrap_expr(e) {
                if fc.to_string().contains("Instance.new(\"Remote")
                    || fc.to_string().contains("Instance.new(\"UnreliableRemote")
                {
                    self.facts.creates_remotes = true;
                }
            }
            if let Expression::Function(f) = unwrap_expr(e) {
                self.functions.insert(
                    token_text(name),
                    (f.body().block().to_string(), f.body().parameters().len()),
                );
            }
            self.aliases.insert(token_text(name), r);
        }
    }

    fn visit_local_function(&mut self, lf: &ast::LocalFunction) {
        self.functions.insert(
            token_text(lf.name()),
            (lf.body().block().to_string(), lf.body().parameters().len()),
        );
    }

    fn visit_function_declaration(&mut self, fd: &ast::FunctionDeclaration) {
        let name = fd.name().to_string().trim().to_string();
        let short = name.rsplit(['.', ':']).next().unwrap_or(&name).to_string();
        let v = (fd.body().block().to_string(), fd.body().parameters().len());
        self.functions.insert(short, v.clone());
        self.functions.insert(name, v);
    }

    fn visit_assignment(&mut self, a: &ast::Assignment) {
        for (v, e) in a.variables().iter().zip(a.expressions().iter()) {
            let segs = var_chain(v);
            if let Some(Seg::Field(f)) = segs.last() {
                let side = match f.as_str() {
                    "OnServerInvoke" => "server",
                    "OnClientInvoke" => "client",
                    _ => continue,
                };
                let remote = &segs[..segs.len() - 1];
                let (n, checks) = self.handler_of(Some(&arg_of(e)));
                self.facts.handlers.push((
                    side.into(),
                    self.resolve(remote),
                    Self::label(remote),
                    Self::line(a),
                    n,
                    if side == "server" { checks } else { None },
                ));
            }
        }
    }

    fn visit_function_call(&mut self, fc: &ast::FunctionCall) {
        let suffixes: Vec<Suffix> = fc.suffixes().cloned().collect();
        let segs = chain(fc.prefix(), &suffixes);
        let line = Self::line(fc);
        if let (Some(Seg::Name(n)), Some(Suffix::Call(ast::Call::AnonymousCall(a)))) =
            (segs.first(), suffixes.first())
        {
            if n == "require" {
                let first = match a.as_ref() {
                    FunctionArgs::Parentheses { arguments, .. } => arguments.iter().next(),
                    _ => None,
                };
                self.on_require(&args_of(a), first, line);
            }
        }
        if fc.to_string().contains("Instance.new(\"Remote") {
            self.facts.creates_remotes = true;
        }
        self.on_chain(&segs, line);
    }
}

fn file_facts(src: &str, me: &[String], server: bool) -> Result<Facts, String> {
    let ast = full_moon::parse_fallible(src, full_moon::LuaVersion::luau());
    if let Some(e) = ast.errors().first() {
        if ast.errors().len() > 3 {
            return Err(e.to_string());
        }
    }
    let mut facts = Facts::default();
    let mut w = Walker {
        me: me.to_vec(),
        aliases: HashMap::new(),
        functions: HashMap::new(),
        facts: &mut facts,
        server,
    };
    w.visit_ast(ast.ast());
    Ok(facts)
}

// ---------------------------------------------------------------------------------------------
// The world

#[derive(Debug, Default)]
struct WorldFacts {
    tags: BTreeMap<String, usize>,
    attributes: BTreeMap<String, usize>,
    remotes: Vec<(String, String)>,
    paths: BTreeSet<String>,
}

fn world_facts(dom: &rbx_dom_weak::WeakDom) -> WorldFacts {
    use rbx_dom_weak::types::Variant;
    let mut w = WorldFacts::default();
    let mut stack: Vec<(rbx_dom_weak::types::Ref, String)> = dom
        .root()
        .children()
        .iter()
        .filter_map(|r| dom.get_by_ref(*r).map(|i| (*r, i.name.to_string())))
        .collect();
    while let Some((r, path)) = stack.pop() {
        let Some(i) = dom.get_by_ref(r) else { continue };
        for (k, v) in &i.properties {
            match (k.as_str(), v) {
                ("Tags", Variant::Tags(t)) => {
                    for tag in t.iter() {
                        *w.tags.entry(tag.to_string()).or_default() += 1;
                    }
                }
                ("Attributes", Variant::Attributes(a)) => {
                    for (name, _) in a.iter() {
                        *w.attributes.entry(name.to_string()).or_default() += 1;
                    }
                }
                _ => {}
            }
        }
        if REMOTE_CLASSES.contains(&i.class.as_str()) {
            w.remotes.push((path.clone(), i.class.to_string()));
        }
        if w.paths.len() < 200_000 {
            w.paths.insert(path.clone());
        }
        for c in i.children() {
            if let Some(ci) = dom.get_by_ref(*c) {
                stack.push((*c, format!("{path}.{}", ci.name)));
            }
        }
    }
    w
}

// ---------------------------------------------------------------------------------------------
// Building the map

fn site(file: &str, line: usize) -> Site {
    Site {
        file: file.to_string(),
        line,
    }
}

/// The remotes a game describes in Blink files (`event Name { From: Client, … }`): Blink writes them and
/// checks every value the client sends, so they need no hand-written check.
fn blink_remotes(code: &Path) -> Vec<Remote> {
    let mut out = vec![];
    let mut stack = vec![code.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with('.') || SKIP_DIRS.contains(&n.as_str()) {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            if !n.ends_with(".blink") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            let file = rel(code, &p);
            let mut cur: Option<Remote> = None;
            for (i, line) in text.lines().enumerate() {
                let t = line.trim();
                let decl = t
                    .strip_prefix("event ")
                    .map(|r| ("Blink event", r))
                    .or_else(|| t.strip_prefix("function ").map(|r| ("Blink function", r)));
                if let Some((class, rest)) = decl {
                    if let Some(r) = cur.take() {
                        out.push(r);
                    }
                    let name: String = rest
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_')
                        .collect();
                    if name.is_empty() {
                        continue;
                    }
                    cur = Some(Remote {
                        name,
                        path: Some(format!("{file}:{}", i + 1)),
                        class: Some(class.to_string()),
                        declared: vec!["blink".into()],
                        from_client: vec![],
                        from_server: vec![],
                        handlers: vec![],
                    });
                } else if let Some(r) = cur.as_mut() {
                    if let Some(v) = t.strip_prefix("From:") {
                        let side = v.trim().trim_end_matches(',').trim();
                        let s = site(&file, i + 1);
                        if side.eq_ignore_ascii_case("client") {
                            r.from_client.push(s);
                        } else if side.eq_ignore_ascii_case("server") {
                            r.from_server.push(s);
                        }
                    }
                    if t.starts_with('}') {
                        if let Some(r) = cur.take() {
                            out.push(r);
                        }
                    }
                }
            }
            if let Some(r) = cur.take() {
                out.push(r);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Builds the map of the Rojo project at `code` (and the world file, when given and readable).
pub fn build(game: &str, code: &Path, world: Option<&Path>) -> anyhow::Result<GameMap> {
    let items = project_items(code)?;
    let mut map = GameMap {
        version: MAP_VERSION,
        game: game.to_string(),
        code: code.to_string_lossy().into_owned(),
        ..GameMap::default()
    };
    let (wf, world_note) = match world {
        Some(w) if std::fs::metadata(w).is_ok_and(|m| m.len() > WORLD_MAX_BYTES) => (
            None,
            Some(format!(
                "world file larger than {} MB, not read",
                WORLD_MAX_BYTES / 1_000_000
            )),
        ),
        Some(w) if w.is_file() => match crate::place_import::read_place(w) {
            Ok(dom) => (Some(world_facts(&dom)), None),
            Err(e) => (None, Some(format!("world not read: {e:#}"))),
        },
        Some(w) => (None, Some(format!("no world file at {}", w.display()))),
        None => (None, Some("the game has no world file".into())),
    };
    map.world = world.map(|w| w.to_string_lossy().into_owned());
    map.world_note = world_note;

    let mut remotes: BTreeMap<String, Remote> = BTreeMap::new();
    let remote_key = |path: &Option<Vec<String>>, label: &str| -> String {
        path.as_ref()
            .map(|p| p.join("."))
            .unwrap_or_else(|| label.to_string())
    };
    for i in items
        .iter()
        .filter(|i| REMOTE_CLASSES.contains(&i.class.as_str()))
    {
        let r = remotes.entry(i.path.clone()).or_default();
        r.path = Some(i.path.clone());
        r.class = Some(i.class.clone());
        r.declared.push("project".into());
    }
    if let Some(w) = &wf {
        for (p, c) in &w.remotes {
            let r = remotes.entry(p.clone()).or_default();
            r.path = Some(p.clone());
            r.class = Some(c.clone());
            if !r.declared.iter().any(|d| d == "world") {
                r.declared.push("world".into());
            }
        }
    }
    let mut data: BTreeMap<(String, String), Vec<Site>> = BTreeMap::new();
    let mut tags: BTreeMap<String, Mark> = BTreeMap::new();
    let mut attributes: BTreeMap<String, Mark> = BTreeMap::new();
    let mut creates_remotes = false;
    let mut unresolved_requires = vec![];

    let scripts: Vec<&ProjectItem> = items
        .iter()
        .filter(|i| i.file.is_some())
        .filter(|i| i.class.ends_with("Script"))
        .collect();
    let file_of_path: HashMap<&[String], &str> = scripts
        .iter()
        .map(|i| (i.segs.as_slice(), i.file.as_deref().unwrap_or_default()))
        .collect();
    for s in &scripts {
        let file = s.file.clone().unwrap_or_default();
        let src = std::fs::read_to_string(code.join(&file)).unwrap_or_default();
        let me = s.segs.clone();
        let server = s.class == "Script"
            || s.path.starts_with("ServerScriptService")
            || s.path.starts_with("ServerStorage");
        let mut entry = Script {
            file: file.clone(),
            path: s.path.clone(),
            class: s.class.clone(),
            lines: src.lines().count(),
            ..Script::default()
        };
        let facts = match file_facts(&src, &me, server) {
            Ok(f) => f,
            Err(e) => {
                entry.error = Some(e);
                map.scripts.push(entry);
                continue;
            }
        };
        creates_remotes |= facts.creates_remotes;
        for (p, label, line) in facts.requires {
            match p {
                Some(p) => {
                    let joined = p.join(".");
                    if let Some(f) = file_of_path.get(p.as_slice()) {
                        entry.requires.push(f.to_string());
                    } else {
                        entry.requires.push(joined.clone());
                        let in_world = wf.as_ref().is_some_and(|w| w.paths.contains(&joined));
                        let first = p.first().cloned().unwrap_or_default();
                        let project_has_service = items.iter().any(|i| i.segs == [first.clone()]);
                        if !in_world && project_has_service && !joined.contains("Packages") {
                            unresolved_requires.push(format!(
                                "`require` at {file}:{line} points to {joined}, which is not in the project{}",
                                if wf.is_some() { " nor the world" } else { "" }
                            ));
                        }
                    }
                }
                None => entry.requires.push(label),
            }
        }
        entry.requires.sort();
        entry.requires.dedup();
        for (side, p, label, line) in facts.fires {
            let k = remote_key(&p, &label);
            let r = remotes.entry(k.clone()).or_default();
            if r.path.is_none() {
                r.path = p.map(|p| p.join("."));
            }
            if side == "client" {
                r.from_client.push(site(&file, line));
            } else {
                r.from_server.push(site(&file, line));
            }
        }
        for (side, p, label, line, args, checks) in facts.handlers {
            let k = remote_key(&p, &label);
            let r = remotes.entry(k).or_default();
            if r.path.is_none() {
                r.path = p.map(|p| p.join("."));
            }
            r.handlers.push(Handler {
                site: site(&file, line),
                side,
                args,
                checks,
            });
        }
        for (kind, name, line) in facts.data {
            data.entry((kind, name))
                .or_default()
                .push(site(&file, line));
        }
        for (t, set, line) in facts.tags {
            let m = tags.entry(t.clone()).or_default();
            m.name = t;
            if set {
                m.set.push(site(&file, line));
            } else {
                m.read.push(site(&file, line));
            }
        }
        for (a, set, line) in facts.attributes {
            let m = attributes.entry(a.clone()).or_default();
            m.name = a;
            if set {
                m.set.push(site(&file, line));
            } else {
                m.read.push(site(&file, line));
            }
        }
        map.scripts.push(entry);
    }
    // Who requires whom.
    let requires: Vec<(String, Vec<String>)> = map
        .scripts
        .iter()
        .map(|s| (s.file.clone(), s.requires.clone()))
        .collect();
    for s in map.scripts.iter_mut() {
        s.required_by = requires
            .iter()
            .filter(|(_, r)| r.contains(&s.file))
            .map(|(f, _)| f.clone())
            .collect();
    }
    // Objects carrying tags and attributes.
    for i in &items {
        for t in &i.tags {
            let m = tags.entry(t.clone()).or_default();
            m.name = t.clone();
            m.objects += 1;
        }
        for a in &i.attributes {
            let m = attributes.entry(a.clone()).or_default();
            m.name = a.clone();
            m.objects += 1;
        }
    }
    if let Some(w) = &wf {
        for (t, n) in &w.tags {
            if let Some(m) = tags.get_mut(t) {
                m.objects += n;
            }
        }
        for (a, n) in &w.attributes {
            if let Some(m) = attributes.get_mut(a) {
                m.objects += n;
            }
        }
    }
    for (k, r) in remotes.iter_mut() {
        if r.name.is_empty() {
            r.name = k.rsplit('.').next().unwrap_or(k).to_string();
        }
    }

    // Problems.
    let mut problems = vec![];
    for r in remotes.values() {
        let server_hears = r.handlers.iter().any(|h| h.side == "server");
        let client_hears = r.handlers.iter().any(|h| h.side == "client");
        if let Some(s) = r.from_client.first() {
            if !server_hears {
                problems.push(format!(
                    "remote {} is fired by the client ({s}) but nothing on the server listens",
                    r.name
                ));
            }
        }
        if let Some(s) = r.from_server.first() {
            if !client_hears {
                problems.push(format!(
                    "remote {} is fired by the server ({s}) but no client script listens",
                    r.name
                ));
            }
        }
        for h in r.handlers.iter().filter(|h| h.side == "server") {
            if h.checks == Some(false) {
                problems.push(format!(
                    "the server handler of {} ({}) uses {} value(s) from the client without a visible check \
                     (typeof, assert, range…): a cheater can send anything",
                    r.name,
                    h.site,
                    h.args.unwrap_or(0)
                ));
            }
        }
        let used = !r.from_client.is_empty() || !r.from_server.is_empty() || !r.handlers.is_empty();
        if used && r.declared.is_empty() && !creates_remotes {
            problems.push(format!(
                "remote {} is used by the code but is neither in the project{} nor created by code",
                r.path.as_deref().unwrap_or(&r.name),
                if wf.is_some() {
                    " nor in the world"
                } else {
                    ""
                }
            ));
        }
    }
    for m in tags.values() {
        if let Some(s) = m.read.first() {
            if m.set.is_empty() && m.objects == 0 && wf.is_some() {
                problems.push(format!(
                    "tag « {} » is read ({s}) but no object carries it and no code adds it",
                    m.name
                ));
            }
        }
    }
    for m in attributes.values() {
        if let Some(s) = m.read.first() {
            if m.set.is_empty() && m.objects == 0 && wf.is_some() {
                problems.push(format!(
                    "attribute « {} » is read ({s}) but no object has it and no code sets it",
                    m.name
                ));
            }
        }
    }
    problems.extend(unresolved_requires);
    for s in map.scripts.iter().filter(|s| s.error.is_some()) {
        problems.push(format!(
            "{} could not be read: {}",
            s.file,
            s.error.as_deref().unwrap_or_default()
        ));
    }
    map.problems = problems;
    map.remotes = remotes.into_values().collect();
    map.remotes.extend(blink_remotes(code));
    map.data = data
        .into_iter()
        .map(|((kind, name), sites)| DataKey { kind, name, sites })
        .collect();
    map.tags = tags.into_values().collect();
    map.attributes = attributes.into_values().collect();
    map.scripts.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(map)
}

// ---------------------------------------------------------------------------------------------
// Cache and text

/// What the map of a game depends on: its scripts and project files (names, sizes, times) and the world.
fn digest(code: &Path, world: Option<&Path>) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    h.update(MAP_VERSION.to_le_bytes());
    fn walk(d: &Path, h: &mut sha2::Sha256, depth: usize) {
        if depth > 12 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        let mut es: Vec<_> = rd.flatten().collect();
        es.sort_by_key(|e| e.file_name());
        for e in es {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with('.') || SKIP_DIRS.contains(&n.as_str()) {
                continue;
            }
            let p = e.path();
            if p.is_dir() {
                walk(&p, h, depth + 1);
            } else if n.ends_with(".luau")
                || n.ends_with(".lua")
                || n.ends_with(".json")
                || n.ends_with(".blink")
            {
                h.update(p.to_string_lossy().as_bytes());
                if let Ok(m) = e.metadata() {
                    h.update(m.len().to_le_bytes());
                    h.update(crate::team::mtime_s(&p).to_le_bytes());
                }
            }
        }
    }
    walk(code, &mut h, 0);
    if let Some(w) = world {
        h.update(w.to_string_lossy().as_bytes());
        h.update(crate::team::mtime_s(w).to_le_bytes());
    }
    h.finalize()
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn cache_file(paths: &Paths, slug: &str) -> PathBuf {
    paths.state_dir.join("gamemap").join(format!("{slug}.json"))
}

/// The game's code folder holding its Rojo project.
pub fn code_root(cfg: &Config, g: &Game) -> Option<PathBuf> {
    let code = crate::games::folders(cfg, g).get("code").cloned()?;
    crate::checks::project_root(&code, None)
        .filter(|r| r.starts_with(&code))
        .or_else(|| code.join("default.project.json").is_file().then_some(code))
}

/// The map of a game, from the cache when nothing changed since it was built.
pub fn get(cfg: &Config, paths: &Paths, g: &Game) -> anyhow::Result<GameMap> {
    let code = code_root(cfg, g).with_context(|| {
        format!(
            "« {} » has no Rojo project (default.project.json) in its code folder",
            g.name
        )
    })?;
    let world = crate::games::world_file(cfg, g);
    let d = digest(&code, world.as_deref());
    let f = cache_file(paths, &g.slug);
    if let Ok(t) = std::fs::read_to_string(&f) {
        if let Ok(m) = serde_json::from_str::<GameMap>(&t) {
            if m.digest == d && m.version == MAP_VERSION {
                return Ok(m);
            }
        }
    }
    let mut m = build(&g.slug, &code, world.as_deref())?;
    m.digest = d;
    if let Some(p) = f.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let _ = std::fs::write(&f, serde_json::to_vec(&m)?);
    Ok(m)
}

fn sites(s: &[Site], max: usize) -> String {
    let mut out: Vec<String> = s.iter().take(max).map(|s| s.to_string()).collect();
    if s.len() > max {
        out.push(format!("+{}", s.len() - max));
    }
    out.join(", ")
}

impl GameMap {
    /// The whole map as Markdown, or one section: scripts, remotes, data, tags, attributes, problems.
    pub fn text(&self, section: Option<&str>, filter: Option<&str>) -> String {
        let f = filter.map(str::to_lowercase);
        let keep = |s: &str| f.as_ref().is_none_or(|f| s.to_lowercase().contains(f));
        let want = |s: &str| section.is_none_or(|x| x == s);
        let mut out = String::new();
        if want("scripts") {
            out.push_str("## Scripts\n\n");
            for s in self
                .scripts
                .iter()
                .filter(|s| keep(&s.path) || keep(&s.file))
            {
                out.push_str(&format!(
                    "- {} `{}` ({}, {} lines)",
                    s.class, s.path, s.file, s.lines
                ));
                if !s.requires.is_empty() {
                    out.push_str(&format!(" requires {}", s.requires.join(", ")));
                }
                if !s.required_by.is_empty() {
                    out.push_str(&format!("; required by {}", s.required_by.len()));
                }
                out.push('\n');
            }
            out.push('\n');
        }
        if want("remotes") {
            out.push_str("## Remotes\n\n");
            for r in self.remotes.iter().filter(|r| keep(&r.name)) {
                out.push_str(&remote_line(r));
                out.push('\n');
            }
            if self.remotes.is_empty() {
                out.push_str("None.\n");
            }
            out.push('\n');
        }
        if want("data") {
            out.push_str("## Saved data\n\n");
            for d in self.data.iter().filter(|d| keep(&d.name)) {
                out.push_str(&format!(
                    "- {} « {} »: {}\n",
                    d.kind,
                    d.name,
                    sites(&d.sites, 6)
                ));
            }
            if self.data.is_empty() {
                out.push_str("None.\n");
            }
            out.push('\n');
        }
        for (key, title, list) in [
            ("tags", "Tags (CollectionService)", &self.tags),
            ("attributes", "Attributes", &self.attributes),
        ] {
            if !want(key) {
                continue;
            }
            out.push_str(&format!("## {title}\n\n"));
            for m in list.iter().filter(|m| keep(&m.name)) {
                out.push_str(&format!(
                    "- « {} »: {} object(s); read {}; set {}\n",
                    m.name,
                    m.objects,
                    if m.read.is_empty() {
                        "nowhere".into()
                    } else {
                        sites(&m.read, 4)
                    },
                    if m.set.is_empty() {
                        "nowhere in code".into()
                    } else {
                        sites(&m.set, 4)
                    }
                ));
            }
            if list.is_empty() {
                out.push_str("None.\n");
            }
            out.push('\n');
        }
        if want("problems") {
            out.push_str("## Problems\n\n");
            for p in self.problems.iter().filter(|p| keep(p)) {
                out.push_str(&format!("- {p}\n"));
            }
            if self.problems.is_empty() {
                out.push_str("None found.\n");
            }
            if let Some(n) = &self.world_note {
                out.push_str(&format!("\n({n}: world checks skipped.)\n"));
            }
        }
        out.trim_end().to_string() + "\n"
    }

    /// One page for the start of a session: counts, entry points, remotes, data, problems.
    pub fn summary(&self, max_chars: usize) -> String {
        let modules = self
            .scripts
            .iter()
            .filter(|s| s.class == "ModuleScript")
            .count();
        let mut out = format!(
            "## Game map of « {} »\n\n{} scripts ({} modules), {} remotes, {} saved-data names, {} tags, {} attributes. \
             Ask `game_map` for details (section scripts, remotes, data, tags, attributes, problems; `filter` a name).\n\n",
            self.game,
            self.scripts.len(),
            modules,
            self.remotes.len(),
            self.data.len(),
            self.tags.len(),
            self.attributes.len()
        );
        out.push_str("Entry points:\n");
        for s in self
            .scripts
            .iter()
            .filter(|s| s.class != "ModuleScript")
            .take(20)
        {
            out.push_str(&format!("- {} `{}` ({})\n", s.class, s.path, s.file));
        }
        let mut shared: Vec<&Script> = self
            .scripts
            .iter()
            .filter(|s| s.class == "ModuleScript" && s.required_by.len() >= 2)
            .collect();
        shared.sort_by_key(|s| std::cmp::Reverse(s.required_by.len()));
        if !shared.is_empty() {
            out.push_str("\nMost used modules:\n");
            for s in shared.iter().take(8) {
                out.push_str(&format!(
                    "- `{}` ({}), required by {}\n",
                    s.path,
                    s.file,
                    s.required_by.len()
                ));
            }
        }
        if !self.remotes.is_empty() {
            out.push_str("\nRemotes:\n");
            for r in self.remotes.iter().take(25) {
                out.push_str(&remote_line(r));
                out.push('\n');
            }
        }
        if !self.data.is_empty() {
            out.push_str("\nSaved data: ");
            out.push_str(
                &self
                    .data
                    .iter()
                    .map(|d| format!("{} « {} »", d.kind, d.name))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            out.push('\n');
        }
        if !self.problems.is_empty() {
            out.push_str("\nProblems found (check them before building on this code):\n");
            for p in self.problems.iter().take(12) {
                out.push_str(&format!("- {p}\n"));
            }
            if self.problems.len() > 12 {
                out.push_str(&format!(
                    "- … {} more (`game_map` section problems)\n",
                    self.problems.len() - 12
                ));
            }
        }
        if out.chars().count() > max_chars {
            let cut: String = out.chars().take(max_chars.saturating_sub(60)).collect();
            let cut = cut.rsplit_once('\n').map(|(a, _)| a).unwrap_or(&cut);
            return format!("{cut}\n- … (the rest: `game_map`)\n");
        }
        out
    }
}

fn remote_line(r: &Remote) -> String {
    let mut parts = vec![];
    if !r.from_client.is_empty() {
        parts.push(format!("client fires {}", sites(&r.from_client, 3)));
    }
    if !r.from_server.is_empty() {
        parts.push(format!("server fires {}", sites(&r.from_server, 3)));
    }
    for h in r.handlers.iter().take(4) {
        let check = match (h.side.as_str(), h.checks, h.args) {
            ("server", _, Some(0)) => " (no values)".to_string(),
            ("server", Some(true), _) => " (checks values)".to_string(),
            ("server", Some(false), _) => " (NO CHECK of client values)".to_string(),
            _ => String::new(),
        };
        parts.push(format!("{} listens {}{check}", h.side, h.site));
    }
    if r.declared.iter().any(|d| d == "blink") {
        let from = if r.from_client.is_empty() {
            "server"
        } else {
            "client"
        };
        return format!(
            "- {} ({}, {}): from the {from}; Blink checks the values, edit the .blink file then run blink",
            r.name,
            r.class.as_deref().unwrap_or("Blink"),
            r.path.as_deref().unwrap_or_default()
        );
    }
    if parts.is_empty() {
        parts.push("unused by the code".into());
    }
    format!(
        "- {} ({}{}): {}",
        r.name,
        r.class.as_deref().unwrap_or("remote"),
        r.path
            .as_deref()
            .filter(|p| *p != r.name)
            .map(|p| format!(", {p}"))
            .unwrap_or_default(),
        parts.join("; ")
    )
}

/// The map's page for a session's briefing, or None when the game has no Rojo project.
pub fn briefing(cfg: &Config, paths: &Paths, g: &Game, max_chars: usize) -> Option<String> {
    get(cfg, paths, g).ok().map(|m| m.summary(max_chars))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(root: &Path) {
        std::fs::create_dir_all(root.join("src/server")).unwrap();
        std::fs::create_dir_all(root.join("src/client")).unwrap();
        std::fs::create_dir_all(root.join("src/shared/Util")).unwrap();
        std::fs::write(
            root.join("default.project.json"),
            r#"{"name":"g","tree":{"$className":"DataModel",
              "ReplicatedStorage":{"Shared":{"$path":"src/shared"},
                 "Remotes":{"$className":"Folder","Buy":{"$className":"RemoteEvent"},
                            "Sell":{"$className":"RemoteEvent"}}},
              "ServerScriptService":{"Server":{"$path":"src/server"}},
              "StarterPlayer":{"StarterPlayerScripts":{"Client":{"$path":"src/client"}}},
              "Workspace":{"Shop":{"$className":"Part","$properties":{"Tags":["ShopPad"]}}}}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("src/shared/Util/init.luau"),
            "local Util = {}\nfunction Util.round(x) return math.floor(x + 0.5) end\nreturn Util\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/shared/Prices.luau"),
            "local Util = require(script.Parent.Util)\nreturn { sword = Util.round(9.6) }\n",
        )
        .unwrap();
        std::fs::write(
            root.join("src/server/Shop.server.luau"),
            r#"local ReplicatedStorage = game:GetService("ReplicatedStorage")
local DataStoreService = game:GetService("DataStoreService")
local CollectionService = game:GetService("CollectionService")
local Prices = require(ReplicatedStorage.Shared.Prices)
local Util = require(ReplicatedStorage:WaitForChild("Shared"):WaitForChild("Util"))
local Missing = require(ReplicatedStorage.Shared.Nope)
local store = DataStoreService:GetDataStore("PlayerData")
local remotes = ReplicatedStorage.Remotes

remotes.Buy.OnServerEvent:Connect(function(player, item)
    if typeof(item) ~= "string" then return end
    store:SetAsync(player.UserId, item)
end)

local function onSell(player, item, count)
    player:SetAttribute("Coins", count)
end
remotes.Sell.OnServerEvent:Connect(onSell)

for _, pad in CollectionService:GetTagged("ShopPad") do end
for _, pad in CollectionService:GetTagged("Ghost") do end
workspace.Shop:GetAttribute("Price")
"#,
        )
        .unwrap();
        std::fs::write(
            root.join("src/client/ShopUI.client.luau"),
            r#"local ReplicatedStorage = game:GetService("ReplicatedStorage")
local Buy = ReplicatedStorage:WaitForChild("Remotes"):WaitForChild("Buy")
Buy:FireServer("sword")
ReplicatedStorage.Remotes.Sell:FireServer("sword", 2)
ReplicatedStorage.Remotes.Gift:FireServer()
local Prices = require(ReplicatedStorage.Shared.Prices)
"#,
        )
        .unwrap();
    }

    #[test]
    fn blink_remotes_are_on_the_map() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("network")).unwrap();
        std::fs::write(
            d.path().join("network/remotes.blink"),
            "option ServerOutput = \"../src/Network.luau\"\n\nevent Hit {\n    From: Client,\n    Type: Reliable,\n    Call: SingleAsync,\n    Data: u8\n}\n\nfunction GetCoins {\n    Yield: Coroutine,\n    Return: u32\n}\n",
        )
        .unwrap();
        let r = blink_remotes(d.path());
        assert_eq!(r.len(), 2);
        assert_eq!(r[1].name, "Hit");
        assert_eq!(r[1].path.as_deref(), Some("network/remotes.blink:3"));
        assert_eq!(r[1].from_client.len(), 1);
        assert_eq!(r[0].class.as_deref(), Some("Blink function"));
        assert!(remote_line(&r[1]).contains("Blink checks the values"));
    }

    #[test]
    fn maps_a_project() {
        let d = tempfile::tempdir().unwrap();
        project(d.path());
        let m = build("boat", d.path(), None).unwrap();
        let shop = m
            .scripts
            .iter()
            .find(|s| s.file.ends_with("Shop.server.luau"))
            .unwrap();
        assert_eq!(shop.path, "ServerScriptService.Server.Shop");
        assert_eq!(shop.class, "Script");
        assert!(
            shop.requires
                .contains(&"src/shared/Prices.luau".to_string()),
            "{shop:?}"
        );
        assert!(
            shop.requires
                .contains(&"src/shared/Util/init.luau".to_string()),
            "{shop:?}"
        );
        let prices = m
            .scripts
            .iter()
            .find(|s| s.file.ends_with("Prices.luau"))
            .unwrap();
        assert_eq!(
            prices.requires,
            vec!["src/shared/Util/init.luau".to_string()]
        );
        assert_eq!(prices.required_by.len(), 2);
        let ui = m
            .scripts
            .iter()
            .find(|s| s.file.ends_with("ShopUI.client.luau"))
            .unwrap();
        assert_eq!(ui.class, "LocalScript");
        assert_eq!(ui.path, "StarterPlayer.StarterPlayerScripts.Client.ShopUI");

        let buy = m.remotes.iter().find(|r| r.name == "Buy").unwrap();
        assert_eq!(buy.path.as_deref(), Some("ReplicatedStorage.Remotes.Buy"));
        assert_eq!(buy.declared, vec!["project".to_string()]);
        assert_eq!(buy.from_client.len(), 1);
        assert_eq!(buy.handlers[0].checks, Some(true));
        assert_eq!(buy.handlers[0].args, Some(1));
        let sell = m.remotes.iter().find(|r| r.name == "Sell").unwrap();
        assert_eq!(sell.handlers[0].checks, Some(false), "{sell:?}");
        assert_eq!(sell.handlers[0].args, Some(2));

        assert_eq!(m.data[0].name, "PlayerData");
        assert_eq!(m.data[0].sites[0].line, 7);
        let pad = m.tags.iter().find(|t| t.name == "ShopPad").unwrap();
        assert_eq!(pad.objects, 1);
        assert_eq!(pad.read.len(), 1);
        assert!(
            m.attributes
                .iter()
                .any(|a| a.name == "Coins" && a.set.len() == 1)
        );

        let p = m.problems.join("\n");
        assert!(p.contains("server handler of Sell"), "{p}");
        assert!(p.contains("Gift is fired by the client"), "{p}");
        assert!(
            p.contains("ReplicatedStorage.Remotes.Gift is used by the code"),
            "{p}"
        );
        assert!(p.contains("ReplicatedStorage.Shared.Nope"), "{p}");
        assert!(!p.contains("Buy"), "{p}");
        // Tags and attributes are only judged with a world.
        assert!(!p.contains("Ghost"), "{p}");

        let s = m.summary(10_000);
        assert!(
            s.contains("Buy (RemoteEvent, ReplicatedStorage.Remotes.Buy)"),
            "{s}"
        );
        assert!(s.contains("NO CHECK"), "{s}");
        let t = m.text(Some("remotes"), Some("sell"));
        assert!(t.contains("Sell") && !t.contains("Buy"), "{t}");
        assert!(m.summary(300).chars().count() <= 300);
    }

    #[test]
    fn checks_against_the_world() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};
        let d = tempfile::tempdir().unwrap();
        project(d.path());
        let mut tags = rbx_dom_weak::types::Tags::new();
        tags.push("ShopPad");
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        let ws = dom.insert(root, InstanceBuilder::new("Workspace"));
        dom.insert(
            ws,
            InstanceBuilder::new("Part")
                .with_name("Pad")
                .with_property("Tags", tags),
        );
        let world = d.path().join("world.rbxl");
        crate::place_import::write_place(&dom, &world).unwrap();
        let m = build("boat", d.path(), Some(&world)).unwrap();
        assert!(m.world_note.is_none(), "{:?}", m.world_note);
        let pad = m.tags.iter().find(|t| t.name == "ShopPad").unwrap();
        assert_eq!(pad.objects, 2, "one in the project, one in the world");
        let p = m.problems.join("\n");
        assert!(p.contains("tag « Ghost » is read"), "{p}");
        assert!(p.contains("attribute « Price » is read"), "{p}");
        assert!(!p.contains("Coins"), "{p}");
    }

    #[test]
    fn the_cache_follows_the_files() {
        let d = tempfile::tempdir().unwrap();
        project(d.path());
        let a = digest(d.path(), None);
        assert_eq!(a, digest(d.path(), None));
        std::fs::write(d.path().join("src/server/New.server.luau"), "print(1)\n").unwrap();
        assert_ne!(a, digest(d.path(), None));
    }
}

//! The MCP servers Claude Code itself already has (user and local scope in `~/.claude.json`, a
//! project's `.mcp.json`, installed plugins, the organization's `managed-mcp.json`), read only: RoVibe
//! shows them so you know what every agent gets besides RoVibe's own servers, and never changes them.
//! Secrets stay hidden: no `env` or header value is kept, URL queries are cut and arguments that look
//! like keys are masked. Connectors from a claude.ai account are not on disk, so they are not listed.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::util::display_path;

/// Where a server is defined.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    /// `claude mcp add --scope user`: every folder.
    User,
    /// `claude mcp add` (local scope): this folder and below.
    Local(PathBuf),
    /// A `.mcp.json` file in this folder (shared with the repository).
    Project(PathBuf),
    /// An installed plugin (`name@marketplace`).
    Plugin(String),
    /// `managed-mcp.json`, set by an administrator.
    Managed,
}

impl Source {
    pub fn label(&self) -> String {
        match self {
            Source::User => "Your servers (every folder)".into(),
            Source::Local(p) => format!("Only in {}", display_path(p)),
            Source::Project(p) => format!(".mcp.json in {}", display_path(p)),
            Source::Plugin(id) => format!("Plugin {id}"),
            Source::Managed => "Managed by your organization".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClaudeServer {
    pub name: String,
    pub source: Source,
    /// `stdio`, `http`, `sse` or `ws`.
    pub transport: String,
    /// Command line (masked) or URL without its query.
    pub target: String,
    /// Number of environment variables or headers set (their values are never read out).
    pub secrets: usize,
    /// Why it may not run, e.g. "turned off in ~/Games" or "plugin disabled".
    pub off: Vec<String>,
}

/// The files read. `from_env` gives Claude Code's own; tests point them elsewhere.
#[derive(Debug, Clone)]
pub struct Files {
    pub claude_json: PathBuf,
    pub settings: PathBuf,
    pub plugins: PathBuf,
    pub managed: PathBuf,
}

impl Files {
    pub fn from_env() -> Files {
        let cfg_dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from);
        let dot = cfg_dir
            .clone()
            .unwrap_or_else(|| crate::util::home_dir().join(".claude"));
        Files {
            claude_json: cfg_dir
                .unwrap_or_else(crate::util::home_dir)
                .join(".claude.json"),
            settings: dot.join("settings.json"),
            plugins: std::env::var_os("CLAUDE_CODE_PLUGIN_CACHE_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| dot.join("plugins")),
            managed: PathBuf::from("/etc/claude-code/managed-mcp.json"),
        }
    }
}

#[derive(Debug, Default)]
pub struct Listing {
    pub servers: Vec<ClaudeServer>,
    /// Files that exist but could not be read.
    pub problems: Vec<String>,
    /// True when `managed-mcp.json` exists: then only its servers load.
    pub managed_only: bool,
}

fn read_json(p: &Path, problems: &mut Vec<String>) -> Option<Value> {
    let s = std::fs::read_to_string(p).ok()?;
    match serde_json::from_str(&s) {
        Ok(v) => Some(v),
        Err(e) => {
            problems.push(format!("{}: {e}", display_path(p)));
            None
        }
    }
}

fn looks_secret_word(s: &str) -> bool {
    let s = s.to_ascii_lowercase();
    [
        "key",
        "token",
        "secret",
        "password",
        "passwd",
        "auth",
        "bearer",
        "credential",
        "cookie",
    ]
    .iter()
    .any(|w| s.contains(w))
}

/// A long opaque value (an API key pasted as an argument).
fn looks_opaque(s: &str) -> bool {
    s.len() >= 24
        && !s.contains(['/', '.', ' ', '~', '@', ':'])
        && s.chars().any(|c| c.is_ascii_digit())
        && s.chars().any(|c| c.is_ascii_alphabetic())
}

fn short_path(a: &str) -> String {
    if a.starts_with('/') {
        display_path(Path::new(a))
    } else {
        a.to_string()
    }
}

fn quote(a: String) -> String {
    if a.is_empty() || a.contains([' ', '"', '\'']) {
        format!("\"{}\"", a.replace('"', "\\\""))
    } else {
        a
    }
}

/// `command args…` with paths shortened and anything that looks like a key masked.
pub fn masked_command(command: &str, args: &[String]) -> String {
    let mut out = vec![quote(short_path(command))];
    let mut hide_next = false;
    for a in args {
        let shown = if hide_next {
            hide_next = false;
            "•••".to_string()
        } else if let Some((k, _)) = a.split_once('=').filter(|(k, _)| looks_secret_word(k)) {
            format!("{k}=•••")
        } else if a.starts_with('-') && looks_secret_word(a) {
            hide_next = true;
            a.clone()
        } else if looks_opaque(a) {
            "•••".to_string()
        } else {
            short_path(a)
        };
        out.push(quote(shown));
    }
    out.join(" ")
}

/// The URL without credentials, query or fragment.
pub fn masked_url(url: &str) -> String {
    let cut = url.split(['?', '#']).next().unwrap_or(url);
    match cut.split_once("://") {
        Some((scheme, rest)) => {
            let rest = rest.rsplit_once('@').map(|(_, r)| r).unwrap_or(rest);
            format!("{scheme}://{rest}")
        }
        None => cut.to_string(),
    }
}

fn server_from(name: &str, v: &Value, source: Source) -> ClaudeServer {
    let url = v["url"].as_str();
    let transport = v["type"]
        .as_str()
        .map(|t| if t == "streamable-http" { "http" } else { t })
        .unwrap_or(if url.is_some() { "http" } else { "stdio" })
        .to_string();
    let target = match url {
        Some(u) => masked_url(u),
        None => {
            let args: Vec<String> = v["args"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            masked_command(v["command"].as_str().unwrap_or("?"), &args)
        }
    };
    let count = |k: &str| v[k].as_object().map(|o| o.len()).unwrap_or(0);
    ClaudeServer {
        name: name.to_string(),
        source,
        transport,
        target,
        secrets: count("env") + count("headers"),
        off: vec![],
    }
}

/// Servers of an `mcpServers` map, or of a file holding one (plugins may also write the map bare).
fn servers_of(map: &Value, source: &Source, out: &mut Vec<ClaudeServer>) {
    let m = if map["mcpServers"].is_object() {
        &map["mcpServers"]
    } else {
        map
    };
    if let Some(o) = m.as_object() {
        for (name, v) in o {
            if v.is_object() && (v.get("command").is_some() || v.get("url").is_some()) {
                out.push(server_from(name, v, source.clone()));
            }
        }
    }
}

fn plugin_servers(id: &str, root: &Path, out: &mut Vec<ClaudeServer>, problems: &mut Vec<String>) {
    let source = Source::Plugin(id.to_string());
    if let Some(v) = read_json(&root.join(".mcp.json"), problems) {
        servers_of(&v, &source, out);
    }
    let Some(manifest) = read_json(&root.join(".claude-plugin/plugin.json"), problems) else {
        return;
    };
    let entries: Vec<&Value> = match &manifest["mcpServers"] {
        Value::Array(a) => a.iter().collect(),
        Value::Null => vec![],
        v => vec![v],
    };
    for e in entries {
        match e {
            Value::String(p) if p.ends_with(".json") && !p.contains("..") => {
                if let Some(v) = read_json(&root.join(p), problems) {
                    servers_of(&v, &source, out);
                }
            }
            Value::Object(_) => servers_of(e, &source, out),
            _ => {}
        }
    }
}

/// Install folders of the installed plugins, from `installed_plugins.json` (both of its layouts:
/// one record or a list of records per plugin).
fn installed_plugins(plugins: &Path, problems: &mut Vec<String>) -> Vec<(String, PathBuf)> {
    let Some(v) = read_json(&plugins.join("installed_plugins.json"), problems) else {
        return vec![];
    };
    let mut out = vec![];
    if let Some(o) = v["plugins"].as_object() {
        for (id, recs) in o {
            let recs: Vec<&Value> = match recs {
                Value::Array(a) => a.iter().collect(),
                r => vec![r],
            };
            if let Some(p) = recs
                .iter()
                .filter_map(|r| r["installPath"].as_str())
                .map(PathBuf::from)
                .find(|p| p.is_dir())
            {
                out.push((id.clone(), p));
            }
        }
    }
    out
}

/// Every server Claude Code would know about in `folders` (environment roots and game code folders):
/// user scope, local scope of each folder and its parents, each folder's `.mcp.json`, installed
/// plugins and the managed file.
pub fn list(files: &Files, folders: &[PathBuf]) -> Listing {
    let mut l = Listing::default();
    let problems = &mut l.problems;
    let cj = read_json(&files.claude_json, problems).unwrap_or(Value::Null);
    servers_of(&cj["mcpServers"], &Source::User, &mut l.servers);

    let mut seen: Vec<PathBuf> = vec![];
    for f in folders {
        let mut p = Some(f.as_path());
        while let Some(d) = p {
            if !seen.iter().any(|s| s == d) {
                seen.push(d.to_path_buf());
                let local = &cj["projects"][d.to_string_lossy().as_ref()]["mcpServers"];
                servers_of(local, &Source::Local(d.to_path_buf()), &mut l.servers);
            }
            p = d.parent();
        }
    }
    let mut project_dirs: Vec<&PathBuf> = vec![];
    for f in folders {
        if project_dirs.contains(&f) {
            continue;
        }
        project_dirs.push(f);
        if let Some(v) = read_json(&f.join(".mcp.json"), problems) {
            servers_of(&v, &Source::Project(f.clone()), &mut l.servers);
        }
    }

    let settings = read_json(&files.settings, problems).unwrap_or(Value::Null);
    for (id, root) in installed_plugins(&files.plugins, problems) {
        let start = l.servers.len();
        plugin_servers(&id, &root, &mut l.servers, problems);
        if settings["enabledPlugins"][&id].as_bool() == Some(false) {
            for s in &mut l.servers[start..] {
                s.off.push("plugin turned off".into());
            }
        }
    }

    if let Some(v) = read_json(&files.managed, problems) {
        l.managed_only = true;
        servers_of(&v, &Source::Managed, &mut l.servers);
    }

    // Servers turned off per folder (`/mcp` toggles, rejected `.mcp.json` servers).
    for s in &mut l.servers {
        let ids = match &s.source {
            Source::Plugin(id) => {
                let plugin = id.split('@').next().unwrap_or(id);
                vec![format!("plugin:{plugin}:{}", s.name), s.name.clone()]
            }
            _ => vec![s.name.clone()],
        };
        for f in &project_dirs {
            let proj = &cj["projects"][f.to_string_lossy().as_ref()];
            let listed = |k: &str| {
                proj[k].as_array().is_some_and(|a| {
                    a.iter()
                        .any(|x| x.as_str().is_some_and(|n| ids.iter().any(|i| i == n)))
                })
            };
            let key = match s.source {
                Source::Project(_) => "disabledMcpjsonServers",
                _ => "disabledMcpServers",
            };
            if listed(key) {
                s.off.push(format!("turned off in {}", display_path(f)));
            }
        }
        if l.managed_only && s.source != Source::Managed {
            s.off.push("not loaded: managed-mcp.json takes over".into());
        }
    }
    l.servers
        .sort_by(|a, b| a.source.cmp(&b.source).then(a.name.cmp(&b.name)));
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_are_masked() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            masked_command(
                "npx",
                &a(&["-y", "srv", "--api-key", "abc", "TOKEN=xyz", "--port", "80"])
            ),
            "npx -y srv --api-key ••• TOKEN=••• --port 80"
        );
        assert_eq!(
            masked_command("srv", &a(&["sk1234567890abcdefghijklmnop"])),
            "srv •••"
        );
        assert_eq!(
            masked_url("https://user:pw@mcp.example.com/mcp?key=1#x"),
            "https://mcp.example.com/mcp"
        );
    }

    #[test]
    fn lists_every_scope_read_only() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path();
        let games = root.join("games");
        let code = games.join("one/code");
        std::fs::create_dir_all(&code).unwrap();
        let plugin = root.join("plugins/cache/mp/tools/1.0");
        std::fs::create_dir_all(plugin.join(".claude-plugin")).unwrap();
        let cj = serde_json::json!({
            "mcpServers": {
                "studio": { "type": "stdio", "command": "/usr/bin/studio-mcp", "args": [], "env": { "K": "hunter2-value" } },
                "remote": { "type": "http", "url": "https://mcp.example.com/mcp?token=abc", "headers": { "Authorization": "x" } }
            },
            "projects": {
                games.to_string_lossy(): {
                    "mcpServers": { "here": { "command": "here-mcp" } },
                    "disabledMcpServers": ["studio"]
                }
            }
        });
        let claude_json = root.join(".claude.json");
        std::fs::write(&claude_json, cj.to_string()).unwrap();
        std::fs::write(
            code.join(".mcp.json"),
            r#"{"mcpServers":{"shared":{"command":"node","args":["s.js"]}}}"#,
        )
        .unwrap();
        std::fs::write(
            root.join("plugins/installed_plugins.json"),
            serde_json::json!({ "version": 2, "plugins": { "tools@mp": [ { "scope": "user", "installPath": plugin } ] } })
                .to_string(),
        )
        .unwrap();
        std::fs::write(
            plugin.join(".claude-plugin/plugin.json"),
            r#"{"name":"tools","mcpServers":{"pt":{"command":"pt"}}}"#,
        )
        .unwrap();
        std::fs::write(
            plugin.join(".mcp.json"),
            r#"{"bare":{"url":"https://b.example.com"}}"#,
        )
        .unwrap();
        let settings = root.join("settings.json");
        std::fs::write(&settings, r#"{"enabledPlugins":{"tools@mp":false}}"#).unwrap();
        let before = std::fs::read_to_string(&claude_json).unwrap();

        let files = Files {
            claude_json: claude_json.clone(),
            settings,
            plugins: root.join("plugins"),
            managed: root.join("none.json"),
        };
        let l = list(&files, &[games.clone(), code.clone()]);
        let names: Vec<(&str, &Source)> = l
            .servers
            .iter()
            .map(|s| (s.name.as_str(), &s.source))
            .collect();
        assert_eq!(
            names,
            vec![
                ("remote", &Source::User),
                ("studio", &Source::User),
                ("here", &Source::Local(games.clone())),
                ("shared", &Source::Project(code.clone())),
                ("bare", &Source::Plugin("tools@mp".into())),
                ("pt", &Source::Plugin("tools@mp".into())),
            ]
        );
        let get = |n: &str| l.servers.iter().find(|s| s.name == n).unwrap();
        assert_eq!(get("remote").target, "https://mcp.example.com/mcp");
        assert_eq!(get("remote").secrets, 1);
        assert_eq!(get("studio").target, "/usr/bin/studio-mcp");
        assert!(get("studio").off[0].starts_with("turned off in"));
        assert_eq!(get("pt").off, vec!["plugin turned off".to_string()]);
        assert!(l.problems.is_empty(), "{:?}", l.problems);
        assert!(!format!("{l:?}").contains("hunter2"));
        assert!(!format!("{l:?}").contains("token=abc"));
        assert_eq!(std::fs::read_to_string(&claude_json).unwrap(), before);
    }
}

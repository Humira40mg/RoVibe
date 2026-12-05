//! MCP servers of RoVibe's gateway (plan §3.5, §6.4): folders holding a `manifest.json` in the same
//! format as mcpctl, registered in `config.toml` as `[[mcp_server]]`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::config::{Config, McpServerEntry};
use crate::util::expand_tilde;

/// `manifest.json`: `{name, description, command, args, env, vram_mb}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Manifest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_mb: Option<u64>,
}

impl Manifest {
    pub fn load(folder: &Path) -> anyhow::Result<Manifest> {
        let f = folder.join("manifest.json");
        let text =
            std::fs::read_to_string(&f).with_context(|| format!("reading {}", f.display()))?;
        let m: Manifest =
            serde_json::from_str(&text).with_context(|| format!("parsing {}", f.display()))?;
        if m.name.trim().is_empty() || m.command.trim().is_empty() {
            bail!("{}: `name` and `command` are required", f.display());
        }
        Ok(m)
    }

    /// The program to run: `~` is expanded, a path with a `/` is relative to the folder, a bare name is
    /// looked up on the PATH by the OS.
    pub fn program(&self, folder: &Path) -> PathBuf {
        let c = self.command.trim();
        if c.starts_with('~') || c.starts_with('/') {
            expand_tilde(c)
        } else if c.contains('/') {
            folder.join(c)
        } else {
            PathBuf::from(c)
        }
    }
}

/// A registered server, ready to start.
#[derive(Debug, Clone, Serialize)]
pub struct Server {
    pub name: String,
    pub mode: String,
    pub folder: PathBuf,
    pub manifest: Manifest,
    pub generators: Vec<String>,
    pub kind: Option<String>,
    /// Takes the `gpu` lock while running.
    pub gpu: bool,
}

impl Server {
    pub fn from_entry(cfg: &Config, e: &McpServerEntry) -> anyhow::Result<Server> {
        let folder = expand_tilde(&e.folder);
        let manifest = Manifest::load(&folder)?;
        let gpu = e.gpu.unwrap_or_else(|| {
            manifest
                .vram_mb
                .is_some_and(|v| v >= cfg.gateway.gpu_min_vram_mb)
        });
        Ok(Server {
            name: e.name.clone().unwrap_or_else(|| manifest.name.clone()),
            mode: e.mode.clone(),
            folder,
            manifest,
            generators: e.generators.clone(),
            kind: e.kind.clone(),
            gpu,
        })
    }

    pub fn is_generator(&self, tool: &str) -> bool {
        self.generators.iter().any(|g| g == tool)
    }
}

/// Every registered server; folders that cannot be read are returned as errors, not skipped silently.
pub fn all(cfg: &Config) -> Vec<Result<Server, (String, String)>> {
    cfg.mcp_servers
        .iter()
        .map(|e| Server::from_entry(cfg, e).map_err(|err| (e.folder.clone(), format!("{err:#}"))))
        .collect()
}

/// Registers a folder (it must hold a valid manifest). Returns the server.
pub fn add(
    cfg: &mut Config,
    folder: &Path,
    mode: &str,
    name: Option<&str>,
) -> anyhow::Result<Server> {
    let folder = std::fs::canonicalize(folder)
        .with_context(|| format!("folder {} not found", folder.display()))?;
    let mut e = McpServerEntry::new(&crate::util::display_path(&folder), mode);
    e.name = name.map(String::from);
    let s = Server::from_entry(cfg, &e)?;
    for other in all(cfg).into_iter().flatten() {
        if other.name == s.name {
            bail!(
                "a server named « {} » is already registered ({})",
                s.name,
                other.folder.display()
            );
        }
    }
    cfg.mcp_servers.push(e);
    cfg.validate()?;
    Ok(s)
}

/// Unregisters a server by name or folder. Files are never deleted.
pub fn remove(cfg: &mut Config, key: &str) -> anyhow::Result<McpServerEntry> {
    let idx = cfg.mcp_servers.iter().position(|e| {
        e.name.as_deref() == Some(key)
            || e.folder == key
            || expand_tilde(&e.folder) == expand_tilde(key)
            || Manifest::load(&expand_tilde(&e.folder)).is_ok_and(|m| m.name == key)
    });
    match idx {
        Some(i) => Ok(cfg.mcp_servers.remove(i)),
        None => bail!("no registered MCP server « {key} »"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_commands_and_gpu_default() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("manifest.json"),
            r#"{"name":"gen","description":"d","command":".venv/bin/gen","args":["-m","x"],"env":{"A":"1"},"vram_mb":6000}"#,
        )
        .unwrap();
        let m = Manifest::load(dir.path()).unwrap();
        assert_eq!(m.program(dir.path()), dir.path().join(".venv/bin/gen"));
        assert_eq!(m.env["A"], "1");
        let bare = Manifest {
            command: "python3".into(),
            ..m.clone()
        };
        assert_eq!(bare.program(dir.path()), PathBuf::from("python3"));

        let mut cfg = Config::default();
        let s = add(&mut cfg, dir.path(), "dispo", None).unwrap();
        assert_eq!(s.name, "gen");
        assert!(s.gpu, "6000 MB is above the default threshold");
        assert!(
            add(&mut cfg, dir.path(), "dispo", None).is_err(),
            "same name twice"
        );
        remove(&mut cfg, "gen").unwrap();
        assert!(cfg.mcp_servers.is_empty());
        assert!(add(&mut cfg, dir.path(), "sometimes", None).is_err());
    }
}

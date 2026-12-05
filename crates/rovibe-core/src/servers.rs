//! MCP servers of RoVibe's gateway (plan §3.5, §6.4): folders holding a `manifest.json` in the same
//! format as mcpctl, registered in `config.toml` as `[[mcp_server]]`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use rusqlite::{Connection, params};

use crate::config::{Config, McpServerEntry};
use crate::procs::ProcId;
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

// ------------------------------------------------------------------ running instances

/// A server process started by a `rovibe gateway` (table `gateway_instance`).
#[derive(Debug, Clone, Serialize)]
pub struct Instance {
    pub id: i64,
    pub server: String,
    pub pid: u32,
    pub starttime: u64,
    pub gateway_pid: u32,
    pub vram_mb: Option<i64>,
    pub started_at: i64,
}

impl Instance {
    pub fn proc_id(&self) -> ProcId {
        ProcId {
            pid: self.pid,
            starttime: self.starttime,
        }
    }
}

pub fn record_instance(
    conn: &Connection,
    server: &str,
    child: ProcId,
    vram_mb: Option<i64>,
    now: i64,
) -> anyhow::Result<i64> {
    conn.execute(
        "INSERT INTO gateway_instance (server, pid, starttime, gateway_pid, vram_mb, started_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            server,
            child.pid,
            child.starttime as i64,
            std::process::id(),
            vram_mb,
            now
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn mark_stopped(conn: &Connection, id: i64, now: i64) -> anyhow::Result<()> {
    conn.execute(
        "UPDATE gateway_instance SET stopped_at = ?2 WHERE id = ?1 AND stopped_at IS NULL",
        params![id, now],
    )?;
    Ok(())
}

/// Instances still running; rows of dead processes are closed on the way.
pub fn live_instances(conn: &Connection, now: i64) -> anyhow::Result<Vec<Instance>> {
    let mut st = conn.prepare(
        "SELECT id, server, pid, starttime, gateway_pid, vram_mb, started_at FROM gateway_instance
         WHERE stopped_at IS NULL ORDER BY id",
    )?;
    let rows: Vec<Instance> = st
        .query_map([], |r| {
            Ok(Instance {
                id: r.get(0)?,
                server: r.get(1)?,
                pid: r.get(2)?,
                starttime: r.get::<_, i64>(3)? as u64,
                gateway_pid: r.get(4)?,
                vram_mb: r.get(5)?,
                started_at: r.get(6)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    let mut live = vec![];
    for i in rows {
        if i.proc_id().is_alive() {
            live.push(i);
        } else {
            mark_stopped(conn, i.id, now)?;
        }
    }
    Ok(live)
}

/// Stops GPU-heavy servers (`vram_mb > 0`) of every gateway, or only of the gateways run under
/// `owner` (the session whose `gpu` lock ended). Returns the instances stopped.
pub fn free_vram(
    conn: &Connection,
    owner: Option<ProcId>,
    now: i64,
) -> anyhow::Result<Vec<Instance>> {
    let mut stopped = vec![];
    for i in live_instances(conn, now)? {
        if i.vram_mb.unwrap_or(0) <= 0 {
            continue;
        }
        if let Some(o) = owner {
            let under = i.gateway_pid == o.pid
                || crate::procs::ancestors(i.gateway_pid)
                    .iter()
                    .any(|(pid, _)| *pid == o.pid);
            if !under {
                continue;
            }
        }
        let mut pids = crate::procs::tree(i.pid);
        if !pids.contains(&i.pid) {
            pids.push(i.pid);
        }
        crate::procs::terminate(&pids, std::time::Duration::from_secs(5));
        mark_stopped(conn, i.id, now)?;
        stopped.push(i);
    }
    Ok(stopped)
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

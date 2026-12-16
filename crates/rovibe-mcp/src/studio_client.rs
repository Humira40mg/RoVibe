//! RoVibe as an MCP *client* of the Studio MCP server (TuxBlox's `studio-mcp` gateway, plan §6.2).
//! The connection is opened on demand and closed right after, so nothing stays resident.
//!
//! Tool names and fields are those of the Studio MCP server: `list_roblox_studios` returns
//! `{"studios":[{id, name, mode, state, persistedToCloud, placeId, universeId, file}]}` and
//! `save_place(studio_id)` returns a `status` of Saved / NotNeeded / NeedsUserAction / Busy / Failed.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, bail};
use rmcp::model::CallToolRequestParams;
use rmcp::service::{RoleClient, RunningService};
use rmcp::{ServiceExt, transport::IntoTransport};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StudioInstance {
    pub id: String,
    pub name: String,
    pub mode: Option<String>,
    pub state: Option<String>,
    pub persisted_to_cloud: Option<bool>,
    pub place_id: Option<i64>,
    pub universe_id: Option<i64>,
    pub file: Option<String>,
}

impl StudioInstance {
    /// True if Studio reports `path` itself as the open file.
    pub fn same_path(&self, path: &Path) -> bool {
        self.file
            .as_ref()
            .is_some_and(|f| Path::new(&f.replace('\\', "/")) == path)
    }

    /// True if this instance may have `path` open. Under TuxBlox, Studio reports only the file's base
    /// name (`world.rbxl`), so the comparison falls back to the file name: every game's world has the
    /// same one, so callers must not take a name match alone as proof (see `ops::studio_switch`).
    pub fn has_file(&self, path: &Path) -> bool {
        if self.same_path(path) {
            return true;
        }
        let Some(f) = &self.file else { return false };
        let f = f.replace('\\', "/");
        let fname = f.rsplit('/').next().unwrap_or(&f);
        path.file_name().and_then(|n| n.to_str()) == Some(fname)
            || self
                .name
                .contains(path.file_name().and_then(|n| n.to_str()).unwrap_or("\u{0}"))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct SaveResult {
    pub status: String,
    pub message: Option<String>,
    pub version: Option<i64>,
    pub file_path: Option<String>,
}

impl SaveResult {
    pub fn ok(&self) -> bool {
        matches!(self.status.as_str(), "Saved" | "NotNeeded")
    }
}

/// The text items of a tool answer.
pub fn texts(r: &rmcp::model::CallToolResult) -> Vec<String> {
    r.content
        .iter()
        .filter_map(|c| c.as_text().map(|t| t.text.clone()))
        .collect()
}

pub struct StudioMcp {
    client: RunningService<RoleClient, ()>,
    timeout: Duration,
}

impl StudioMcp {
    /// Spawns the Studio MCP server command and initializes the session.
    pub async fn spawn(command: &Path, timeout: Duration) -> anyhow::Result<StudioMcp> {
        if !command.exists() {
            bail!(
                "Studio MCP server not found (looked for {}, and roblox-studio-mcp on the PATH and in \
                 ~/.local/bin) — set [studio] studio_mcp in the config to the command your Claude Code \
                 `roblox-studio` server uses",
                command.display()
            );
        }
        let mut cmd = tokio::process::Command::new(command);
        cmd.kill_on_drop(true);
        let (transport, _stderr) = rmcp::transport::TokioChildProcess::builder(cmd)
            .stderr(std::process::Stdio::null())
            .spawn()
            .with_context(|| format!("starting {}", command.display()))?;
        Self::connect(transport, timeout).await
    }

    /// Connects over any transport (tests use an in-memory pipe).
    pub async fn connect<T, E, A>(transport: T, timeout: Duration) -> anyhow::Result<StudioMcp>
    where
        T: IntoTransport<RoleClient, E, A>,
        E: std::error::Error + Send + Sync + 'static,
    {
        let client = tokio::time::timeout(timeout, ().serve(transport))
            .await
            .context("the Studio MCP server did not answer in time")??;
        Ok(StudioMcp { client, timeout })
    }

    /// Calls a tool and returns its JSON answer. Studio MCP tools may return several text items
    /// (a human summary, then the JSON): the first item that parses as JSON wins.
    async fn call(
        &self,
        tool: &'static str,
        args: serde_json::Value,
    ) -> anyhow::Result<serde_json::Value> {
        let r = self.call_raw(tool, args, self.timeout).await?;
        let items = texts(&r);
        if let Some(v) = r.structured_content.clone() {
            return Ok(v);
        }
        items
            .iter()
            .find_map(|t| {
                serde_json::from_str::<serde_json::Value>(t.trim())
                    .ok()
                    .filter(|v| v.is_object())
            })
            .with_context(|| format!("unexpected {tool} answer: {}", items.join(" | ")))
    }

    /// Calls a tool and returns its whole answer (texts and images). A tool error is an `Err`.
    pub async fn call_raw(
        &self,
        tool: &'static str,
        args: serde_json::Value,
        timeout: Duration,
    ) -> anyhow::Result<rmcp::model::CallToolResult> {
        let mut p = CallToolRequestParams::new(tool);
        if let serde_json::Value::Object(m) = args {
            if !m.is_empty() {
                p = p.with_arguments(m);
            }
        }
        let r = tokio::time::timeout(timeout, self.client.call_tool(p))
            .await
            .with_context(|| format!("{tool}: no answer from Studio in time"))??;
        if r.is_error == Some(true) {
            bail!("{tool}: {}", texts(&r).join(" "));
        }
        Ok(r)
    }

    /// Runs Luau in one of a Studio's data models (`Edit`, or `Server` / `Client` during a play test)
    /// and returns the answer's texts.
    pub async fn execute_luau(
        &self,
        studio_id: &str,
        datamodel: &str,
        code: &str,
        timeout: Duration,
    ) -> anyhow::Result<Vec<String>> {
        let r = self
            .call_raw(
                "execute_luau",
                serde_json::json!({ "studio_id": studio_id, "datamodel_type": datamodel, "code": code }),
                timeout,
            )
            .await?;
        Ok(texts(&r))
    }

    /// Starts or stops a play test.
    pub async fn play(&self, studio_id: &str, start: bool) -> anyhow::Result<()> {
        self.call_raw(
            "start_stop_play",
            serde_json::json!({ "studio_id": studio_id, "is_start": start }),
            self.timeout.max(Duration::from_secs(60)),
        )
        .await?;
        Ok(())
    }

    /// A screenshot of Studio's viewport: the images of the answer (bytes, MIME type), and its texts.
    pub async fn capture(
        &self,
        studio_id: &str,
        label: &str,
    ) -> anyhow::Result<(Vec<(Vec<u8>, String)>, Vec<String>)> {
        use base64::Engine;
        let r = self
            .call_raw(
                "screen_capture",
                serde_json::json!({ "studio_id": studio_id, "capture_id": label }),
                self.timeout.max(Duration::from_secs(60)),
            )
            .await?;
        let mut images = vec![];
        for c in &r.content {
            if let Some(i) = c.as_image() {
                if let Ok(b) = base64::engine::general_purpose::STANDARD.decode(i.data.as_bytes()) {
                    images.push((b, i.mime_type.clone()));
                }
            }
        }
        Ok((images, texts(&r)))
    }

    pub async fn list(&self) -> anyhow::Result<Vec<StudioInstance>> {
        #[derive(Deserialize)]
        struct L {
            #[serde(default)]
            studios: Vec<StudioInstance>,
        }
        let text = self
            .call("list_roblox_studios", serde_json::json!({}))
            .await?;
        let l: L = serde_json::from_value(text.clone())
            .with_context(|| format!("unexpected list_roblox_studios answer: {text}"))?;
        Ok(l.studios)
    }

    /// File > Save of one instance. Never publishes.
    pub async fn save(&self, studio_id: &str) -> anyhow::Result<SaveResult> {
        let v = self
            .call("save_place", serde_json::json!({ "studio_id": studio_id }))
            .await?;
        serde_json::from_value(v.clone())
            .with_context(|| format!("unexpected save_place answer: {v}"))
    }

    pub async fn close(self) {
        let _ = self.client.cancel().await;
    }
}

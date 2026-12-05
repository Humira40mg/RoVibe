//! Test double of the Studio MCP server, used by `tests/locks_studio.rs` only (not installed).
//! State lives in `$FAKE_STUDIO_DIR`: `opened` holds the file open in "Studio" (written by the fake
//! launcher), `needs_user` makes `save_place` answer NeedsUserAction, `saves` counts saves.

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{ServerCapabilities, ServerConfig};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Clone)]
struct Fake {
    dir: PathBuf,
    tool_router: ToolRouter<Self>,
}

#[derive(Deserialize, JsonSchema)]
struct Id {
    studio_id: String,
}

#[tool_router]
impl Fake {
    #[tool(description = "list")]
    fn list_roblox_studios(&self) -> String {
        let opened = std::fs::read_to_string(self.dir.join("opened")).unwrap_or_default();
        let studios: Vec<_> = opened
            .lines()
            .filter(|l| !l.is_empty())
            .enumerate()
            .map(|(i, f)| {
                let name = f.rsplit('/').next().unwrap_or(f);
                serde_json::json!({ "id": format!("studio-{i}"), "name": name, "mode": "Edit",
                                    "persistedToCloud": false, "file": f })
            })
            .collect();
        serde_json::json!({ "studios": studios }).to_string()
    }

    #[tool(description = "save")]
    fn save_place(&self, Parameters(a): Parameters<Id>) -> String {
        if self.dir.join("needs_user").exists() {
            return serde_json::json!({ "status": "NeedsUserAction", "message": "never saved" })
                .to_string();
        }
        let n: u32 = std::fs::read_to_string(self.dir.join("saves"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        std::fs::write(self.dir.join("saves"), (n + 1).to_string()).unwrap();
        serde_json::json!({ "status": "Saved", "filePath": a.studio_id }).to_string()
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Fake {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
    }
}

fn main() -> anyhow::Result<()> {
    let dir = PathBuf::from(std::env::var("FAKE_STUDIO_DIR")?);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let s = Fake {
            dir,
            tool_router: Fake::tool_router(),
        }
        .serve(rmcp::transport::stdio())
        .await?;
        s.waiting().await?;
        Ok(())
    })
}

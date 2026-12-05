//! `rovibe mcp`: the MCP server agents talk to (stdio). Phase 1 exposes the game registry;
//! locks, studio-switch, assets and stats tools arrive with their phases (plan §9).
//!
//! Every tool here is reachable by an agent. Nothing in this crate may publish a place to players
//! (plan §8): only `publish_saved` will exist, in phase 6.

use std::sync::{Arc, Mutex};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use rovibe_core::{Ctx, games};
use serde::Deserialize;

pub const INSTRUCTIONS: &str = "RoVibe: the user's Roblox control room. Use it to look up the games you work on \
(repository, universe/place ids, folders). Coming in later versions: Studio/GPU locks, studio_switch, the asset \
library (search it before generating anything) and game stats. You can never publish to players.";

#[derive(Clone)]
pub struct RovibeServer {
    ctx: Arc<Mutex<Ctx>>,
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GameListArgs {
    /// Only games of this environment (optional).
    pub environment: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GameShowArgs {
    /// Game identifier (slug), numeric id or exact name.
    pub game: String,
}

fn to_text<T: serde::Serialize>(v: &T) -> Result<String, String> {
    serde_json::to_string_pretty(v).map_err(|e| e.to_string())
}

#[tool_router]
impl RovibeServer {
    pub fn new(ctx: Ctx) -> Self {
        RovibeServer {
            ctx: Arc::new(Mutex::new(ctx)),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        description = "List the user's Roblox games registered in RoVibe (slug, name, environment, universe and place ids)."
    )]
    fn game_list(&self, Parameters(args): Parameters<GameListArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let list = games::list(&ctx.db, args.environment.as_deref()).map_err(|e| e.to_string())?;
        let rows: Vec<_> = list
            .iter()
            .map(|g| {
                serde_json::json!({
                    "slug": g.slug, "name": g.name, "environment": g.environment,
                    "universe_id": g.universe_id, "place_id": g.place_id,
                })
            })
            .collect();
        to_text(&rows)
    }

    #[tool(
        description = "Show one game: ids, repository, world file and the resolved folders (code, worlds, backups, captures, exports, asset library)."
    )]
    fn game_show(&self, Parameters(args): Parameters<GameShowArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let g = games::get(&ctx.db, &args.game).map_err(|e| e.to_string())?;
        let folders = games::folders(&ctx.config, &g);
        to_text(&serde_json::json!({ "game": g, "folders": folders }))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for RovibeServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("rovibe", env!("CARGO_PKG_VERSION")))
            .with_instructions(INSTRUCTIONS)
    }
}

/// Serves on stdin/stdout until the client disconnects. Single-threaded runtime: a few MB of RSS.
pub fn serve_stdio(ctx: Ctx) -> anyhow::Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    rt.block_on(async move {
        let service = RovibeServer::new(ctx)
            .serve(rmcp::transport::stdio())
            .await?;
        service.waiting().await?;
        Ok(())
    })
}

//! `rovibe mcp`: the MCP server agents talk to (stdio): game registry, Studio/GPU locks and
//! `studio_switch`; assets, memory and stats tools arrive with their phases (plan §9).
//!
//! The owner of every lock taken here is this `rovibe mcp` process, which lives exactly as long as the
//! agent's session: when the session ends, its locks are freed.
//!
//! Every tool here is reachable by an agent. Nothing in this crate may publish a place to players
//! (plan §8): only `publish_saved` will exist, in phase 6.

pub mod ops;
pub mod studio_client;

use std::sync::{Arc, Mutex};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use rovibe_core::locks::{self, Holder, Resource};
use rovibe_core::procs::ProcId;
use rovibe_core::{Ctx, games};
use serde::Deserialize;

pub const INSTRUCTIONS: &str = "RoVibe: the user's Roblox control room. Use it to look up the games you work on \
(repository, universe/place ids, folders). Roblox Studio and the GPU are shared by several agents: take the \
`studio` lock (lock_acquire) before any Studio MCP call and open your game with studio_switch, which returns the \
studio_id to use; take the `gpu` lock before GPU-heavy generation. Renew a lock you still need (lock_renew) and \
release it as soon as you are done (lock_release): locks expire, and Studio is saved and closed when the studio \
lock expires. You can never publish to players.";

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

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LockAcquireArgs {
    /// `studio` or `gpu`.
    pub resource: String,
    /// The game you work on (slug, id or name), recorded with the lock.
    pub game: Option<String>,
    /// Lifetime in minutes before the lock expires unless renewed (default from the config, 15).
    pub ttl_minutes: Option<i64>,
    /// Seconds to wait in the queue if someone else holds it (default 0: answer at once; max 1800).
    pub wait_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LockRenewArgs {
    /// `studio` or `gpu`.
    pub resource: String,
    /// New lifetime in minutes from now (default 15). It never goes past the hard cap.
    pub ttl_minutes: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LockReleaseArgs {
    /// `studio` or `gpu`.
    pub resource: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioSwitchArgs {
    /// The game (slug, id or name).
    pub game: String,
    /// `world` (the game's world file, default), `scratch` (a throwaway copy of it) or `cloud`
    /// (the place on Roblox).
    pub target: Option<String>,
}

fn holder() -> Holder {
    Holder {
        label: std::env::var("ROVIBE_AGENT_LABEL")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|s| {
                if s.starts_with("agent:") {
                    s
                } else {
                    format!("agent:{s}")
                }
            })
            .unwrap_or_else(|| format!("agent:{}", std::process::id())),
        agent_id: std::env::var("ROVIBE_AGENT_ID")
            .ok()
            .and_then(|s| s.parse().ok()),
        owner: ProcId::current(),
    }
}

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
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

    #[tool(
        description = "Take the `studio` or `gpu` lock. Answers outcome acquired / already_held / queued (with your position). \
Set wait_seconds to wait in the queue. Take `studio` before any Studio MCP call; renew it while you work, release it when done."
    )]
    async fn lock_acquire(
        &self,
        Parameters(a): Parameters<LockAcquireArgs>,
    ) -> Result<String, String> {
        let resource: Resource = a.resource.parse().map_err(err)?;
        let r = ops::acquire(
            &self.ctx,
            ops::AcquireArgs {
                resource,
                holder: holder(),
                game: a.game,
                ttl_s: a.ttl_minutes.map(|m| m * 60),
                wait: std::time::Duration::from_secs(a.wait_seconds.unwrap_or(0).min(1800)),
            },
        )
        .await
        .map_err(err)?;
        to_text(&r)
    }

    #[tool(description = "Extend a lock you hold (never past its hard cap, 60 min by default).")]
    fn lock_renew(&self, Parameters(a): Parameters<LockRenewArgs>) -> Result<String, String> {
        let resource: Resource = a.resource.parse().map_err(err)?;
        let l = ops::renew(
            &self.ctx,
            resource,
            ProcId::current(),
            a.ttl_minutes.map(|m| m * 60),
        )
        .map_err(err)?;
        to_text(&l)
    }

    #[tool(
        description = "Release a lock you hold. Releasing `studio` saves the open place and backs up the game's world (Studio stays open)."
    )]
    async fn lock_release(
        &self,
        Parameters(a): Parameters<LockReleaseArgs>,
    ) -> Result<String, String> {
        let resource: Resource = a.resource.parse().map_err(err)?;
        let label = holder().label;
        let r = ops::release(&self.ctx, resource, Some(ProcId::current()), &label)
            .await
            .map_err(err)?;
        to_text(&r)
    }

    #[tool(description = "Who holds the studio and gpu locks, until when, and who is waiting.")]
    async fn lock_status(&self) -> Result<String, String> {
        ops::reap(&self.ctx).await.map_err(err)?;
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        to_text(&locks::status(&ctx.db).map_err(err)?)
    }

    #[tool(
        description = "Open a game in Roblox Studio and get the studio_id to pass to Studio MCP tools. You must hold the `studio` lock. \
target: world (the game's world file, default), scratch (a throwaway copy for tests) or cloud (the place on Roblox). \
Whatever was open is saved first (never published) and closed; if it cannot be saved, nothing is closed and you get an error to relay."
    )]
    async fn studio_switch(
        &self,
        Parameters(a): Parameters<StudioSwitchArgs>,
    ) -> Result<String, String> {
        let target = match a.target.as_deref().unwrap_or("world") {
            "world" => ops::Target::World,
            "scratch" => ops::Target::Scratch,
            "cloud" => ops::Target::Cloud,
            t => return Err(format!("unknown target « {t} » (world, scratch or cloud)")),
        };
        let r = ops::studio_switch(&self.ctx, &a.game, target, ProcId::current())
            .await
            .map_err(err)?;
        to_text(&r)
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

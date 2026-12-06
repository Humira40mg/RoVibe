//! `rovibe mcp`: the MCP server agents talk to (stdio): game registry, Studio/GPU locks and
//! `studio_switch`, the asset library, agent status, the game memory and stats (plan §9).
//!
//! The owner of every lock taken here is this `rovibe mcp` process, which lives exactly as long as the
//! agent's session: when the session ends, its locks are freed.
//!
//! Every tool here is reachable by an agent. Nothing in this crate may publish a place to players
//! (plan §8): `publish_saved` uploads versions players never see (`rovibe_core::places::Saved`).

pub mod gateway;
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
use rovibe_core::util::now;
use rovibe_core::{Ctx, assets, games, journal, memory};
use serde::Deserialize;

pub const INSTRUCTIONS: &str = "RoVibe: the user's Roblox control room. Use it to look up the games you work on \
(repository, universe/place ids, folders). Roblox Studio and the GPU are shared by several agents: take the \
`studio` lock (lock_acquire) before any Studio MCP call and open your game with studio_switch, which returns the \
studio_id to use; take the `gpu` lock before GPU-heavy generation. Renew a lock you still need (lock_renew) and \
release it as soon as you are done (lock_release): locks expire, and Studio is saved and closed when the studio \
lock expires. Before making any sound, music, voice, texture or model, search the asset library (assets_search): \
reuse what exists; register what you make (assets_register) and record Roblox ids after uploads \
(assets_mark_uploaded). Each game has a memory (Markdown notes on its systems, modules, decisions and lessons): \
search it (memory_search) before building a system, since another game may already have one to reuse, and when you \
finish something worth knowing, record what you built, where and why (memory_write). Game analytics: stats_summary; \
log new events through the game's RoVibe Stats module (rovibe-stats skill). When RoVibe started you as an \
agent, report with agent_status when you need the user. To put your work on Roblox, publish_saved uploads a \
Saved version of the game's world (players do not get it); you can never publish to players: tell the user it \
is ready and they publish from RoVibe.";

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

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsSearchArgs {
    /// Words describing what you need (e.g. "wooden door creak"). Empty lists recent assets.
    pub query: Option<String>,
    /// model, sfx, music, voice, texture, image, vfx or animation.
    pub kind: Option<String>,
    pub style: Option<String>,
    /// Minimum duration in milliseconds (audio).
    pub min_ms: Option<i64>,
    /// Maximum duration in milliseconds (audio).
    pub max_ms: Option<i64>,
    /// Only assets linked to this game.
    pub game: Option<String>,
    /// Default 10, max 50.
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetIdArgs {
    pub id: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsRegisterArgs {
    /// Absolute path of the file. It is copied into the library (same content is never stored twice).
    pub file: String,
    /// model, sfx, music, voice, texture, image, vfx or animation (guessed when omitted).
    pub kind: Option<String>,
    pub name: String,
    pub description: String,
    /// Comma-separated search words.
    pub keywords: Option<String>,
    pub style: Option<String>,
    pub license: Option<String>,
    /// Tool that generated it, its prompt and seed, when generated.
    pub origin_tool: Option<String>,
    pub origin_prompt: Option<String>,
    pub origin_seed: Option<String>,
    /// How it was made (free JSON: steps, parameters, source assets…).
    pub recipe: Option<serde_json::Value>,
    /// Game to link it to.
    pub game: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsLinkArgs {
    pub id: i64,
    pub game: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsUploadedArgs {
    pub id: i64,
    pub game: String,
    /// The id Roblox gave the uploaded asset (rbxassetid://<id>).
    pub roblox_asset_id: i64,
    /// unknown (default), granted, pending or not_needed: whether the game may use it.
    pub permission: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsOverrideArgs {
    /// What you are about to generate.
    pub query: String,
    /// Why none of the existing assets fits (recorded and shown to the user).
    pub justification: String,
    /// The generation tool (its name or its end, e.g. `generate_3d`); any tool when omitted.
    pub tool: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AgentStatusArgs {
    /// `waiting` (you need the user: a decision, a login, a file), `blocked` (stuck on something
    /// outside your control), `working` (back at it) or `done`.
    pub state: String,
    /// One line for the user: what you need, or what you finished.
    pub note: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PublishSavedArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// A .rbxl or .rbxlx file; defaults to the game's world file.
    pub file: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StatsSummaryArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MemorySearchArgs {
    /// Words to look for in titles, tags and text. Empty: the latest notes.
    #[serde(default)]
    pub query: String,
    /// Only notes of this game (slug or name). Omit to search every game: reuse is the point.
    pub game: Option<String>,
    /// system, module, asset-set, decision, lesson, update, index or note.
    pub kind: Option<String>,
    /// At most this many results (default 10).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MemoryReadArgs {
    /// Note title, or its path in the vault (`game-slug/Title`, `game-slug/modules/Name`).
    pub note: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MemoryRelatedArgs {
    /// Note title or path.
    pub note: String,
    /// How many links away (1 to 3, default 1).
    pub depth: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MemoryWriteArgs {
    /// Note title (or `game-slug/Title`). An existing note of the same game with this title is updated.
    pub note: String,
    /// Game slug; defaults to the game you were started for. `_shared` for notes about every game.
    pub game: Option<String>,
    /// system (how a feature works), module, asset-set, decision (what was chosen and why),
    /// lesson (a pitfall to avoid), update (what changed in a release) or note.
    pub kind: Option<String>,
    /// Markdown. Link other notes with [[Title]]; name script files and asset ids.
    pub body: String,
    /// Add `body` at the end of the note instead of replacing it.
    #[serde(default)]
    pub append: bool,
    pub tags: Option<Vec<String>>,
    /// Source files this note is about, relative to the game's code folder.
    pub files: Option<Vec<String>>,
    /// Asset ids (from assets_search) this note uses.
    pub assets: Option<Vec<i64>>,
}

/// The game this session works on, when RoVibe started it.
fn own_game() -> Option<String> {
    std::env::var("ROVIBE_GAME").ok().filter(|s| !s.is_empty())
}

/// The environment whose vault a memory call uses: the given game's, else this agent's game's, else the active one.
fn memory_env<'a>(
    ctx: &'a Ctx,
    game: Option<&str>,
) -> Result<&'a rovibe_core::config::Environment, String> {
    let g = game
        .filter(|g| *g != memory::SHARED)
        .map(str::to_string)
        .or_else(own_game);
    let env = match g {
        Some(g) => match games::get(&ctx.db, &g) {
            Ok(g) => Some(g.environment),
            Err(e) if game.is_some() => return Err(err(e)),
            Err(_) => None,
        },
        None => None,
    };
    memory::environment(&ctx.config, env.as_deref()).map_err(err)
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

    #[tool(
        description = "Search the asset library (sounds, music, voices, textures, images, models) before making anything new. \
Returns the best matches with their file, previews, duration, Roblox ids and `coverage` (share of your words found)."
    )]
    fn assets_search(&self, Parameters(a): Parameters<AssetsSearchArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let hits = assets::search(
            &ctx.db,
            &assets::Query {
                text: a.query.unwrap_or_default(),
                kind: a.kind,
                style: a.style,
                min_ms: a.min_ms,
                max_ms: a.max_ms,
                game: a.game,
                environment: None,
                limit: a.limit.unwrap_or(10).clamp(1, 50),
            },
        )
        .map_err(err)?;
        let rows: Vec<_> = hits
            .iter()
            .map(|h| {
                let x = &h.asset;
                serde_json::json!({
                    "id": x.id, "kind": x.kind, "name": x.name, "description": x.description,
                    "file": x.file_path, "previews": x.preview_paths, "duration_ms": x.duration_ms,
                    "style": x.style, "games": x.games,
                    "roblox_asset_ids": x.uploads.iter().map(|u| u.roblox_asset_id).collect::<Vec<_>>(),
                    "coverage": (h.coverage * 100.0).round() / 100.0,
                })
            })
            .collect();
        to_text(&rows)
    }

    #[tool(
        description = "Full record of one asset: file, previews, metadata, how it was made, games, Roblox uploads, and the memory notes that use it."
    )]
    fn assets_get(&self, Parameters(a): Parameters<AssetIdArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let asset = assets::get(&ctx.db, a.id).map_err(err)?;
        let mut v = serde_json::to_value(&asset).map_err(|e| e.to_string())?;
        v["memory_notes"] =
            serde_json::to_value(memory::notes_using_asset(&ctx.db, a.id).unwrap_or_default())
                .map_err(|e| e.to_string())?;
        to_text(&v)
    }

    #[tool(
        description = "Add a file you made to the asset library, with a name and a description others can search. \
If the same content is already there, you get the existing asset instead."
    )]
    fn assets_register(
        &self,
        Parameters(a): Parameters<AssetsRegisterArgs>,
    ) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let new = assets::NewAsset {
            kind: a.kind,
            name: Some(a.name),
            description: Some(a.description),
            keywords: a.keywords,
            style: a.style,
            license: a.license,
            origin_tool: a.origin_tool,
            origin_prompt: a.origin_prompt,
            origin_seed: a.origin_seed,
            recipe: a.recipe,
            game: a.game,
            ..Default::default()
        };
        let tx = ctx.db.unchecked_transaction().map_err(|e| e.to_string())?;
        let i = assets::import(&tx, &ctx.config, std::path::Path::new(&a.file), &new, now())
            .map_err(err)?;
        if let assets::Imported::Added { asset } = &i {
            journal::log(
                &tx,
                &holder().label,
                None,
                "assets.add",
                &serde_json::json!({"id": asset.id, "file": asset.file_path}),
            )
            .map_err(err)?;
        }
        tx.commit().map_err(|e| e.to_string())?;
        to_text(&i)
    }

    #[tool(description = "Record that an asset is used by a game.")]
    fn assets_link_to_game(
        &self,
        Parameters(a): Parameters<AssetsLinkArgs>,
    ) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        assets::link_game(&ctx.db, a.id, &a.game).map_err(err)?;
        to_text(&assets::get(&ctx.db, a.id).map_err(err)?)
    }

    #[tool(
        description = "Record the Roblox asset id of an asset you uploaded, so nobody uploads it again. \
Uploading an asset is not publishing a game."
    )]
    fn assets_mark_uploaded(
        &self,
        Parameters(a): Parameters<AssetsUploadedArgs>,
    ) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        assets::mark_uploaded(
            &ctx.db,
            a.id,
            Some(&a.game),
            None,
            a.roblox_asset_id,
            a.permission.as_deref().unwrap_or("unknown"),
            Some(now()),
        )
        .map_err(err)?;
        journal::log(
            &ctx.db,
            &holder().label,
            None,
            "assets.uploaded",
            &serde_json::json!({"id": a.id, "roblox_asset_id": a.roblox_asset_id, "game": a.game}),
        )
        .map_err(err)?;
        to_text(&assets::get(&ctx.db, a.id).map_err(err)?)
    }

    #[tool(
        description = "When a generation tool refused because similar assets exist and none fits, explain why here: \
you get a ticket that lets your next call of that tool through (one call, valid a few minutes). The justification is shown to the user."
    )]
    fn assets_override(
        &self,
        Parameters(a): Parameters<AssetsOverrideArgs>,
    ) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let h = holder();
        let t = assets::create_override(
            &ctx.db,
            &ctx.config,
            a.tool.as_deref(),
            Some(&a.query),
            &a.justification,
            h.label.strip_prefix("agent:"),
            now(),
        )
        .map_err(err)?;
        journal::log(
            &ctx.db,
            &h.label,
            None,
            "assets.override",
            &serde_json::json!(t),
        )
        .map_err(err)?;
        to_text(&t)
    }

    #[tool(
        description = "Tell the user what state you are in, shown next to your name in RoVibe's sidebar: \
`waiting` with a note when you need them (a decision, a login, a file only they have), `blocked` when something \
outside your control stops you, `done` with a one-line summary, `working` when you resume. Only for agents started by RoVibe."
    )]
    fn agent_status(&self, Parameters(a): Parameters<AgentStatusArgs>) -> Result<String, String> {
        let id: i64 = std::env::var("ROVIBE_AGENT_ID")
            .ok()
            .and_then(|s| s.parse().ok())
            .ok_or(
                "this session was not started by RoVibe (no ROVIBE_AGENT_ID): nothing to update",
            )?;
        if !["working", "waiting", "blocked", "done"].contains(&a.state.as_str()) {
            return Err(format!(
                "state « {} » is not one of working, waiting, blocked, done",
                a.state
            ));
        }
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let waiting = matches!(a.state.as_str(), "waiting" | "blocked");
        let note = a.note.as_deref().and_then(rovibe_core::agents::summary);
        let c = rovibe_core::agents::Change {
            state: Some(a.state.clone()),
            waiting_for: Some(if waiting { note.clone() } else { None }),
            last_message: (!waiting && note.is_some()).then(|| note.clone()),
            ..Default::default()
        };
        let before = rovibe_core::agents::get(&ctx.db, id).map_err(err)?;
        let after = rovibe_core::agents::update(&ctx.db, id, &c, now())
            .map_err(err)?
            .unwrap_or(before.clone());
        if waiting && before.state != after.state && ctx.config.agents.notify {
            let title = match &after.game {
                Some(g) => format!("{} · {g}", after.name),
                None => after.name.clone(),
            };
            rovibe_core::agents::desktop_notify(
                &title,
                after.waiting_for.as_deref().unwrap_or("needs you"),
            );
        }
        to_text(&after)
    }

    #[tool(
        description = "Search the game memory: notes on systems, script modules, asset sets, decisions, lessons and \
updates, across every game unless you give one. Do this before building a system: another game may already have it. \
Results give the note path, kind, game and a snippet; read a note with memory_read."
    )]
    fn memory_search(&self, Parameters(a): Parameters<MemorySearchArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, a.game.as_deref())?;
        let game = match a.game.as_deref() {
            Some(g) if g != memory::SHARED => Some(games::get(&ctx.db, g).map_err(err)?.slug),
            other => other.map(str::to_string),
        };
        let hits = memory::search(
            &ctx.db,
            env,
            &memory::Query {
                text: a.query,
                game,
                kind: a.kind,
                limit: a.limit.unwrap_or(10).clamp(1, 50),
            },
        )
        .map_err(err)?;
        to_text(&hits)
    }

    #[tool(
        description = "Read one memory note: its Markdown text, game, kind, tags, files, the notes it links to, the notes \
linking to it (backlinks) and the assets it uses."
    )]
    fn memory_read(&self, Parameters(a): Parameters<MemoryReadArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, None)?;
        to_text(&memory::read(&ctx.db, &ctx.config, env, &a.note).map_err(err)?)
    }

    #[tool(
        description = "Notes around one note: what it links to and what links to it, up to `depth` links away. \
Use it to see which modules a module depends on, or what uses a system."
    )]
    fn memory_related(
        &self,
        Parameters(a): Parameters<MemoryRelatedArgs>,
    ) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, None)?;
        let g = memory::related(&ctx.db, env, &a.note, a.depth.unwrap_or(1).clamp(1, 3), 60)
            .map_err(err)?;
        to_text(&g)
    }

    #[tool(
        description = "Create or update a memory note (Markdown, readable in Obsidian by the user). Record what you \
built, where (files, [[links]] to module notes) and why; a decision with its reason; a lesson when something went \
wrong. Keep notes short and factual. Notes generated by the module scan keep your text below their scan block."
    )]
    fn memory_write(&self, Parameters(a): Parameters<MemoryWriteArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, a.game.as_deref())?.clone();
        let shared = a.game.as_deref() == Some(memory::SHARED);
        let game = match (shared, a.game.or_else(own_game)) {
            (true, _) | (_, None) => None,
            (false, Some(g)) => Some(games::get(&ctx.db, &g).map_err(err)?.slug),
        };
        let note = if shared && !a.note.contains('/') {
            format!("{}/{}", memory::SHARED, a.note)
        } else {
            a.note
        };
        let author = holder().label;
        let w = memory::write(
            &ctx.db,
            &ctx.config,
            &env,
            &memory::WriteNote {
                note,
                game,
                kind: a.kind,
                body: a.body,
                append: a.append,
                tags: a.tags,
                files: a.files,
                assets: a.assets,
                author: author.clone(),
            },
        )
        .map_err(err)?;
        let _ = journal::log(
            &ctx.db,
            &author,
            None,
            "memory.write",
            &serde_json::json!({ "note": w.path, "created": w.created }),
        );
        to_text(&w)
    }

    #[tool(
        description = "Upload the game's world file (or `file`) to Roblox as a new SAVED version of its place: it \
is stored on Roblox and can be opened in Studio, but players never get it. Only the user can publish to players, \
from RoVibe. Save in Studio first (lock_release saves the world). Needs the user's `agent-save` key. Returns the \
version number."
    )]
    async fn publish_saved(
        &self,
        Parameters(a): Parameters<PublishSavedArgs>,
    ) -> Result<String, String> {
        let (paths, cfg, g) = {
            let ctx = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            let game = a
                .game
                .or_else(own_game)
                .ok_or("give a game (slug): this session was not started for one")?;
            let g = games::get(&ctx.db, &game).map_err(err)?;
            (ctx.paths.clone(), ctx.config.clone(), g)
        };
        let file = a.file.map(|f| rovibe_core::util::expand_tilde(&f));
        let g2 = g.clone();
        let r = tokio::task::spawn_blocking(move || {
            rovibe_core::places::publish_saved(&paths, &cfg, &g2, file.as_deref())
        })
        .await
        .map_err(|e| e.to_string())?;
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        match r {
            Ok(u) => {
                let _ = journal::log(
                    &ctx.db,
                    &holder().label,
                    Some(g.id),
                    "place.saved",
                    &serde_json::to_value(&u).unwrap_or_default(),
                );
                to_text(&u)
            }
            Err(e) => {
                let _ = journal::log(
                    &ctx.db,
                    &holder().label,
                    Some(g.id),
                    "place.saved_failed",
                    &serde_json::json!({ "error": format!("{e:#}") }),
                );
                Err(err(e))
            }
        }
    }

    #[tool(
        description = "The game's Roblox analytics in about ten lines: daily players, retention D1/D7, playtime, \
session length, Home bounce and play-through, revenue (7-day averages and their change), the game's own events, and \
the latest annotations (publishes, updates). Read it before and after changing gameplay; numbers arrive a day late."
    )]
    fn stats_summary(&self, Parameters(a): Parameters<StatsSummaryArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let game = a
            .game
            .or_else(own_game)
            .ok_or("give a game (slug): this session was not started for one")?;
        let g = games::get(&ctx.db, &game).map_err(err)?;
        rovibe_core::stats::summary(&ctx.db, &ctx.config, &g, &rovibe_core::stats::day_of(now()))
            .map_err(err)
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

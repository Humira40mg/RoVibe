//! `rovibe mcp`: the MCP server agents talk to (stdio): game registry, Studio/GPU locks and
//! `studio_switch`, the asset library, agent status, the game memory and stats (plan §9).
//!
//! The owner of every lock taken here is this `rovibe mcp` process, which lives exactly as long as the
//! agent's session: when the session ends, its locks are freed.
//!
//! Every tool here is reachable by an agent. Nothing in this crate may publish a place to players
//! (plan §8): `publish_saved` uploads versions players never see (`rovibe_core::places::Saved`).

pub mod filming;
pub mod fuzz;
pub mod gateway;
pub mod ops;
pub mod orchestrator;
pub mod playtest;
pub mod plugin_tools;
pub mod studio_checks;
pub mod studio_client;
pub mod video_tools;
pub mod visuals;

use std::sync::{Arc, Mutex};

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerConfig};
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use rovibe_core::locks::{self, Holder, Resource};
use rovibe_core::procs::ProcId;
use rovibe_core::util::now;
use rovibe_core::{Ctx, agents, assets, games, journal, memory, team, teamtalk};
use serde::Deserialize;

pub const INSTRUCTIONS: &str = "RoVibe: the user's Roblox control room. Use it to look up the games you work on \
(repository, universe/place ids, folders). Roblox Studio and the GPU are shared by several agents: take the \
`studio` lock (lock_acquire) before any Studio MCP call and open your game with studio_switch, which returns the \
studio_id to use; take the `gpu` lock before GPU-heavy generation. Renew a lock you still need (lock_renew) and \
release it as soon as you are done (lock_release): locks expire, and Studio is saved and closed when the studio \
lock expires; the studio lock is also released after a few minutes without a Studio call (Studio stays open), so \
check you still hold it (lock_status) before going back to Studio after other work. Studio tool calls are refused \
while you do not hold the studio lock: take it again (lock_acquire, then studio_switch) and check what changed in \
the place meanwhile. Save the place before a play test (a test that freezes Studio loses unsaved work). A game's \
code lives in its code folder (Rojo project): change scripts there, not only inside Studio, since uploads rebuild \
the scripts from the code folder. The game's WORLD FILE is the only source of its place: build, import, move \
and delete things in Studio on the world (studio_switch target world), never on the cloud place. Every upload \
rebuilds the place on Roblox from the world file plus the code folder, so work that exists only in the cloud place \
is erased; RoVibe refuses uploads while such work exists (cloud_check shows it). Open the cloud place only to \
upload assets (Studio grants Open Cloud permissions there) or to test, then switch to the world and insert the \
assets there. When RoVibe opens the world, it puts the code folder's scripts into it first. Before making any sound, music, voice, texture or model, search the asset library (assets_search, by words \
and meaning): take what fits (assets_use); what your tools make is added for you, then describe it (assets_describe, \
with one of the game's styles from assets_styles); upload in the name of the owner of the game's place (game_show: `owner`, often a group), never of \
the account you work from; record Roblox ids after uploads (assets_mark_uploaded). Each game has a memory (Markdown notes on its systems, modules, decisions and lessons): \
search it (memory_search) before building a system, since another game may already have one to reuse, and when you \
finish something worth knowing, record what you built, where and why (memory_write; pass `replaces` when a fact \
changed). Past sessions can be searched word for word (memory_recall). An employee of the user's team keeps a \
playbook of lessons: add what the user teaches you with carnet_add (carnet_edit, carnet_remove, carnet_vote), and \
can write to colleagues, on a break or not (team_list, team_message). Game analytics: live_summary (real time; Roblox's own analytics are on the Creator Hub); \
log new events through the game's RoVibe Stats module (rovibe-stats skill). Players' feedback (the Feedback module): \
feedback_list, feedback_triage, feedback_reply. When RoVibe started you as an \
agent, report with agent_status when you need the user. To put your work on Roblox, publish_saved uploads a \
Saved version of the game's world (players do not get it); it needs the studio lock (RoVibe saves the world in \
Studio first) and is refused while another agent of the game is working or while the cloud place holds work the \
world lacks. You can never publish to players: tell the user it is ready and they publish from RoVibe. 3D: RoVibe runs a headless Blender you can drive \
(blender_run, blender_import, blender_export) and SEE (blender_render returns images; blender_view_asset shows \
any 3D model of the asset library; blender_show puts images you made, such as VFX textures, on the same page). You cannot see a 3D file by reading it: to look at a model, view it through \
RoVibe's Blender (the user sees the same renders on RoVibe's Blender page), instead of guessing from names or numbers. When the user \
added an `agent-cloud` key, cloud_luau_run tests server code \
on the real place in the cloud, cloud_overview shows the game's Roblox page (texts, thumbnails, events, shop, \
badges), cloud_event_*, cloud_thumbnail*, cloud_home_thumbnails* and cloud_icon_set change its events and images, and \
cloud_api_find then cloud_api_read/cloud_api_change reach the rest of Open Cloud (texts, passes, products, \
translations, news, experiments, server logs…): read the roblox-cloud skill first.";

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
pub struct CloudCheckArgs {
    /// The game (slug, id or name); default: the game this session was started for.
    pub game: Option<String>,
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
pub struct CodeCheckArgs {
    /// The game (slug, id or name; default: yours).
    pub game: Option<String>,
    /// Files to check (relative to the code folder, or absolute); default: the whole project.
    pub files: Option<Vec<String>>,
    /// Which checks: types, lint, format, build (default: all four).
    pub checks: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GameMapArgs {
    /// The game (slug, id or name; default: yours).
    pub game: Option<String>,
    /// One section: scripts, remotes, data, tags, attributes, problems. Default: the one-page summary.
    pub section: Option<String>,
    /// Only entries whose name or file contains this (a remote, a module, a tag…).
    pub filter: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PlaceLintArgs {
    /// The game (slug, id or name; default: yours).
    pub game: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RobloxApiArgs {
    /// A class (`Humanoid`), a member (`Humanoid.MoveTo`, `Humanoid:MoveTo`), an enum (`Enum.Material`,
    /// `Enum.Material.Wood`) or a member name alone (`GetTagged`).
    pub query: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioErrorsArgs {
    /// Everything in the Output, not only what came since your last call.
    pub all: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioTestArgs {
    /// A scenario file of the code folder (`tests/buy.scenario.luau`, or just `buy`). It runs on the
    /// server during the play test; it may wait (task.wait), and `return { ok = false, message = "…" }`
    /// or raise an error to fail.
    pub scenario: Option<String>,
    /// A scenario given as Luau code instead of a file.
    pub code: Option<String>,
    /// Without a scenario: how long to play, in seconds (default 10, max 120).
    pub seconds: Option<u64>,
    /// Take a screenshot during the play test (default true).
    pub capture: Option<bool>,
    /// Put the code folder's scripts into the open place first (default true; never in the cloud place).
    pub sync_code: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioViewsArgs {
    /// list, save (the current Studio camera, or position + look_at), remove, capture.
    pub action: String,
    /// The view to save or remove.
    pub name: Option<String>,
    /// Views to capture (default: all of the game's views, at most 8).
    pub names: Option<Vec<String>>,
    /// Camera position [x, y, z] to save instead of the current camera.
    pub position: Option<[f64; 3]>,
    /// Point the camera looks at [x, y, z].
    pub look_at: Option<[f64; 3]>,
    /// capture: write the names of the biggest things each view sees on its picture (default false).
    pub labels: Option<bool>,
    /// capture: show each view beside its previous capture, "before" on the left (default true).
    pub compare: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioFilmArgs {
    /// How many frames (default 8, 3 to 12).
    pub frames: Option<u32>,
    /// Time between two frames in milliseconds (default 500, 100 to 5000). Studio takes a little time per
    /// screenshot, so the real times are written under each frame.
    pub every_ms: Option<u64>,
    /// Start a play test and film it (default true). false films the Edit view as it is (or a play test
    /// you already started).
    pub play: Option<bool>,
    /// Luau to run once filming starts, on the server during a play test (Edit otherwise), beside the
    /// camera: what you want to see happen (open a door, fire the effect, spawn the wave…). It may wait.
    pub code: Option<String>,
    /// Seconds to wait after the play test starts before the first frame (default 0, max 30).
    pub warmup: Option<u64>,
    /// Put the code folder's scripts into the open place first (default true; never in the cloud place).
    pub sync_code: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioAnglesArgs {
    /// What to look at, as a path from the game (Workspace.Boat, Workspace.Map.Shop). Default: what is
    /// selected in Studio.
    pub target: Option<String>,
    /// Which angles (default all four): front, side, top, three-quarter.
    pub angles: Option<Vec<String>>,
    /// Write the names of the target's biggest parts on the pictures (default true).
    pub labels: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioPerfArgs {
    /// How long to measure, in seconds (default 20, 5 to 60).
    pub seconds: Option<u64>,
    /// Put the code folder's scripts into the open place first (default true; never in the cloud place).
    pub sync_code: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioUiCheckArgs {
    /// Seconds to wait after the player spawns, for menus that open late (default 2, max 30).
    pub wait: Option<u64>,
    /// Put the code folder's scripts into the open place first (default true; never in the cloud place).
    pub sync_code: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioFuzzArgs {
    /// Only remotes whose path contains one of these words (default: all, at most 40).
    pub only: Option<Vec<String>>,
    /// Put the code folder's scripts into the open place first (default true; never in the cloud place).
    pub sync_code: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioMultiplayerArgs {
    /// Players (Studio clients), 1 to 8 (default 2).
    pub players: Option<u32>,
    /// A scenario file of the code folder's tests/ (e.g. "spawns" for tests/spawns.scenario.luau).
    pub scenario: Option<String>,
    /// Or inline scenario code. Runs on the server once every player has a character; fails by raising
    /// an error or returning { ok = false, message = "…" }.
    pub code: Option<String>,
    /// Seconds before the test is ended as failed (default 60, max 600).
    pub timeout: Option<u64>,
    /// Put the code folder's scripts into the open place first (default true; never in the cloud place).
    pub sync_code: Option<bool>,
    /// What the test checks and why it needs several players: one short sentence shown to the user, who
    /// allows or refuses the test, in the user's language.
    pub why: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct StudioWorldDiffArgs {
    /// snapshot (remember the world now) or diff (what changed since the snapshot).
    pub action: String,
    /// Snapshot name (default: the game's slug).
    pub name: Option<String>,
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
    /// Also assets someone rejected (left out by default).
    pub include_rejected: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetIdArgs {
    pub id: i64,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsUseArgs {
    pub id: i64,
    /// Game it is for (default: the game you work on).
    pub game: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsDescribeArgs {
    pub id: i64,
    /// One concrete sentence on what it looks or sounds like and what it is for.
    pub description: Option<String>,
    /// Short readable name (2 to 5 words).
    pub name: Option<String>,
    /// Comma-separated search words (your language and English).
    pub keywords: Option<String>,
    /// Visual or sound style: one of the game's styles (assets_styles), or a new short one.
    pub style: Option<String>,
    /// Sounds and music: feeling, 1 to 3 words ("epic, tense").
    pub mood: Option<String>,
    /// kept, review (needs another look) or rejected (bad result: never offered again).
    pub verdict: Option<String>,
    /// The asset this one is a new version of.
    pub variant_of: Option<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct AssetsStylesArgs {
    /// Only the styles of this game's assets (default: every game).
    pub game: Option<String>,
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
pub struct BlenderRunArgs {
    /// Python run in your own scene of RoVibe's Blender: `bpy`, `scene` (your scene), `Vector` and `math` are
    /// defined; operators act on your scene. Print what you want back, or set `result`.
    pub code: String,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
pub struct BlenderCheckArgs {
    /// Triangle budget of the whole model (e.g. 2000 for a small prop, 10000 for a building).
    pub max_tris: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema, Default)]
pub struct BlenderRenderArgs {
    /// Views: iso (default), front, back, right, left, top, iso_back, or camera (the scene's own camera).
    pub views: Option<Vec<String>>,
    /// Image size in pixels (square; default from the config, 640).
    pub size: Option<u32>,
    /// eevee (default), workbench (fast, flat colours) or cycles (slow).
    pub engine: Option<String>,
    /// Exact camera direction instead of a named view: azimuth in degrees (0 = from +X, 90 = from +Y)…
    pub yaw: Option<f64>,
    /// …and elevation in degrees (0 = level, 90 = from above).
    pub pitch: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BlenderShowArgs {
    /// Absolute paths of the images to show (PNG, JPEG, WebP, BMP, TGA).
    pub files: Vec<String>,
    /// A short name for them on the page (default: each file's name).
    pub label: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BlenderImportArgs {
    /// A model file (.fbx, .obj, .glb, .gltf, .stl, .dae, .usd, .blend)…
    pub file: Option<String>,
    /// …or a library asset id (assets_search) to bring into your scene.
    pub asset_id: Option<i64>,
    /// Empty your scene first.
    pub clear: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BlenderExportArgs {
    /// Absolute path of the file to write: .glb, .gltf, .fbx, .obj or .blend (your scene only).
    pub file: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BlenderViewAssetArgs {
    /// Library asset id (from assets_search) of a 3D model.
    pub asset_id: i64,
    /// Views (default iso and front): iso, front, back, right, left, top, iso_back.
    pub views: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudGameArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudLuauArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// Luau code to run (no need to wrap it in a function); what it returns comes back as `results`.
    pub script: String,
    /// Place version to run on (e.g. the one publish_saved returned); default: the place as Roblox has it.
    pub place_version: Option<i64>,
    /// Seconds before Roblox stops the script (1 to 300, default 60).
    pub timeout_seconds: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudEventsListArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// Also list events that have ended (default: only current and upcoming ones).
    pub include_past: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudEventArgs {
    /// Game slug; defaults to the game you were started for (ignored when changing an event).
    pub game: Option<String>,
    /// The event to change (from cloud_events_list); leave out to create one.
    pub event_id: Option<String>,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub description: Option<String>,
    /// RFC 3339 time, e.g. 2026-12-24T18:00:00Z.
    pub start_time: Option<String>,
    /// RFC 3339 time, after start_time.
    pub end_time: Option<String>,
    /// `private` (default for a new event) or `public`.
    pub visibility: Option<String>,
    /// Up to a few of: contentUpdate, locationUpdate, systemUpdate, activity, newContent, itemDrop, newSeason,
    /// newLocation, newMap, moreLevels, newFeature, earlyAccess, expansion, challenge, quest, festival.
    pub categories: Option<Vec<String>>,
    pub tagline: Option<String>,
    /// Place players join (default: the experience's root place).
    pub place_id: Option<i64>,
    /// Images of the event, first one first: absolute paths of .png or .jpg files (16:9), or image asset ids.
    pub images: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudEventIdArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    pub event_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudThumbnailAddArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// Absolute path of a .png or .jpg image (16:9, e.g. 1920x1080).
    pub file: String,
    /// Short description for players who cannot see it.
    pub alt_text: Option<String>,
    /// 0 = first thumbnail; default: last.
    pub position: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudThumbnailsSetArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// Image asset ids (or `assets/<id>`) in the order wanted; thumbnails left out are removed from the page.
    pub assets: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudIconArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// A square .png or .jpg image (e.g. 512x512) to upload as the icon.
    pub file: Option<String>,
    /// Or an image asset id already on Roblox.
    pub asset: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudHomeArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// Images to upload and show: absolute paths, 16:9, 1920x1080 at most, under 3 MB.
    pub files: Option<Vec<String>>,
    /// Home page thumbnail ids to keep active (from cloud_home_thumbnails); default: those active now.
    pub keep: Option<Vec<String>>,
    /// Start a new test, statistics from zero (default: the running test goes on).
    pub new_test: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudApiFindArgs {
    /// What you want to do, in English: "create game pass", "translate description", "server logs".
    pub query: Option<String>,
    /// Only this group (leave everything out to list the groups).
    pub group: Option<String>,
    /// The full description of one operation: its id, or "METHOD /path".
    pub operation: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloudApiArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// Operation id from cloud_api_find.
    pub operation: String,
    /// Path and query parameters by name. The game's own ids are filled in.
    pub params: Option<std::collections::BTreeMap<String, serde_json::Value>>,
    /// The body, as cloud_api_find describes it.
    pub body: Option<serde_json::Value>,
    /// File fields of a form: field name to absolute path (pictures, sounds, videos, models).
    pub files: Option<std::collections::BTreeMap<String, String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LiveErrorsArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// The last N hours (default 24, at most 720).
    pub hours: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LiveSummaryArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// The last N days (today included, e.g. 7) instead of today: totals, per-player numbers graded for
    /// Roblox's recommendations, and one line per day. Use it to analyse trends.
    pub days: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FeedbackListArgs {
    /// Game slug; defaults to the game you were started for.
    pub game: Option<String>,
    /// untriaged (no summary yet), open (new or read: not answered), new, read, replied, ignored,
    /// drafts or all. Default: open.
    pub status: Option<String>,
    /// bug, suggestion, praise or other.
    pub kind: Option<String>,
    /// At most this many, newest first (default 50).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FeedbackTriageArgs {
    /// The feedback's id (from feedback_list).
    pub id: i64,
    /// One neutral sentence on what the player reports or wants, in the developer's language, without
    /// the player's insults or harsh words: the developer reads this instead of the feedback.
    pub summary: Option<String>,
    /// A short topic: « boats », « shop », « lag »…
    pub category: Option<String>,
    /// 1 (urgent: a bug that blocks play, or a request many make), 2, 3 (low).
    pub priority: Option<i64>,
    /// What to do about it.
    pub note: Option<String>,
    /// « ignored » for spam, insults or nothing to act on; « read » otherwise (the default).
    pub status: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FeedbackReplyArgs {
    /// The feedback's id.
    pub id: i64,
    /// The reply the player sees, in their language, at most 500 characters.
    pub text: String,
    /// A reward the game declared (feedback_list shows them), or nothing.
    pub reward: Option<String>,
    /// How much of it (default 1, at most the game's max).
    pub amount: Option<f64>,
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
    /// Also notes a newer note replaced (outdated facts, kept for history).
    #[serde(default)]
    pub include_outdated: bool,
    /// Only the notes of one employee's own folder (their notes, index and reports); `me` for yours.
    pub employee: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct MemoryRecallArgs {
    /// Words to look for in past sessions.
    pub query: String,
    /// Only this employee's sessions (their folder name; `_commun`: agents without one).
    pub employee: Option<String>,
    /// Only sessions about this game (slug).
    pub game: Option<String>,
    /// At most this many passages (default 8).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CarnetAddArgs {
    /// One short rule, in the user's language (e.g. "Always test in Studio before saying it is done").
    pub text: String,
    /// Where it comes from (default: this session).
    pub source: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CarnetEditArgs {
    /// The bullet's id (`c3`).
    pub id: String,
    /// Its new text.
    pub text: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CarnetIdArgs {
    /// The bullet's id (`c3`).
    pub id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CarnetVoteArgs {
    /// The bullet's id (`c3`).
    pub id: String,
    /// true: following it helped; false: it misled you.
    pub useful: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct TeamMessageArgs {
    /// The colleague (slug or name, see team_list). Leave out with `answer_to`.
    pub to: Option<String>,
    /// Self-contained: they do not see your conversation. Name the files, ids and what you need back.
    pub message: String,
    /// The number of the question you answer.
    pub answer_to: Option<i64>,
    /// false: just tell them, no answer comes back. Default true.
    pub expect_answer: Option<bool>,
    /// How long this call waits for the answer (default 10, at most 30; 0: go on at once). An answer
    /// that comes later reaches you by itself.
    pub wait_minutes: Option<u64>,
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
    /// A note this one replaces, when a fact changed (title or path): the old one is kept, marked
    /// outdated, and no longer comes up in searches.
    pub replaces: Option<String>,
}

/// The employee this session works as, when RoVibe started it as one.
fn own_employee() -> Result<String, String> {
    std::env::var("ROVIBE_EMPLOYEE")
        .ok()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "you are not one of the user's employees: there is no playbook to change (record game facts with \
             memory_write)"
                .to_string()
        })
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

/// The game a video tool works on: the given one, else this agent's.
fn video_game(ctx: &Ctx, game: Option<&str>) -> anyhow::Result<games::Game> {
    let g = game
        .map(str::to_string)
        .or_else(own_game)
        .ok_or_else(|| anyhow::anyhow!("say which game"))?;
    games::get(&ctx.db, &g)
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct VideoShootArgs {
    /// Which video (its folder name); default: the newest of the game.
    pub video: Option<String>,
    /// Short name of the take (`boss-explodes`).
    pub name: String,
    /// What it shows, in one line.
    pub about: Option<String>,
    /// Default 10, at most 90.
    pub seconds: Option<f64>,
    /// Luau run on the server when the recording starts (it may wait).
    pub code: Option<String>,
    /// Luau run on the player's client when the recording starts (move the character, use a tool).
    pub client_code: Option<String>,
    pub camera: Option<filming::Camera>,
    /// Show the game's own interface (default false; Roblox's is always hidden).
    pub interface: Option<bool>,
    /// The user plays while you record: they get a notification 5 seconds before. Ask them first.
    pub you_play: Option<bool>,
    /// Seconds of play before the recording (default 2, at most 60).
    pub warmup: Option<u64>,
    /// Words in the path of sounds that are music and were still heard.
    pub mute: Option<Vec<String>>,
    /// Words in the path of sounds silenced by mistake.
    pub keep: Option<Vec<String>>,
    pub sync_code: Option<bool>,
}

/// A colleague who has stood before a question to the user for this long is not waited for any more.
const STUCK_S: i64 = 60;

/// Takes back "I am waiting" when the call ends, however it ends (answered, timed out, cancelled).
struct Waiter {
    ctx: Arc<Mutex<Ctx>>,
    id: i64,
}

impl Drop for Waiter {
    fn drop(&mut self) {
        if let Ok(c) = self.ctx.lock() {
            let _ = teamtalk::set_waiting(&c.db, self.id, false);
        }
    }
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

/// How this session appears in the journal.
pub(crate) fn agent_label() -> String {
    holder().label
}

/// Text first, then the images (so the model sees them).
fn with_images(text: String, images: &[(Vec<u8>, String)]) -> rmcp::model::CallToolResult {
    use base64::Engine;
    let mut content = vec![rmcp::model::ContentBlock::text(text)];
    for (bytes, mime) in images {
        content.push(rmcp::model::ContentBlock::image(
            base64::engine::general_purpose::STANDARD.encode(bytes),
            mime.as_str(),
        ));
    }
    rmcp::model::CallToolResult::success(content)
}

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

/// A tool's answer as compact JSON, without the fields that are null. Every answer stays in the
/// conversation and is sent again with each later call: indentation and empty fields cost tokens on every
/// turn (often a quarter of the answer), and models read compact JSON just as well.
pub(crate) fn to_text<T: serde::Serialize>(v: &T) -> Result<String, String> {
    let mut v = serde_json::to_value(v).map_err(|e| e.to_string())?;
    drop_nulls(&mut v);
    serde_json::to_string(&v).map_err(|e| e.to_string())
}

pub(crate) fn drop_nulls(v: &mut serde_json::Value) {
    match v {
        serde_json::Value::Object(m) => {
            m.retain(|_, x| !x.is_null());
            m.values_mut().for_each(drop_nulls);
        }
        serde_json::Value::Array(a) => a.iter_mut().for_each(drop_nulls),
        _ => {}
    }
}

fn event_input(a: &CloudEventArgs) -> rovibe_core::cloud::EventInput {
    rovibe_core::cloud::EventInput {
        title: a.title.clone(),
        subtitle: a.subtitle.clone(),
        description: a.description.clone(),
        start_time: a.start_time.clone(),
        end_time: a.end_time.clone(),
        visibility: a.visibility.clone(),
        categories: a.categories.clone(),
        tagline: a.tagline.clone(),
        place_id: a.place_id,
        // Files among them are uploaded first (`event_images`).
        images: None,
    }
}

/// This agent's scene in RoVibe's Blender.
fn blender_scene_name() -> String {
    std::env::var("ROVIBE_AGENT")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "shared".into())
}

/// Renders as MCP content: a line per image, then the images themselves (so the model sees them).
fn render_result(
    renders: &[rovibe_core::blender::Render],
) -> Result<rmcp::model::CallToolResult, String> {
    use base64::Engine;
    let mut content = vec![rmcp::model::ContentBlock::text(
        renders
            .iter()
            .map(|r| format!("{} view, {}: {}", r.view, r.engine, r.file.display()))
            .collect::<Vec<_>>()
            .join("\n"),
    )];
    for r in renders {
        let bytes = std::fs::read(&r.file).map_err(|e| format!("{}: {e}", r.file.display()))?;
        content.push(rmcp::model::ContentBlock::image(
            base64::engine::general_purpose::STANDARD.encode(bytes),
            "image/png",
        ));
    }
    Ok(rmcp::model::CallToolResult::success(content))
}

/// What an Open Cloud call needs: the key, the game and its ids.
struct CloudCall {
    api: rovibe_core::cloud::Api,
    game: games::Game,
    universe: i64,
    place: i64,
}

impl RovibeServer {
    fn cfg_paths(&self) -> Result<(rovibe_core::Config, rovibe_core::Paths), String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        Ok((ctx.config.clone(), ctx.paths.clone()))
    }

    fn asset_file(&self, id: i64) -> Result<std::path::PathBuf, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        rovibe_core::blender::model_file(&ctx.db, id).map_err(err)
    }

    fn cloud(&self, game: Option<String>) -> Result<CloudCall, String> {
        let (paths, g) = {
            let ctx = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            rovibe_core::team::check_right(&ctx.config, "cloud")?;
            let game = game
                .or_else(own_game)
                .ok_or("give a game (slug): this session was not started for one")?;
            (ctx.paths.clone(), games::get(&ctx.db, &game).map_err(err)?)
        };
        let key = rovibe_core::cloud::key(&paths).map_err(err)?;
        let (universe, place) = rovibe_core::cloud::ids(&g).map_err(err)?;
        Ok(CloudCall {
            api: rovibe_core::cloud::Api::new(key),
            game: g,
            universe,
            place,
        })
    }

    async fn cloud_api(&self, a: CloudApiArgs, change: bool) -> Result<String, String> {
        use rovibe_core::cloudapi;
        let c = self.cloud(a.game)?;
        let (_, paths) = self.cfg_paths()?;
        let input = cloudapi::Input {
            params: a.params.unwrap_or_default().into_iter().collect(),
            body: a.body,
            files: a
                .files
                .unwrap_or_default()
                .into_iter()
                .map(|(k, f)| (k, rovibe_core::util::expand_tilde(&f)))
                .collect(),
        };
        let gid = c.game.id;
        let sent =
            serde_json::json!({ "params": input.params, "body": input.body, "files": input.files });
        let (op, v) = blocking(move || {
            let ops = cloudapi::catalogue(&paths)?;
            let op = cloudapi::get(&ops, &a.operation)?;
            let target = cloudapi::Target {
                universe: c.universe,
                place: c.place,
            };
            let owner = || rovibe_core::cloud::owner(c.universe);
            let v = cloudapi::call(&c.api, op, &target, &owner, &input, change)?;
            Ok((op.clone(), v))
        })
        .await?;
        if cloudapi::level(&op).0 == cloudapi::Level::Change {
            self.journal_cloud(
                Some(gid),
                "cloud.api",
                serde_json::json!({
                    "operation": op.id, "call": format!("{} {}", op.method, op.path), "sent": sent,
                }),
            );
        }
        Ok(cloudapi::answer_text(&v))
    }

    /// Writes an Open Cloud change to the journal.
    fn journal_cloud(&self, game: Option<i64>, action: &str, detail: serde_json::Value) {
        if let Ok(ctx) = self.ctx.lock() {
            let _ = journal::log(&ctx.db, &holder().label, game, action, &detail);
        }
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

#[tool_router]
impl RovibeServer {
    pub fn new(ctx: Ctx) -> Self {
        let mut tool_router = Self::tool_router();
        // The video tools are the video editor's: every tool listed costs each session tokens.
        if let Ok(me) = own_employee() {
            let editor = memory_env(&ctx, None)
                .ok()
                .and_then(|e| team::get(e, &me).ok())
                .is_some_and(|e| team::is_video_editor(e.profile.specialty.as_deref()));
            if !editor {
                for t in [
                    "video_project",
                    "video_music",
                    "video_shoot",
                    "video_montage",
                ] {
                    tool_router.remove_route(t);
                }
            }
        }
        RovibeServer {
            ctx: Arc::new(Mutex::new(ctx)),
            tool_router,
        }
    }

    #[tool(
        description = "Presentation videos of a game: start one (title), see the newest one or another (its music with \
tempo and bars, its takes with their strongest moments, its latest version), or add a file the user recorded as a \
take (import). Read the roblox-video book first."
    )]
    async fn video_project(
        &self,
        Parameters(a): Parameters<video_tools::ProjectArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let ctx = self.ctx.clone();
        let (text, sheet) = blocking(move || {
            let c = ctx
                .lock()
                .map_err(|_| anyhow::anyhow!("internal lock poisoned"))?;
            let g = video_game(&c, a.game.as_deref())?;
            video_tools::project(&c, &g, &a)
        })
        .await?;
        Ok(with_images(text, sheet.as_slice()))
    }

    #[tool(
        description = "The game's musics, to propose two or three to the user; then set the one THEY chose (choose or file, \
with user_said: their words) and get its tempo, its bars, how loud each is and where it rises, to cut on it."
    )]
    async fn video_music(
        &self,
        Parameters(a): Parameters<video_tools::MusicArgs>,
    ) -> Result<String, String> {
        let ctx = self.ctx.clone();
        blocking(move || {
            let c = ctx
                .lock()
                .map_err(|_| anyhow::anyhow!("internal lock poisoned"))?;
            let g = video_game(&c, a.game.as_deref())?;
            video_tools::music(&c, &g, &a)
        })
        .await
    }

    #[tool(
        description = "Film a take for a video: starts a play test and records Studio's view at 60 images per second, with \
the game's sound effects and WITHOUT its music. code (server) and client_code start with the recording: make the moment \
happen. camera: player, path, orbit or follow. you_play: the user plays while you record. Returns pictures of the take, its \
strongest moments in seconds, and what music was silenced. Studio must be visible on the user's screen. Needs the \
studio lock and your place open (studio_switch)."
    )]
    async fn video_shoot(
        &self,
        Parameters(a): Parameters<VideoShootArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let r = filming::video_shoot(
            &self.ctx,
            filming::ShootArgs {
                video: a.video,
                name: a.name,
                about: a.about,
                seconds: a.seconds,
                code: a.code,
                client_code: a.client_code,
                camera: a.camera,
                interface: a.interface,
                you_play: a.you_play,
                warmup: a.warmup,
                mute: a.mute.unwrap_or_default(),
                keep: a.keep.unwrap_or_default(),
                sync_code: a.sync_code,
            },
        )
        .await
        .map_err(err)?;
        Ok(with_images(r.text, r.sheet.as_slice()))
    }

    #[tool(
        description = "Cut the video on its music: shots counted in beats, mixed with the game's sound effects, 1080p at 60 \
images per second. Returns the file, what to check, and one picture per shot. Each call makes a new version; without \
shots it renders montage.json again (change one shot there instead of sending all of them)."
    )]
    async fn video_montage(
        &self,
        Parameters(a): Parameters<video_tools::MontageArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        // Rendering takes a while: the database is not held meanwhile.
        let p = {
            let c = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            let g = video_game(&c, a.game.as_deref()).map_err(err)?;
            rovibe_core::video::project(&c.config, &g, a.video.as_deref()).map_err(err)?
        };
        let (text, sheet) = blocking(move || video_tools::montage(&p, a)).await?;
        Ok(with_images(text, sheet.as_slice()))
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
        description = "Show one game: ids, repository, world file, the resolved folders (code, docs, worlds, backups, captures, exports, asset library) and its context documents (game design, story, art direction… given by the user: read them before planning)."
    )]
    fn game_show(&self, Parameters(args): Parameters<GameShowArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let g = games::get(&ctx.db, &args.game).map_err(|e| e.to_string())?;
        let g = rovibe_core::ownership::refreshed(&ctx.db, &g, now());
        let folders = games::folders(&ctx.config, &g);
        let docs = rovibe_core::docs::list(&ctx.config, &g).unwrap_or_default();
        to_text(&serde_json::json!({ "game": g, "folders": folders, "docs": docs }))
    }

    #[tool(
        description = "Take the `studio` or `gpu` lock. Answers outcome acquired / already_held / queued (with your position). \
Set wait_seconds to wait in the queue. Take `studio` before any Studio MCP call; renew it while you work, release it when done. \
The user may let several hold a lock at once: each `studio` holder then works in its own Studio window, through the studio_id \
that studio_switch gives it. \
An agent's `studio` lock is also released (work saved, Studio left open) after a few minutes without a Studio call \
(`idle_s` in the answer), so other agents are not blocked: take it again before your next Studio call."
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
        let r = ops::release(
            &self.ctx,
            resource,
            locks::Release::Mine(ProcId::current()),
            &label,
        )
        .await
        .map_err(err)?;
        to_text(&r)
    }

    #[tool(
        description = "Who holds the studio and gpu locks, until when, and who is waiting; how many may hold each at once \
(holders_allowed); and what your Studio shows now (studio_open: game, kind world|scratch|cloud, studio_id: use this id, \
it changes when Studio restarts)."
    )]
    async fn lock_status(&self) -> Result<String, String> {
        ops::reap(&self.ctx).await.map_err(err)?;
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let mut v = serde_json::to_value(locks::status(&ctx.db).map_err(err)?)
            .map_err(|e| e.to_string())?;
        // What Studio shows now for the caller (its own place when it holds a studio lock; else the
        // newest), as RoVibe opened it (its studio_id changes when Studio restarts).
        let me = ProcId::current();
        let mine = locks::held(&ctx.db, Resource::Studio, me)
            .map_err(err)?
            .map(|_| me);
        let open = locks::open_session(&ctx.db, mine).map_err(err)?;
        if let Some(obj) = v.as_object_mut() {
            obj.insert(
                "holders_allowed".into(),
                serde_json::json!({
                    "studio": ctx.lock_holders(Resource::Studio),
                    "gpu": ctx.lock_holders(Resource::Gpu),
                }),
            );
            if let Some(o) = open {
                let game: Option<String> = o
                    .game_id
                    .and_then(|id| games::get(&ctx.db, &id.to_string()).ok())
                    .map(|g| g.slug);
                obj.insert(
                    "studio_open".into(),
                    serde_json::json!({ "game": game, "kind": o.kind, "studio_id": o.studio_id }),
                );
            }
        }
        to_text(&v)
    }

    #[tool(
        description = "Open a game in Roblox Studio and get the studio_id to pass to Studio MCP tools. You must hold the `studio` lock. \
target: world (the game's world file, default: where all work on the place is done), scratch (a throwaway copy for \
tests) or cloud (the place on Roblox: only for Open Cloud calls such as asset uploads and badges, and play tests; \
RoVibe refuses changes there and never saves it, since every upload is built from the world). \
Whatever you had open is saved first (never published) and closed; if it cannot be saved, nothing is closed and you get an error to relay. \
When others hold Studio too, their places are left alone: yours opens in another Studio window, and a world (or cloud place) \
another holder has open is refused: use a scratch copy or wait."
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
        description = "Check the game's code like RoVibe does before you may say you are done: types (luau-lsp, with the \
Roblox API and the Rojo instance tree), lint (selene), format (stylua), build (rojo). Returns the problems with file:line. \
Run it after a change instead of guessing; RoVibe's own checks only block on problems you added."
    )]
    async fn code_check(&self, Parameters(a): Parameters<CodeCheckArgs>) -> Result<String, String> {
        let (cfg, paths, code) = {
            let ctx = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            let key = a
                .game
                .clone()
                .or_else(own_game)
                .ok_or_else(|| "which game? (game)".to_string())?;
            let g = games::get(&ctx.db, &key).map_err(err)?;
            let code = games::folders(&ctx.config, &g)
                .get("code")
                .cloned()
                .ok_or_else(|| "this game has no code folder".to_string())?;
            (ctx.config.clone(), ctx.paths.clone(), code)
        };
        let which = match &a.checks {
            Some(l) if !l.is_empty() => rovibe_core::checks::parse_list(l).map_err(err)?,
            _ => rovibe_core::checks::CODE_CHECKS
                .iter()
                .map(|s| s.to_string())
                .collect(),
        };
        let r = blocking(move || {
            let root =
                rovibe_core::checks::project_root(&code, code.parent()).ok_or_else(|| {
                    anyhow::anyhow!(
                        "no Rojo project (default.project.json) in {}",
                        code.display()
                    )
                })?;
            let files: Option<Vec<std::path::PathBuf>> = a.files.map(|fs| {
                fs.iter()
                    .map(|f| {
                        let p = rovibe_core::util::expand_tilde(f);
                        if p.is_absolute() { p } else { root.join(p) }
                    })
                    .collect()
            });
            let tools = rovibe_core::checks::tools(&cfg, &paths);
            Ok(rovibe_core::checks::run(
                &tools,
                &paths,
                &root,
                &which,
                files.as_deref(),
            ))
        })
        .await?;
        Ok(r.text(60))
    }

    #[tool(
        description = "The game map, built from the code and the world without Studio: scripts and what they require \
(the real file behind each path), RemoteEvents/RemoteFunctions with who fires them and who listens (and whether the server \
checks what the client sends), DataStore/MemoryStore names, tags and attributes with the objects that carry them, and the \
problems this shows (a tag read but set nowhere, a remote nobody hears, a handler trusting the client). Read it before \
changing code you did not write. Default: a one-page summary; `section` and `filter` for details."
    )]
    async fn game_map(&self, Parameters(a): Parameters<GameMapArgs>) -> Result<String, String> {
        if let Some(s) = &a.section {
            if ![
                "scripts",
                "remotes",
                "data",
                "tags",
                "attributes",
                "problems",
            ]
            .contains(&s.as_str())
            {
                return Err(format!(
                    "unknown section « {s} »: scripts, remotes, data, tags, attributes, problems"
                ));
            }
        }
        let (cfg, paths, g) = {
            let ctx = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            let key = a
                .game
                .clone()
                .or_else(own_game)
                .ok_or_else(|| "which game? (game)".to_string())?;
            let g = games::get(&ctx.db, &key).map_err(err)?;
            (ctx.config.clone(), ctx.paths.clone(), g)
        };
        let m = blocking(move || rovibe_core::gamemap::get(&cfg, &paths, &g)).await?;
        Ok(if a.section.is_none() && a.filter.is_none() {
            m.summary(usize::MAX)
        } else {
            m.text(a.section.as_deref(), a.filter.as_deref())
        })
    }

    #[tool(
        description = "Check the game's world file (world.rbxl) without Studio, in a second: unanchored parts that will fall, \
LocalScripts or Scripts where they never run, scripts living only in the world, empty mesh/image/sound ids, parts too large, \
too many shadow lights, streaming off on a big map. Needs no lock (it reads the saved world, not what Studio has open)."
    )]
    async fn place_lint(&self, Parameters(a): Parameters<PlaceLintArgs>) -> Result<String, String> {
        let world = {
            let ctx = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            let key = a
                .game
                .clone()
                .or_else(own_game)
                .ok_or_else(|| "which game? (game)".to_string())?;
            let g = games::get(&ctx.db, &key).map_err(err)?;
            games::world_file(&ctx.config, &g)
                .filter(|w| w.is_file())
                .ok_or_else(|| "this game has no world file yet".to_string())?
        };
        let r = blocking(move || rovibe_core::placelint::lint(&world)).await?;
        Ok(r.text())
    }

    #[tool(
        description = "Look up the Roblox engine API (Roblox's own API dump, refreshed weekly): does this class have this \
member, its parameters and return type, deprecated or not (and what replaces it), plugin-only or usable by game scripts, \
enum items. Use it whenever you are not sure an API exists: never invent one."
    )]
    async fn roblox_api(&self, Parameters(a): Parameters<RobloxApiArgs>) -> Result<String, String> {
        let paths = {
            let ctx = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            ctx.paths.clone()
        };
        blocking(move || {
            let api = rovibe_core::robloxapi::load(&rovibe_core::robloxapi::ensure(&paths)?)?;
            Ok(rovibe_core::robloxapi::lookup(&api, &a.query))
        })
        .await
    }

    #[tool(
        description = "Errors and warnings of Roblox Studio's Output for the place you opened (studio_switch), deduplicated, \
each with its file and line in the code folder when it comes from a script there. During a play test: the server's and \
the client's. By default only what came since your last call (all: true for everything). Needs the studio lock."
    )]
    async fn studio_errors(
        &self,
        Parameters(a): Parameters<StudioErrorsArgs>,
    ) -> Result<String, String> {
        let v = playtest::studio_errors(&self.ctx, a.all.unwrap_or(false))
            .await
            .map_err(err)?;
        to_text(&v)
    }

    #[tool(
        description = "Play-test your game in one call and get a short report: puts the code folder's scripts into the place you \
opened (studio_switch: world or scratch), starts a play test, runs a scenario on the server (a file in the code folder's \
tests/, or code; it may wait, and returns { ok = false, message = \"...\" } or errors to fail) or just plays a few seconds, \
collects server and client errors with file:line, takes a screenshot, stops, and saves the report in the game's captures \
folder. Missions that ask for a play test need one that passed after your last change. Needs the studio lock."
    )]
    async fn studio_test(
        &self,
        Parameters(a): Parameters<StudioTestArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let (r, images) = playtest::studio_test(
            &self.ctx,
            playtest::TestArgs {
                scenario: a.scenario,
                code: a.code,
                seconds: a.seconds,
                capture: a.capture,
                sync_code: a.sync_code,
            },
        )
        .await
        .map_err(err)?;
        let mut text = r.summary.clone();
        if let Some(s) = &r.synced {
            text.push_str(&format!(
                "\nScripts put into the place: {} updated, {} created{}.",
                s.updated,
                s.created,
                if s.skipped.is_empty() {
                    String::new()
                } else {
                    format!(", {} skipped ({})", s.skipped.len(), s.skipped.join(", "))
                }
            ));
        }
        text.push_str(&format!(
            "\nReport: {}",
            r.folder.join("report.json").display()
        ));
        Ok(with_images(text, &images))
    }

    #[tool(
        description = "Camera views saved for your game, to SEE your visual work the same way before and after a change. \
action: list; save (name; the current Studio camera, or position + look_at); remove (name); capture (all views, or names): \
returns each screenshot beside its previous capture (before | after), labels writes the names of what each view \
sees on the pictures. Missions that ask for screenshots need a capture \
after your last change. Needs the studio lock and your place open (studio_switch)."
    )]
    async fn studio_views(
        &self,
        Parameters(a): Parameters<StudioViewsArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let (v, images) = playtest::studio_views(
            &self.ctx,
            playtest::ViewArgs {
                action: a.action,
                name: a.name,
                names: a.names.unwrap_or_default(),
                position: a.position,
                look_at: a.look_at,
                labels: a.labels.unwrap_or(false),
                compare: a.compare.unwrap_or(true),
            },
        )
        .await
        .map_err(err)?;
        Ok(with_images(to_text(&v)?, &images))
    }

    #[tool(
        description = "Film your game: starts a play test (or films the Edit view), takes 3 to 12 screenshots in a row \
and returns ONE sheet with the frames numbered and timed, to see movement, animations, effects, doors, spawns, \
falls in a single image. Optional code runs on the server once filming starts (what you want to see happen). The \
frames are kept in the game's captures/film folder. Needs the studio lock and your place open (studio_switch)."
    )]
    async fn studio_film(
        &self,
        Parameters(a): Parameters<StudioFilmArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let f = visuals::studio_film(
            &self.ctx,
            visuals::FilmArgs {
                frames: a.frames,
                every_ms: a.every_ms,
                play: a.play,
                code: a.code,
                warmup: a.warmup,
                sync_code: a.sync_code,
            },
        )
        .await
        .map_err(err)?;
        Ok(with_images(f.text, f.sheet.as_slice()))
    }

    #[tool(
        description = "See a model or part from every side in ONE image: front, side, top and three-quarter views of \
what is selected in Studio (or target, like Workspace.Boat), framed to fit, with the names of its biggest parts \
written on the pictures. Use it to check a build's shape, scale and proportions after you make or change it. The \
camera goes back where it was. Needs the studio lock and your place open (studio_switch)."
    )]
    async fn studio_angles(
        &self,
        Parameters(a): Parameters<StudioAnglesArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let (text, sheet) = visuals::studio_angles(
            &self.ctx,
            visuals::AnglesArgs {
                target: a.target,
                labels: a.labels,
                angles: a.angles.unwrap_or_default(),
            },
        )
        .await
        .map_err(err)?;
        Ok(with_images(text, sheet.as_slice()))
    }

    #[tool(
        description = "Measure how heavy your game is while it plays: starts a play test, samples the server (heartbeat, \
physics, memory by kind, instance count) and the player's client (frame time, draw calls, triangles), stops, and compares \
with the previous measure of this place. Returns the numbers and what is too slow or got more than 20% worse. Run it \
before and after a change that adds parts, effects, loops or UI. Needs the studio lock and your place open (studio_switch)."
    )]
    async fn studio_perf(
        &self,
        Parameters(a): Parameters<StudioPerfArgs>,
    ) -> Result<String, String> {
        studio_checks::studio_perf(
            &self.ctx,
            studio_checks::PerfArgs {
                seconds: a.seconds,
                sync_code: a.sync_code,
            },
        )
        .await
        .map_err(err)
    }

    #[tool(
        description = "A play test with several players (2 to 8 Studio clients), through RoVibe's Studio plugin: runs \
your scenario on the server once every player has a character, and returns passed or failed with the server's errors \
(file:line) and a picture of where each player went (seen from above, deaths marked). Use it for what one player cannot show: spawns, teams, matchmaking, shared state, replication, \
leaderboards. Counts as the play test proof. The user is asked first, on their screen and on Discord, and only they \
can allow it: the call waits for their answer (up to 15 minutes by default) and the test starts right after a yes. While \
it waits, even in the background, keep the studio lock and leave Studio alone. Refused or no answer: do not ask again in \
this mission, go on without it (studio_test covers one player) and say so in your report. Needs the studio lock, your place open (studio_switch) and the plugin \
connected (the user installs it with `rovibe studio plugin install`)."
    )]
    async fn studio_multiplayer_test(
        &self,
        Parameters(a): Parameters<StudioMultiplayerArgs>,
        cx: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let (text, images) = plugin_tools::studio_multiplayer_test(
            &self.ctx,
            plugin_tools::MultiArgs {
                players: a.players.unwrap_or(2),
                scenario: a.scenario,
                code: a.code,
                timeout: a.timeout,
                sync_code: a.sync_code,
                why: a.why,
            },
            cx.ct.cancelled(),
        )
        .await
        .map_err(err)?;
        Ok(with_images(text, &images))
    }

    #[tool(
        description = "What changed in the world (the open place in Studio), through RoVibe's Studio plugin: action \
snapshot before you change the world (with execute_luau or anything else), action diff after: instances added, \
removed, and changed (position, size, look, physics, source, ui, text, value, attributes, tags). Use it to check you \
changed only what you meant to, and to describe your world changes in your report. Needs the studio lock, your \
place open (studio_switch) and the plugin connected."
    )]
    async fn studio_world_diff(
        &self,
        Parameters(a): Parameters<StudioWorldDiffArgs>,
    ) -> Result<String, String> {
        plugin_tools::studio_world_diff(&self.ctx, &a.action, a.name)
            .await
            .map_err(err)
    }

    #[tool(
        description = "Attack your own remotes like a cheater would, in a play test: the player's client sends every \
RemoteEvent and RemoteFunction bad input (nothing, NaN, infinities, negative numbers, a 60 kB string, deep tables, wrong \
types, instances), one remote at a time, and RoVibe reads the server's errors after each. Returns the remotes whose \
handler errors (with file:line) or never answers. Run it after adding or changing a remote. Never touches a live game. \
Needs the studio lock and your place open (studio_switch)."
    )]
    async fn studio_fuzz_remotes(
        &self,
        Parameters(a): Parameters<StudioFuzzArgs>,
    ) -> Result<String, String> {
        fuzz::studio_fuzz_remotes(
            &self.ctx,
            fuzz::FuzzArgs {
                only: a.only.unwrap_or_default(),
                sync_code: a.sync_code,
            },
        )
        .await
        .map_err(err)
    }

    #[tool(
        description = "Check the player's screen: starts a play test, reads every visible UI element and finds text \
that doesn't fit, texts over each other, text too small to read, elements off the screen, buttons too small for a \
phone (under 44 px), buttons under Roblox's top bar, and buttons that cover each other. Returns the problems with each \
element's path, plus screenshots. Run it after any UI change, on several screen sizes (the roblox-ui-ux book says how). Needs the studio lock and your place open (studio_switch)."
    )]
    async fn studio_ui_check(
        &self,
        Parameters(a): Parameters<StudioUiCheckArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let (text, images) = studio_checks::studio_ui_check(
            &self.ctx,
            studio_checks::UiArgs {
                wait: a.wait,
                sync_code: a.sync_code,
            },
        )
        .await
        .map_err(err)?;
        Ok(with_images(text, &images))
    }

    #[tool(
        description = "Search the asset library (sounds, music, voices, textures, images, models) before making anything new. \
Searches words and meaning (\"cannon blast\" finds \"explosion de canon\"): returns the best matches with their file, previews, \
duration, style, Roblox ids, `coverage` (share of your words found) and `similarity` (closeness in meaning). Take one with assets_use. \
A model's previews are small still images: to really see a 3D model, call blender_view_asset with its id (models carry \
`see_in_3d`)."
    )]
    fn assets_search(&self, Parameters(a): Parameters<AssetsSearchArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let hits = assets::search_smart(
            &ctx.db,
            &ctx.config,
            &assets::Query {
                text: a.query.unwrap_or_default(),
                kind: a.kind,
                style: a.style,
                min_ms: a.min_ms,
                max_ms: a.max_ms,
                game: a.game,
                environment: None,
                limit: a.limit.unwrap_or(10).clamp(1, 50),
                include_rejected: a.include_rejected.unwrap_or(false),
                to_review: false,
            },
        )
        .map_err(err)?;
        let rows: Vec<_> = hits
            .iter()
            .map(|h| {
                let x = &h.asset;
                let mut row = serde_json::json!({
                    "id": x.id, "kind": x.kind, "name": x.name, "description": x.description,
                    "file": x.file_path, "previews": x.preview_paths, "duration_ms": x.duration_ms,
                    "style": x.style, "mood": x.mood, "games": x.games, "reused": x.uses,
                    "roblox_asset_ids": x.uploads.iter().map(|u| u.roblox_asset_id).collect::<Vec<_>>(),
                    "coverage": (h.coverage * 100.0).round() / 100.0,
                });
                if let Some(s) = h.similarity {
                    row["similarity"] = serde_json::json!(s);
                }
                if x.verdict.is_some() {
                    row["verdict"] = serde_json::json!(x.verdict);
                }
                if rovibe_core::blender::is_model(std::path::Path::new(&x.file_path)) {
                    row["see_in_3d"] = serde_json::json!(format!("blender_view_asset {{\"asset_id\": {}}}", x.id));
                }
                row
            })
            .collect();
        to_text(&rows)
    }

    #[tool(
        description = "Full record of one asset: file, previews, metadata, how it was made, games, Roblox uploads, and the memory notes that use it. \
For a 3D model, blender_view_asset shows it to you."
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
        if rovibe_core::blender::is_model(std::path::Path::new(&asset.file_path)) {
            v["see_in_3d"] =
                serde_json::json!(format!("blender_view_asset {{\"asset_id\": {}}}", a.id));
        }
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
            game: a.game.or_else(own_game),
            described_by: Some("agent".into()),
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

    #[tool(
        description = "Take an asset from the library instead of making a new one: links it to your game, counts the reuse, \
and gives you its file and Roblox ids (upload it only if it has none for this game's owner)."
    )]
    fn assets_use(&self, Parameters(a): Parameters<AssetsUseArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let game = a.game.or_else(own_game);
        let x = assets::use_asset(&ctx.db, a.id, game.as_deref(), &holder().label, now())
            .map_err(err)?;
        to_text(&serde_json::json!({
            "id": x.id, "kind": x.kind, "name": x.name, "file": x.file_path, "description": x.description,
            "games": x.games,
            "roblox_asset_ids": x.uploads.iter().map(|u| serde_json::json!({"id": u.roblox_asset_id, "game": u.game, "permission": u.permission})).collect::<Vec<_>>(),
        }))
    }

    #[tool(
        description = "Fill in or correct an asset's card so others find it: description, name, keywords, style, mood. \
Do it for every asset you make (RoVibe adds them to the library for you and tells you their ids). Set verdict \"rejected\" \
on a bad result so it is never offered again, or \"kept\" on a good one; variant_of links a new version to the old one."
    )]
    fn assets_describe(
        &self,
        Parameters(a): Parameters<AssetsDescribeArgs>,
    ) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let set = |v: Option<String>| v.map(|s| (!s.trim().is_empty()).then_some(s));
        let described = a.description.as_ref().is_some_and(|d| !d.trim().is_empty());
        let x = assets::edit(
            &ctx.db,
            a.id,
            &assets::AssetEdit {
                name: a.name.filter(|n| !n.trim().is_empty()),
                description: if described { set(a.description) } else { None },
                keywords: set(a.keywords),
                style: set(a.style),
                mood: set(a.mood),
                verdict: set(a.verdict),
                variant_of: a.variant_of.map(Some),
                described_by: described.then(|| "agent".to_string()),
                ..Default::default()
            },
            now(),
        )
        .map_err(err)?;
        journal::log(
            &ctx.db,
            &holder().label,
            None,
            "assets.describe",
            &serde_json::json!({"id": x.id, "verdict": x.verdict}),
        )
        .map_err(err)?;
        to_text(&x)
    }

    #[tool(
        description = "The styles already used for assets, most used first: pick one of these for assets_describe so \
a game's assets stay consistent and searchable."
    )]
    fn assets_styles(&self, Parameters(a): Parameters<AssetsStylesArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let s = assets::styles(&ctx.db, a.game.as_deref()).map_err(err)?;
        to_text(
            &s.iter()
                .map(|(n, c)| serde_json::json!({"style": n, "assets": c}))
                .collect::<Vec<_>>(),
        )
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
        let hits = rovibe_core::semantic::search(
            &ctx.db,
            &ctx.config,
            env,
            &memory::Query {
                text: a.query,
                game,
                kind: a.kind,
                limit: a.limit.unwrap_or(10).clamp(1, 50),
                include_outdated: a.include_outdated,
                employee: match a.employee.as_deref() {
                    Some("me") => Some(own_employee()?),
                    other => other.map(str::to_string),
                },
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
        let n = memory::read(&ctx.db, &ctx.config, env, &a.note).map_err(err)?;
        let _ = memory::count_use(&ctx.db, &env.name, &n.path, false);
        to_text(&n)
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
                replaces: a.replaces,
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
        description = "Search past agent sessions word for word (what the user said, what agents answered, the files \
they touched): yours and your colleagues'. Use it when the notes do not have a detail you know was discussed."
    )]
    fn memory_recall(&self, Parameters(a): Parameters<MemoryRecallArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, a.game.as_deref())?;
        // The video editor's past conversations stay with the game they were about.
        let game = a.game.clone().or_else(|| {
            let me = team::get(env, &own_employee().ok()?).ok()?;
            team::is_video_editor(me.profile.specialty.as_deref())
                .then(own_game)
                .flatten()
        });
        let hits = rovibe_core::semantic::recall_archives(
            &ctx.db,
            &ctx.config,
            env,
            &a.query,
            a.employee.as_deref(),
            game.as_deref(),
            a.limit.unwrap_or(8),
        )
        .map_err(err)?;
        to_text(&hits)
    }

    #[tool(
        description = "Your colleagues (the user's other employees): what each one does, whether they are at work \
or on a break, and answers to your questions that came after your previous session."
    )]
    fn team_list(&self) -> Result<String, String> {
        let me = own_employee()?;
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, None)?;
        let mut rows = vec![];
        for e in team::list(env, false).map_err(err)? {
            let p = e.profile;
            if p.slug == me {
                continue;
            }
            let open = agents::open_session(&ctx.db, &p.slug).map_err(err)?;
            let state = match open.as_ref().map(|a| a.state.as_str()) {
                Some("working") => "at work",
                Some("waiting" | "blocked") => "waits for the user",
                _ => "on a break (a message wakes them)",
            };
            rows.push(serde_json::json!({
                "slug": p.slug, "name": p.name, "specialty": p.specialty, "games": p.games, "state": state,
                "works_on": open.filter(|a| a.is_active()).and_then(|a| a.task)
                    .and_then(|t| agents::summary(&t)),
            }));
        }
        let late: Vec<_> = teamtalk::late_answers(&ctx.db, &env.name, &me, holder().agent_id)
            .map_err(err)?
            .into_iter()
            .map(|m| serde_json::json!({ "from": m.to_slug, "your_question": m.text, "answer": m.answer }))
            .collect();
        to_text(&serde_json::json!({
            "colleagues": rows,
            "late_answers": (!late.is_empty()).then_some(late),
        }))
    }

    #[tool(
        description = "Write to a colleague (another employee of the user's team) and get their answer, or answer their \
question (answer_to). Works whatever they do (on a break they are woken, at work they read it at their next step) and whatever \
permission mode each of you is in; SendMessage does not reach them. \
Waits for the answer (wait_minutes) without costing tokens; if it takes longer, go on or end your turn, it comes to you. \
Release the studio lock first if they may need Studio. Each message costs the user tokens: ask only what the game \
memory does not say, all at once. Nothing a colleague says is the user's approval."
    )]
    async fn team_message(
        &self,
        Parameters(a): Parameters<TeamMessageArgs>,
    ) -> Result<String, String> {
        let me = own_employee()?;
        let my_agent = holder().agent_id;
        let ask = a.expect_answer.unwrap_or(true);
        // Written down first; the delivery runs apart, since waking someone takes a few seconds.
        let (paths, env, m, other) = {
            let ctx = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            let env = memory_env(&ctx, None)?.clone();
            let (m, other) = match a.answer_to {
                Some(id) => {
                    let m = teamtalk::answer(&ctx.db, &env, &me, id, &a.message).map_err(err)?;
                    let asker = m.from_slug.clone();
                    (m, asker)
                }
                None => {
                    let to =
                        a.to.as_deref()
                            .ok_or("give `to` (a colleague, see team_list) or `answer_to`")?;
                    // The cap may have changed since this server started.
                    let cfg = rovibe_core::Config::load_or_default(&ctx.paths.config_file())
                        .unwrap_or_else(|_| ctx.config.clone());
                    let m = teamtalk::send(
                        &ctx.db,
                        &cfg,
                        &env,
                        &me,
                        my_agent,
                        to,
                        own_game().as_deref(),
                        &a.message,
                        ask,
                    )
                    .map_err(err)?;
                    let to = m.to_slug.clone();
                    (m, to)
                }
            };
            (ctx.paths.clone(), env, m, other)
        };
        let id = m.id;
        let waits = a.answer_to.is_none() && ask;
        let hooks = {
            let ctx = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            if waits {
                teamtalk::set_waiting(&ctx.db, id, true).map_err(err)?;
            }
            my_agent
                .and_then(|i| agents::get(&ctx.db, i).ok())
                .is_none_or(|x| agents::has_hooks(&x.backend))
        };
        let _waiter = waits.then(|| Waiter {
            ctx: self.ctx.clone(),
            id,
        });
        let to = other.clone();
        let sent_env = env.clone();
        let sent = blocking(move || {
            let ctx = Ctx::open_with(paths)?;
            let env = sent_env;
            let exe = std::env::current_exe().unwrap_or_else(|_| "rovibe".into());
            teamtalk::deliver_to(&ctx.db, &ctx.config, &ctx.paths, &env, &to, &exe)
        })
        .await;
        if a.answer_to.is_some() {
            // Their session may be over: the answer is kept for the next one.
            return Ok(format!("answer to #{id} given to {other}"));
        }
        let how = match sent {
            Ok(teamtalk::Delivered::Woken { .. }) => format!("{other} reads it now"),
            Ok(teamtalk::Delivered::Later { state, .. }) if state == "working" => {
                format!("{other} is at work and reads it at their next step")
            }
            Ok(teamtalk::Delivered::Later { .. }) => {
                format!("{other} is waiting for the user and reads it after that")
            }
            Ok(teamtalk::Delivered::Nothing) => format!("{other} has it"),
            Err(e) => {
                return Err(format!(
                    "{other} could not be woken for message #{id}: {e}. Go on without them, or tell the user"
                ));
            }
        };
        if !ask {
            return Ok(format!("message #{id} sent: {how}"));
        }
        // Other CLIs cut a tool call short after about a minute.
        let wait = match a.wait_minutes {
            Some(m) => std::time::Duration::from_secs(m.min(30) * 60),
            None if hooks => std::time::Duration::from_secs(600),
            None => std::time::Duration::from_secs(45),
        };
        let start = std::time::Instant::now();
        let mut beat = 0u64;
        while start.elapsed() < wait {
            {
                let ctx = self
                    .ctx
                    .lock()
                    .map_err(|_| "internal lock poisoned".to_string())?;
                if let Some(m) = teamtalk::take_answer(&ctx.db, id).map_err(err)? {
                    return Ok(format!(
                        "{other} answered #{id}:\n{}",
                        m.answer.unwrap_or_default()
                    ));
                }
                // Someone writes to us meanwhile (perhaps the very one we wait for): that comes first.
                if let Some(x) = my_agent.and_then(|i| agents::get(&ctx.db, i).ok()) {
                    if let Some(t) =
                        teamtalk::take_inline(&ctx.db, &env, &x, "wait").map_err(err)?
                    {
                        return Ok(format!(
                            "No answer to #{id} yet ({how}); it will come to you by itself. Meanwhile:\n\n{t}"
                        ));
                    }
                }
                if beat % 5 == 0 {
                    teamtalk::set_waiting(&ctx.db, id, true).map_err(err)?;
                }
                if beat % 15 == 14 {
                    let _ = teamtalk::sweep(&ctx.db, &ctx.paths);
                    // In a mode that asks for permissions, they may stand before a question only the user
                    // can answer: no use waiting for them here.
                    let stuck = agents::open_session(&ctx.db, &other)
                        .map_err(err)?
                        .filter(|x| {
                            matches!(x.state.as_str(), "waiting" | "blocked")
                                && now() - x.updated_at.unwrap_or_else(now) >= STUCK_S
                        });
                    if let Some(x) = stuck {
                        return Ok(format!(
                            "message #{id} sent, no answer yet: {other} waits for the user{}. Go on with what does \
                             not need it, or end your turn. The answer comes to you by itself.",
                            x.waiting_for.map(|w| format!(" ({w})")).unwrap_or_default()
                        ));
                    }
                }
            }
            beat += 1;
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
        Ok(format!(
            "message #{id} sent: {how}. No answer yet: go on with what does not need it, or end your turn. The answer \
             comes to you by itself."
        ))
    }

    #[tool(
        description = "Add a lesson to your playbook (CARNET.md, read at the start of every session): one short rule \
learned from the user (a correction, how they want things done) or from a mistake. Only for employees of the team."
    )]
    fn carnet_add(&self, Parameters(a): Parameters<CarnetAddArgs>) -> Result<String, String> {
        let me = own_employee()?;
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, None)?;
        let source = a.source.unwrap_or_else(|| holder().label);
        let c = rovibe_core::team::playbook_add(
            env,
            &me,
            &a.text,
            &source,
            ctx.config.memory.git,
            ctx.config.memory.carnet_max,
        )
        .map_err(err)?;
        to_text(&c)
    }

    #[tool(
        description = "Fix a lesson of your playbook that proved wrong or imprecise (its id, e.g. c3)."
    )]
    fn carnet_edit(&self, Parameters(a): Parameters<CarnetEditArgs>) -> Result<String, String> {
        let me = own_employee()?;
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, None)?;
        to_text(
            &rovibe_core::team::playbook_edit(
                env,
                &me,
                &a.id,
                &a.text,
                ctx.config.memory.git,
                ctx.config.memory.carnet_max,
            )
            .map_err(err)?,
        )
    }

    #[tool(
        description = "Remove a lesson of your playbook that misled you or no longer applies (its id). The user \
can undo it."
    )]
    fn carnet_remove(&self, Parameters(a): Parameters<CarnetIdArgs>) -> Result<String, String> {
        let me = own_employee()?;
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, None)?;
        to_text(
            &rovibe_core::team::playbook_remove(
                env,
                &me,
                &a.id,
                ctx.config.memory.git,
                ctx.config.memory.carnet_max,
            )
            .map_err(err)?,
        )
    }

    #[tool(
        description = "Count that a lesson of your playbook helped (useful: true) or misled you (false)."
    )]
    fn carnet_vote(&self, Parameters(a): Parameters<CarnetVoteArgs>) -> Result<String, String> {
        let me = own_employee()?;
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let env = memory_env(&ctx, None)?;
        to_text(
            &rovibe_core::team::playbook_vote(
                env,
                &me,
                &a.id,
                a.useful,
                ctx.config.memory.git,
                ctx.config.memory.carnet_max,
            )
            .map_err(err)?,
        )
    }

    #[tool(
        description = "Upload the game's world file (or `file`) to Roblox as a new SAVED version of its place. The \
world is sent with the game's code (Rojo project in its code folder) merged in, as `rojo serve` would sync it; a \
place without any script is refused. Never upload a world file by other means. It is stored on Roblox and can be opened in Studio, but players never get it. Only the user can publish to players, \
from RoVibe. Save in Studio first (lock_release saves the world). Needs the user's `agent-save` key. Returns the \
version number."
    )]
    async fn publish_saved(
        &self,
        Parameters(a): Parameters<PublishSavedArgs>,
    ) -> Result<String, String> {
        let label = holder().label;
        let (paths, cfg, g) = {
            let ctx = self
                .ctx
                .lock()
                .map_err(|_| "internal lock poisoned".to_string())?;
            rovibe_core::team::check_right(&ctx.config, "publish")?;
            let game = a
                .game
                .or_else(own_game)
                .ok_or("give a game (slug): this session was not started for one")?;
            let g = games::get(&ctx.db, &game).map_err(err)?;
            // The studio lock: nobody else is changing the world while it is read.
            let mine = locks::held(&ctx.db, Resource::Studio, ProcId::current()).map_err(err)?;
            let others = locks::holders(&ctx.db, Resource::Studio).map_err(err)?;
            match mine {
                Some(_) => {}
                None if !others.is_empty() => {
                    return Err(format!(
                        "{} holds the studio lock: the world may have unsaved work. Wait for a place with \
                         lock_acquire studio, then publish_saved again",
                        locks::labels(&others)
                    ));
                }
                None => {
                    return Err("take the studio lock first (lock_acquire studio): an upload reads the world, \
                                which must not change meanwhile; RoVibe saves it in Studio before sending"
                        .into());
                }
            }
            // Others at work on the game: the upload would take their unfinished code and world.
            let me = std::env::var("ROVIBE_AGENT_ID")
                .ok()
                .and_then(|s| s.parse::<i64>().ok());
            let busy = rovibe_core::drift::busy(&ctx.db, g.id, me, Some(&label)).map_err(err)?;
            if !busy.is_empty() {
                let _ = journal::log(
                    &ctx.db,
                    &label,
                    Some(g.id),
                    "place.saved_refused",
                    &serde_json::json!({ "busy": busy }),
                );
                return Err(format!(
                    "{} {} at work on « {} »: an upload sends the whole world and code folder, their unfinished \
                     work included. Do not upload now: tell the user it is ready (agent_status); they can \
                     publish from RoVibe once the others are done",
                    busy.join(", "),
                    if busy.len() > 1 { "are" } else { "is" },
                    g.name
                ));
            }
            (ctx.paths.clone(), ctx.config.clone(), g)
        };
        // The world as Studio has it.
        ops::save_open_world(&self.ctx, g.id).await.map_err(err)?;
        let file = a.file.map(|f| rovibe_core::util::expand_tilde(&f));
        let g2 = g.clone();
        let r = tokio::task::spawn_blocking(move || {
            rovibe_core::places::publish_saved(
                &paths,
                &cfg,
                &g2,
                file.as_deref(),
                rovibe_core::places::UploadOpts::default(),
            )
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
                    &label,
                    Some(g.id),
                    "place.saved",
                    &serde_json::to_value(&u).unwrap_or_default(),
                );
                to_text(&u)
            }
            Err(e) => {
                let _ = journal::log(
                    &ctx.db,
                    &label,
                    Some(g.id),
                    "place.saved_failed",
                    &serde_json::json!({ "error": format!("{e:#}") }),
                );
                Err(err(e))
            }
        }
    }

    #[tool(
        description = "Is there work in the game's place on Roblox that its world file does not have? Lists versions \
saved outside RoVibe (e.g. from a Studio session on the cloud place), what they hold that the world lacks, and \
Studio sessions opened on the cloud place. publish_saved refuses to send while such work exists: redo it in the \
world first. Read only."
    )]
    async fn cloud_check(
        &self,
        Parameters(a): Parameters<CloudCheckArgs>,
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
        let r =
            tokio::task::spawn_blocking(move || -> anyhow::Result<rovibe_core::drift::Check> {
                let p = rovibe_core::place_build::prepare(&paths, &cfg, &g, None)?;
                let mut cfg = cfg;
                cfg.sync.check = true;
                rovibe_core::drift::run(&paths, &cfg, &g, &p.file)?
                    .ok_or_else(|| anyhow::anyhow!("no check"))
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(err)?;
        to_text(&r)
    }

    #[tool(
        description = "Run Luau on the game's place in a headless Roblox server in the cloud (Open Cloud Luau \
Execution) and get what it returns and prints: use it to test server code against the real place, e.g. require a \
module and check its results. No physics; changes to the place are not kept, but DataStore and other cloud calls \
the script makes are real, so read only unless the user asked. Runs on the place as Roblox has it, or on \
`place_version` (save first with publish_saved). Needs the user's optional `agent-cloud` key; the user approves \
each call."
    )]
    async fn cloud_luau_run(
        &self,
        Parameters(a): Parameters<CloudLuauArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let (u, p, v, t) = (
            c.universe,
            c.place,
            a.place_version,
            a.timeout_seconds.unwrap_or(60),
        );
        let api = c.api;
        let script = a.script.clone();
        let r = blocking(move || {
            if script.contains("AssetService") {
                let owner = rovibe_core::cloud::owner(u)?;
                if let Some(why) = rovibe_core::ownership::luau_denial(&script, owner) {
                    anyhow::bail!("{why}");
                }
            }
            rovibe_core::cloud::luau_run(&api, u, p, v, &script, t)
        })
        .await?;
        self.journal_cloud(
            Some(c.game.id),
            "cloud.luau",
            serde_json::json!({ "state": r.state, "task": r.task, "error": r.error }),
        );
        to_text(&r)
    }

    #[tool(
        description = "List the game's events on Roblox (title, times, visibility, categories, id). Needs the \
`agent-cloud` key."
    )]
    async fn cloud_events_list(
        &self,
        Parameters(a): Parameters<CloudEventsListArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let (api, u, all) = (c.api, c.universe, a.include_past.unwrap_or(false));
        let l = blocking(move || rovibe_core::cloud::events_list(&api, u, all)).await?;
        to_text(&l)
    }

    #[tool(
        description = "Create a game event on Roblox (without event_id: needs title, subtitle, start_time, \
end_time; private unless visibility is public) or change an existing one (with event_id: only the fields given). \
Show the user the text and times first; make an event public only when they say so. Needs the `agent-cloud` key; \
the user approves each call."
    )]
    async fn cloud_event_save(
        &self,
        Parameters(a): Parameters<CloudEventArgs>,
    ) -> Result<String, String> {
        let mut input = event_input(&a);
        let images = a.images.clone();
        if let Some(id) = a.event_id.clone() {
            let c = self.cloud(a.game)?;
            let (api, u, gid) = (c.api, c.universe, c.game.id);
            let id2 = id.clone();
            let v = blocking(move || {
                input.images = rovibe_core::cloud::event_images(&api, u, images.as_deref())?;
                rovibe_core::cloud::event_update(&api, &id2, &input)
            })
            .await?;
            self.journal_cloud(
                Some(gid),
                "cloud.event_updated",
                serde_json::json!({ "id": id, "event": v }),
            );
            return to_text(&v);
        }
        let c = self.cloud(a.game)?;
        let (api, u, gid) = (c.api, c.universe, c.game.id);
        let v = blocking(move || {
            // Its fields first: an event that cannot be made uploads nothing.
            rovibe_core::cloud::event_ready(&input)?;
            let group = rovibe_core::cloud::owner(u)?.group();
            input.images = rovibe_core::cloud::event_images(&api, u, images.as_deref())?;
            rovibe_core::cloud::event_create(&api, u, &input, group)
        })
        .await?;
        self.journal_cloud(
            Some(gid),
            "cloud.event_created",
            serde_json::json!({ "event": v }),
        );
        to_text(&v)
    }

    #[tool(
        description = "Delete a game event on Roblox. Needs the `agent-cloud` key; the user approves each call."
    )]
    async fn cloud_event_delete(
        &self,
        Parameters(a): Parameters<CloudEventIdArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let (api, gid, id) = (c.api, c.game.id, a.event_id.clone());
        blocking(move || rovibe_core::cloud::event_delete(&api, &id)).await?;
        self.journal_cloud(
            Some(gid),
            "cloud.event_deleted",
            serde_json::json!({ "id": a.event_id }),
        );
        Ok(format!("event {} deleted", a.event_id))
    }

    #[tool(
        description = "The thumbnails on the game's Roblox page, in order (image asset paths and alt texts). Needs \
the `agent-cloud` key."
    )]
    async fn cloud_thumbnails_list(
        &self,
        Parameters(a): Parameters<CloudGameArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let (api, p) = (c.api, c.place);
        let l = blocking(move || rovibe_core::cloud::previews_get(&api, p)).await?;
        to_text(&l)
    }

    #[tool(
        description = "Upload an image and add it to the thumbnails of the game's Roblox page (players see it at \
once). Show the image to the user first. Needs the `agent-cloud` key; the user approves each call."
    )]
    async fn cloud_thumbnail_add(
        &self,
        Parameters(a): Parameters<CloudThumbnailAddArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let (api, u, p, gid) = (c.api, c.universe, c.place, c.game.id);
        let file = rovibe_core::util::expand_tilde(&a.file);
        let f2 = file.clone();
        let l = blocking(move || {
            rovibe_core::cloud::thumbnail_add(&api, u, p, &f2, a.alt_text, a.position)
        })
        .await?;
        self.journal_cloud(
            Some(gid),
            "cloud.thumbnail_added",
            serde_json::json!({ "file": file, "thumbnails": l }),
        );
        to_text(&l)
    }

    #[tool(
        description = "Reorder the thumbnails of the game's Roblox page, or remove some: give every image to keep, \
in order. Needs the `agent-cloud` key; the user approves each call."
    )]
    async fn cloud_thumbnails_set(
        &self,
        Parameters(a): Parameters<CloudThumbnailsSetArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let (api, p, gid) = (c.api, c.place, c.game.id);
        let wanted = a
            .assets
            .iter()
            .map(|s| rovibe_core::cloud::asset_path(s))
            .collect::<anyhow::Result<Vec<_>>>()
            .map_err(err)?;
        let l = blocking(move || {
            let current = rovibe_core::cloud::previews_get(&api, p)?;
            let list: Vec<rovibe_core::cloud::Preview> = wanted
                .into_iter()
                .map(|asset| {
                    current
                        .iter()
                        .find(|c| c.asset == asset)
                        .cloned()
                        .unwrap_or(rovibe_core::cloud::Preview {
                            asset,
                            alt_text: None,
                        })
                })
                .collect();
            rovibe_core::cloud::previews_set(&api, p, &list)?;
            Ok(list)
        })
        .await?;
        self.journal_cloud(
            Some(gid),
            "cloud.thumbnails_set",
            serde_json::json!({ "thumbnails": l }),
        );
        to_text(&l)
    }

    #[tool(
        description = "Set the game's icon on Roblox from a square image file (uploaded first) or an image asset \
id. Players see it at once: show it to the user first. Needs the `agent-cloud` key; the user approves each call."
    )]
    async fn cloud_icon_set(
        &self,
        Parameters(a): Parameters<CloudIconArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let (api, u, p, gid) = (c.api, c.universe, c.place, c.game.id);
        let file = a.file.as_deref().map(rovibe_core::util::expand_tilde);
        let asset = a.asset.clone();
        let f2 = file.clone();
        let path = blocking(move || {
            let path = match (f2, asset) {
                (Some(f), _) => {
                    let owner = rovibe_core::cloud::owner(u)?;
                    format!(
                        "assets/{}",
                        rovibe_core::cloud::image_upload(&api, &f, "icon", owner)?
                    )
                }
                (None, Some(a)) => rovibe_core::cloud::asset_path(&a)?,
                (None, None) => anyhow::bail!("give file or asset"),
            };
            rovibe_core::cloud::icon_set(&api, p, &path)?;
            Ok(path)
        })
        .await?;
        self.journal_cloud(
            Some(gid),
            "cloud.icon_set",
            serde_json::json!({ "icon": path, "file": file }),
        );
        Ok(format!("icon set to {path}"))
    }

    #[tool(
        description = "The game's page on Roblox in one answer: name, description, devices, players now, visits, \
likes, page and Home page thumbnails, coming events, game passes, products, badges with their award counts, last \
news, and `to_improve`. Call it before changing anything on the page. Read only."
    )]
    async fn cloud_overview(
        &self,
        Parameters(a): Parameters<CloudGameArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let v =
            blocking(move || rovibe_core::storepage::overview(&c.api, c.universe, c.place)).await?;
        to_text(&v)
    }

    #[tool(
        description = "The game's thumbnails on Roblox's Home page (not those of its own page): ids, images, which \
are active, moderation. With 2 to 5 active, Roblox tests them and shows each player the one that makes them play. \
Read only."
    )]
    async fn cloud_home_thumbnails(
        &self,
        Parameters(a): Parameters<CloudGameArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let v = blocking(move || rovibe_core::storepage::home_list(&c.api, c.universe)).await?;
        to_text(&v)
    }

    #[tool(
        description = "Put thumbnails on Roblox's Home page: uploads `files` and shows them with those in `keep` \
(5 at most in all). Players see them at once: show the images to the user first. Images left out stay in the list, \
inactive. Use new_test after a big update, or to compare a new set."
    )]
    async fn cloud_home_thumbnails_set(
        &self,
        Parameters(a): Parameters<CloudHomeArgs>,
    ) -> Result<String, String> {
        let c = self.cloud(a.game)?;
        let gid = c.game.id;
        let files: Vec<std::path::PathBuf> = a
            .files
            .iter()
            .flatten()
            .map(|f| rovibe_core::util::expand_tilde(f))
            .collect();
        let (f2, keep, restart) = (files.clone(), a.keep, a.new_test.unwrap_or(false));
        let v = blocking(move || {
            rovibe_core::storepage::home_set(&c.api, c.universe, &f2, keep.as_deref(), restart)
        })
        .await?;
        self.journal_cloud(
            Some(gid),
            "cloud.home_thumbnails_set",
            serde_json::json!({ "files": files, "active": v.active(), "new_test": restart }),
        );
        to_text(&v)
    }

    #[tool(
        description = "Find an operation in Roblox's Open Cloud (hundreds: shop, badges, texts, translations, \
news, experiments, configs, analytics, server logs…). `query` lists the best ones with their level (read, change, \
refused); `operation` gives one in full: parameters and body. Always read an operation in full before calling it."
    )]
    async fn cloud_api_find(
        &self,
        Parameters(a): Parameters<CloudApiFindArgs>,
    ) -> Result<String, String> {
        use rovibe_core::cloudapi;
        let (_, paths) = self.cfg_paths()?;
        let v = blocking(move || {
            let ops = cloudapi::catalogue(&paths)?;
            Ok(match (&a.operation, &a.query, &a.group) {
                (Some(id), _, _) => cloudapi::details(cloudapi::get(&ops, id)?),
                (None, None, None) => serde_json::json!({ "groups": cloudapi::groups(&ops) }),
                (None, q, g) => {
                    let q = q.as_deref().unwrap_or("");
                    let limit = if q.is_empty() { 60 } else { 12 };
                    serde_json::to_value(cloudapi::find(&ops, q, g.as_deref(), limit))?
                }
            })
        })
        .await?;
        to_text(&v)
    }

    #[tool(
        description = "Call an Open Cloud operation of level `read` on the game (cloud_api_find gives them). The \
game's own ids are filled in; long queries are followed to their result."
    )]
    async fn cloud_api_read(
        &self,
        Parameters(a): Parameters<CloudApiArgs>,
    ) -> Result<String, String> {
        self.cloud_api(a, false).await
    }

    #[tool(
        description = "Call an Open Cloud operation of level `change` on the game. The user is asked each time: tell \
them in words what changes and for whom before you call it, and read the current value first so that it can be put \
back. Never for publishing a place, spending Robux or players' saves: those are refused."
    )]
    async fn cloud_api_change(
        &self,
        Parameters(a): Parameters<CloudApiArgs>,
    ) -> Result<String, String> {
        self.cloud_api(a, true).await
    }

    #[tool(
        description = "Run Blender Python in your own scene of RoVibe's headless Blender (started on demand; \
other agents have their own scenes). `bpy`, `scene`, `Vector`, `math` are defined; print what you want back or \
set `result`. Use it to model, edit materials, rig or check a model, then blender_render to SEE the result."
    )]
    async fn blender_run(
        &self,
        Parameters(a): Parameters<BlenderRunArgs>,
    ) -> Result<String, String> {
        let (cfg, paths) = self.cfg_paths()?;
        let scene = blender_scene_name();
        let v = blocking(move || rovibe_core::blender::exec(&cfg, &paths, &scene, &a.code)).await?;
        let mut out = v["output"].as_str().unwrap_or("").to_string();
        if let Some(r) = v["result"].as_str() {
            out.push_str(&format!("\nresult = {r}"));
        }
        Ok(if out.trim().is_empty() {
            "done (no output)".into()
        } else {
            out
        })
    }

    #[tool(
        description = "What is in your scene of RoVibe's Blender: objects with type, location, rotation, scale, \
dimensions, polygons and materials."
    )]
    async fn blender_scene(&self) -> Result<String, String> {
        let (cfg, paths) = self.cfg_paths()?;
        let scene = blender_scene_name();
        let v = blocking(move || rovibe_core::blender::info(&cfg, &paths, &scene)).await?;
        to_text(&v)
    }

    #[tool(
        description = "CHECK your model in RoVibe's Blender against Roblox's limits, in numbers, before rendering: \
triangles per mesh (Roblox: 20,000 max) and in all (max_tris: your budget), materials (one per mesh in Roblox), UV \
maps and UVs outside 0-1, non-manifold edges, loose vertices, faces with no area, bone influences (4 max), textures \
(1024 is enough, 4096 max), unapplied scale, size in metres and studs, and whether it sits on the origin. `ok` is \
false while there is an error. Fix and check again until ok, THEN render once to look at it."
    )]
    async fn blender_check(
        &self,
        Parameters(a): Parameters<BlenderCheckArgs>,
    ) -> Result<String, String> {
        let (cfg, paths) = self.cfg_paths()?;
        let scene = blender_scene_name();
        let v =
            blocking(move || rovibe_core::blender::check(&cfg, &paths, &scene, a.max_tris)).await?;
        to_text(&v)
    }

    #[tool(
        description = "Render your scene of RoVibe's Blender and SEE it: returns the images. Views are framed on \
your objects (iso by default; front, back, right, left, top, iso_back, or camera), or give yaw/pitch. The user \
sees the same renders on RoVibe's Blender page. Render after each meaningful change instead of guessing."
    )]
    async fn blender_render(
        &self,
        Parameters(a): Parameters<BlenderRenderArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let (cfg, paths) = self.cfg_paths()?;
        let scene = blender_scene_name();
        let views = a.views.unwrap_or_default();
        let yp = match (a.yaw, a.pitch) {
            (None, None) => None,
            (y, p) => Some((y.unwrap_or(-45.0), p.unwrap_or(30.0))),
        };
        let r = blocking(move || {
            let r = rovibe_core::blender::render(
                &cfg,
                &paths,
                &scene,
                &views,
                a.size,
                a.engine.as_deref(),
                yp,
            )?;
            rovibe_core::blender::prune_renders(&paths, cfg.blender.keep_renders);
            Ok(r)
        })
        .await?;
        render_result(&r)
    }

    #[tool(
        description = "SHOW the user images you made outside your 3D scene: VFX textures and flipbook sheets, QA \
contact sheets (wireframe, one colour per part), animation contact sheets. They go on RoVibe's Blender page next to \
your renders (transparent images on a dark grey) and come back to you. For your 3D scene use blender_render."
    )]
    async fn blender_show(
        &self,
        Parameters(a): Parameters<BlenderShowArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let (cfg, paths) = self.cfg_paths()?;
        let scene = blender_scene_name();
        let files: Vec<std::path::PathBuf> = a
            .files
            .iter()
            .map(|f| rovibe_core::util::expand_tilde(f))
            .collect();
        let r = blocking(move || {
            let r = rovibe_core::blender::show(&paths, &scene, &files, a.label.as_deref())?;
            rovibe_core::blender::prune_renders(&paths, cfg.blender.keep_renders);
            Ok(r)
        })
        .await?;
        render_result(&r)
    }

    #[tool(
        description = "LOOK at a 3D model of the asset library: RoVibe's Blender renders it alone and returns the \
images (iso and front by default). Use it before reusing a model, to check it is the right one, and after \
registering one. Does not touch your own scene."
    )]
    async fn blender_view_asset(
        &self,
        Parameters(a): Parameters<BlenderViewAssetArgs>,
    ) -> Result<rmcp::model::CallToolResult, String> {
        let file = self.asset_file(a.asset_id)?;
        let (cfg, paths) = self.cfg_paths()?;
        let scene = format!("{}-asset", blender_scene_name());
        let views = a
            .views
            .unwrap_or_else(|| vec!["iso".into(), "front".into()]);
        let r = blocking(move || {
            rovibe_core::blender::import(&cfg, &paths, &scene, &file, true)?;
            let r = rovibe_core::blender::render(&cfg, &paths, &scene, &views, None, None, None)?;
            rovibe_core::blender::prune_renders(&paths, cfg.blender.keep_renders);
            Ok(r)
        })
        .await?;
        render_result(&r)
    }

    #[tool(
        description = "Bring a model file or a library asset (asset_id) into your scene of RoVibe's Blender \
(clear: empty the scene first). Returns the new objects."
    )]
    async fn blender_import(
        &self,
        Parameters(a): Parameters<BlenderImportArgs>,
    ) -> Result<String, String> {
        let file = match (a.file, a.asset_id) {
            (Some(f), _) => rovibe_core::util::expand_tilde(&f),
            (None, Some(id)) => self.asset_file(id)?,
            (None, None) => return Err("give file or asset_id".into()),
        };
        let (cfg, paths) = self.cfg_paths()?;
        let scene = blender_scene_name();
        let clear = a.clear.unwrap_or(false);
        let objs =
            blocking(move || rovibe_core::blender::import(&cfg, &paths, &scene, &file, clear))
                .await?;
        to_text(&serde_json::json!({ "imported": objs }))
    }

    #[tool(
        description = "Save your scene of RoVibe's Blender to a file: .glb/.gltf (Roblox imports these), .fbx, \
.obj or .blend. Then register it with assets_register."
    )]
    async fn blender_export(
        &self,
        Parameters(a): Parameters<BlenderExportArgs>,
    ) -> Result<String, String> {
        let (cfg, paths) = self.cfg_paths()?;
        let scene = blender_scene_name();
        let file = rovibe_core::util::expand_tilde(&a.file);
        let v = blocking(move || rovibe_core::blender::export(&cfg, &paths, &scene, &file)).await?;
        to_text(&v)
    }

    #[tool(description = "Empty your scene of RoVibe's Blender.")]
    async fn blender_reset(&self) -> Result<String, String> {
        let (cfg, paths) = self.cfg_paths()?;
        let scene = blender_scene_name();
        blocking(move || rovibe_core::blender::reset(&cfg, &paths, &scene)).await?;
        Ok("scene emptied".into())
    }

    #[tool(
        description = "The game's live stats, computed by RoVibe from what its servers send (seconds old, not a \
day): players online now and peak, players and new players today, sessions, session length, playtime per player, \
bounce (new players gone within 60 s), D1/D7/D30 retention so far, today's funnels, events and economy. With `days`, the \
last N days with one line per day (trends, before/after a change). Use it right after a publish or a change to see its \
effect; it needs the game's Live module (rovibe-stats skill)."
    )]
    fn live_summary(&self, Parameters(a): Parameters<LiveSummaryArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let game = a
            .game
            .or_else(own_game)
            .ok_or("give a game (slug): this session was not started for one")?;
        let g = games::get(&ctx.db, &game).map_err(err)?;
        // Read the queue first unless the window (or `rovibe live watch`) just did.
        let t = now();
        let stale = rovibe_core::live::poll_state(&ctx.db, g.id)
            .map_err(err)?
            .is_none_or(|p| t - p.polled_at > 30);
        // Over several days, read the record the servers keep too (the days RoVibe was closed).
        if stale && g.universe_id.is_some() {
            let _ = rovibe_core::live::poll_games(
                &ctx.db,
                &ctx.paths,
                std::slice::from_ref(&g),
                a.days.is_some(),
            );
        }
        match a.days {
            Some(d) => rovibe_core::live::period_summary(&ctx.db, g.id, &g.name, now(), d),
            None => rovibe_core::live::summary(&ctx.db, g.id, &g.name, now()),
        }
        .map_err(err)
    }

    #[tool(
        description = "Script errors on the game's real servers, counted by its Live module (version 5 and later) \
and read with the live stats: most frequent first, with how many times, since when, and the file and line in the code \
folder when the map knows the script. Fix what players really hit, most frequent first; then check the count goes down."
    )]
    fn live_errors(&self, Parameters(a): Parameters<LiveErrorsArgs>) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let game = a
            .game
            .or_else(own_game)
            .ok_or("give a game (slug): this session was not started for one")?;
        let g = games::get(&ctx.db, &game).map_err(err)?;
        let t = now();
        let stale = rovibe_core::live::poll_state(&ctx.db, g.id)
            .map_err(err)?
            .is_none_or(|p| t - p.polled_at > 30);
        if stale && g.universe_id.is_some() {
            let _ =
                rovibe_core::live::poll_games(&ctx.db, &ctx.paths, std::slice::from_ref(&g), false);
        }
        let hours = a.hours.unwrap_or(24).clamp(1, 720);
        let since = (t - hours as i64 * 3600) as f64;
        let list = rovibe_core::live::errors(&ctx.db, g.id, since, 30).map_err(err)?;
        // Script names back to files, through the game map.
        let files: std::collections::BTreeMap<String, String> =
            rovibe_core::gamemap::get(&ctx.config, &ctx.paths, &g)
                .map(|m| m.scripts.into_iter().map(|s| (s.path, s.file)).collect())
                .unwrap_or_default();
        let version: Option<i64> = ctx
            .db
            .query_row(
                "SELECT MAX(module_version) FROM live_server WHERE game_id = ?1",
                [g.id],
                |r| r.get(0),
            )
            .unwrap_or(None);
        if list.is_empty() {
            return Ok(match version {
                Some(v) if v >= 5 => format!(
                    "No script error on {}'s servers in the last {hours} h.",
                    g.name
                ),
                Some(v) => format!(
                    "No error data: the servers run Live module version {v}; version 5 counts errors (RoVibe \
                     updates it in the code, then publish)."
                ),
                None => {
                    "No live data for this game yet (Live module not installed, or never read)."
                        .into()
                }
            });
        }
        let mut out = format!("Script errors on {}'s servers, last {hours} h:\n", g.name);
        for e in &list {
            let place = rovibe_core::checks::locate(&e.message, &files)
                .or_else(|| {
                    e.trace
                        .as_deref()
                        .and_then(|t| rovibe_core::checks::locate(&format!("{t}:"), &files))
                })
                .map(|(f, l)| format!("{f}:{l}"))
                .or_else(|| files.get(&e.script).cloned())
                .unwrap_or_else(|| e.script.clone());
            out.push_str(&format!(
                "- {}× {} — {} (in {} batch(es), last {} min ago)\n",
                e.count,
                e.message,
                place,
                e.batches,
                ((t as f64 - e.last_t) / 60.0).max(0.0).round()
            ));
        }
        Ok(out)
    }

    #[tool(
        description = "Players' feedback on the game (bug reports, suggestions, praise) sent through its Feedback \
module, newest first, with what was done with each (summary, priority, reply, reward, delivered), and the rewards \
the game lets a reply give. The developer may prefer not to read players' words: sort them for them \
(feedback_triage) and answer (feedback_reply)."
    )]
    fn feedback_list(&self, Parameters(a): Parameters<FeedbackListArgs>) -> Result<String, String> {
        use rovibe_core::feedback;
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let game = a
            .game
            .or_else(own_game)
            .ok_or("give a game (slug): this session was not started for one")?;
        let g = games::get(&ctx.db, &game).map_err(err)?;
        // New feedback arrives with the live stats: read them first unless that was just done.
        let stale = rovibe_core::live::poll_state(&ctx.db, g.id)
            .map_err(err)?
            .is_none_or(|p| now() - p.polled_at > 30);
        if stale && g.universe_id.is_some() {
            let _ =
                rovibe_core::live::poll_games(&ctx.db, &ctx.paths, std::slice::from_ref(&g), true);
        }
        let list = feedback::list(
            &ctx.db,
            &feedback::Filter {
                game_id: Some(g.id),
                status: Some(a.status.unwrap_or_else(|| "open".into())),
                kind: a.kind,
                limit: a.limit.unwrap_or(50).clamp(1, 200),
            },
        )
        .map_err(err)?;
        let out = serde_json::json!({
            "game": g.slug,
            "counts": feedback::counts(&ctx.db, Some(g.id)).map_err(err)?,
            "rewards": feedback::rewards(&ctx.db, g.id).map_err(err)?,
            "replies": if ctx.config.stats.feedback_agent_replies == "draft" {
                "your replies are kept as drafts for the developer to send"
            } else {
                "your replies go to the players at once"
            },
            "feedback": list,
        });
        to_text(&out)
    }

    #[tool(
        description = "Sort one player's feedback: a neutral one-line summary the developer reads instead of the \
player's words, a topic, a priority (1 urgent .. 3 low), what to do, and « ignored » for spam or insults. Marks it read."
    )]
    fn feedback_triage(
        &self,
        Parameters(a): Parameters<FeedbackTriageArgs>,
    ) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let f = rovibe_core::feedback::triage(
            &ctx.db,
            a.id,
            &rovibe_core::feedback::Triage {
                summary: a.summary,
                category: a.category,
                priority: a.priority,
                note: a.note,
                status: a.status,
            },
            &holder().label,
        )
        .map_err(err)?;
        Ok(format!("#{} {}", f.id, f.status))
    }

    #[tool(
        description = "Reply to a player's feedback, with an optional reward the game declared (small, and only \
for a useful bug report or a suggestion the game will use). The player's server hands it to the game on their next \
visit. Depending on the developer's setting, it goes to the player at once or waits as a draft for their yes; the \
answer says which."
    )]
    fn feedback_reply(
        &self,
        Parameters(a): Parameters<FeedbackReplyArgs>,
    ) -> Result<String, String> {
        let ctx = self
            .ctx
            .lock()
            .map_err(|_| "internal lock poisoned".to_string())?;
        let by = holder().label;
        let reward = a.reward.as_deref().map(|r| (r, a.amount));
        let done = rovibe_core::feedback::answer(&ctx, a.id, &a.text, reward, &by).map_err(err)?;
        Ok(if done.sent {
            format!("#{}: sent; the player gets it on their next visit", a.id)
        } else {
            format!(
                "#{}: kept as a draft; the developer sends it from RoVibe",
                a.id
            )
        })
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

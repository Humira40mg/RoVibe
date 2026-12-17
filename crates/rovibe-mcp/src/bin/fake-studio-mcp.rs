//! Test double of the Studio MCP server, used by `tests/locks_studio.rs` only (not installed).
//! State lives in `$FAKE_STUDIO_DIR`: `opened` holds the file open in "Studio" (written by the fake
//! launcher; a `roblox-studio:` link is a cloud place), `needs_user` makes `save_place` answer
//! NeedsUserAction, `saves` counts saves (`cloud_saves` those of a cloud place).
//!
//! Play tests (`tests/playtest.rs`): `playing` exists during a play test; `execute_luau` appends each
//! script to `luau.log` and answers like the real server would for RoVibe's scripts (a log history from
//! `logs_<Server|Client|Edit>.json`, the scenario's result from `scenario.json`); `screen_capture` returns
//! a tiny PNG. `studio_perf` and `studio_ui_check` get fixed measures and a fixed screen.

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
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

#[derive(Deserialize, JsonSchema)]
struct Luau {
    studio_id: String,
    datamodel_type: String,
    code: String,
}

#[derive(Deserialize, JsonSchema)]
struct Play {
    studio_id: String,
    is_start: bool,
}

#[derive(Deserialize, JsonSchema)]
struct Capture {
    studio_id: String,
    capture_id: String,
}

/// A 1×1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

#[tool_router]
impl Fake {
    #[tool(description = "run luau")]
    fn execute_luau(&self, Parameters(a): Parameters<Luau>) -> CallToolResult {
        use std::io::Write;
        let _ = a.studio_id;
        let mut log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join("luau.log"))
            .unwrap();
        let _ = writeln!(log, "--- {}\n{}", a.datamodel_type, a.code);
        let playing = self.dir.join("playing").exists();
        if a.datamodel_type != "Edit" && !playing {
            return CallToolResult::error(vec![ContentBlock::text("not in a play test")]);
        }
        let v = if a.code.contains("IsRunning") {
            serde_json::json!(true)
        } else if a.code.contains("GetLogHistory") {
            std::fs::read_to_string(self.dir.join(format!("logs_{}.json", a.datamodel_type)))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(serde_json::json!([]))
        } else if a.code.contains("__ITEMS") {
            serde_json::json!({ "updated": a.code.matches("\"p\":").count(), "created": 0, "skipped": [] })
        } else if a.code.contains("__scenario") {
            std::fs::read_to_string(self.dir.join("scenario.json"))
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .unwrap_or(serde_json::json!({ "ok": true, "message": "" }))
        } else if a.code.contains("UnreliableRemoteEvent") {
            serde_json::json!([{ "path": ["ReplicatedStorage", "Remotes", "Buy"], "class": "RemoteFunction" },
                               { "path": ["ReplicatedStorage", "Remotes", "Ping"], "class": "RemoteEvent" }])
        } else if a.code.contains("invokeErrors") {
            // The first remote's handler breaks: its errors appear in the server's Output.
            if let Ok(t) = std::fs::read_to_string(self.dir.join("fuzz_errors.json")) {
                std::fs::write(self.dir.join("logs_Server.json"), t).unwrap();
                let _ = std::fs::remove_file(self.dir.join("fuzz_errors.json"));
            }
            serde_json::json!({ "sent": 16, "refused": 0,
                "hung": if a.code.contains("\"Buy\"") { 1 } else { 0 }, "still_here": true })
        } else if a.code.contains("HeartbeatTime") {
            serde_json::json!({ "heartbeat_ms": [16.0, 17.0, 40.0], "physics_ms": [2.0, 3.0],
                "physics_fps": [60.0, 59.0], "memory_mb": 600.5, "categories": { "Script": 12.5 },
                "instances": 12000, "moving": 3, "contacts": 10, "players": 1 })
        } else if a.code.contains("RenderStepped") {
            serde_json::json!({ "frame_ms": [16.6, 16.7, 17.0], "render_cpu_ms": [5.0],
                "render_gpu_ms": [4.0], "drawcalls": 300, "triangles": 50000, "memory_mb": 900.0,
                "instances": 13000 })
        } else if a.code.contains("GetGuiInset") {
            serde_json::json!({ "viewport": [1280, 720], "inset": 58, "items": [
                { "p": "Shop.Frame.Buy", "c": "TextButton", "x": 100, "y": 300, "w": 30, "h": 30,
                  "button": true, "text": "Buy", "fits": true },
                { "p": "Hud.Title", "c": "TextLabel", "x": 1200, "y": 10, "w": 200, "h": 20,
                  "text": "Welcome", "fits": false } ] })
        } else if a.code.contains("GetPivot") {
            // studio_angles: the camera it found, the target and the names it sees.
            serde_json::json!({ "old": [0, 10, 20, 1, 0, 0, 0, 1, 0, 0, 0, 1],
                "labels": [{ "t": "Hull", "x": 0.5, "y": 0.6 }, { "t": "Mast", "x": 0.5, "y": 0.2 }],
                "names": ["Workspace.Boat"], "count": 1, "size": [4.0, 6.0, 12.0] })
        } else if a.code.contains("__labels(workspace") {
            serde_json::json!([{ "t": "Baseplate", "x": 0.5, "y": 0.9 }])
        } else if a.code.contains("LookVector") {
            serde_json::json!({ "p": [1, 2, 3], "l": [0, 0, 0] })
        } else {
            serde_json::json!(true)
        };
        // Like the real server, the return value comes as a quoted string.
        CallToolResult::success(vec![ContentBlock::text(
            serde_json::to_string(&format!("<<RV>>{v}<</RV>>")).unwrap(),
        )])
    }

    #[tool(description = "play")]
    fn start_stop_play(&self, Parameters(a): Parameters<Play>) -> String {
        let _ = a.studio_id;
        let f = self.dir.join("playing");
        if a.is_start {
            std::fs::write(&f, "1").unwrap();
        } else {
            let _ = std::fs::remove_file(&f);
        }
        "ok".into()
    }

    #[tool(description = "capture")]
    fn screen_capture(&self, Parameters(a): Parameters<Capture>) -> CallToolResult {
        use base64::Engine;
        let _ = (a.studio_id, a.capture_id);
        CallToolResult::success(vec![ContentBlock::image(
            base64::engine::general_purpose::STANDARD.encode(PNG),
            "image/png",
        )])
    }

    #[tool(description = "list")]
    fn list_roblox_studios(&self) -> String {
        let opened = std::fs::read_to_string(self.dir.join("opened")).unwrap_or_default();
        let studios: Vec<_> = opened
            .lines()
            .filter(|l| !l.is_empty())
            .enumerate()
            .map(|(i, f)| {
                // A cloud place: the launcher got `roblox-studio:…+universeId:U+placeId:P`.
                if let Some(link) = f.strip_prefix("roblox-studio:") {
                    let id = |k: &str| {
                        link.split('+')
                            .find_map(|p| p.strip_prefix(k))
                            .and_then(|v| v.parse::<i64>().ok())
                    };
                    return serde_json::json!({ "id": format!("studio-{i}"),
                        "name": format!("Game (placeId: {})", id("placeId:").unwrap_or(0)),
                        "mode": "Edit", "persistedToCloud": true,
                        "placeId": id("placeId:"), "universeId": id("universeId:") });
                }
                let name = f.rsplit('/').next().unwrap_or(f);
                serde_json::json!({ "id": format!("studio-{i}"), "name": name, "mode": "Edit",
                                    "persistedToCloud": false, "file": name })
            })
            .collect();
        serde_json::json!({ "studios": studios }).to_string()
    }

    /// Like the real server: a human summary, then the JSON.
    #[tool(description = "save")]
    fn save_place(&self, Parameters(a): Parameters<Id>) -> CallToolResult {
        let v = self.save(&a.studio_id);
        let summary = format!("{}: done.", v["status"].as_str().unwrap_or(""));
        CallToolResult::success(vec![
            ContentBlock::text(summary),
            ContentBlock::text(v.to_string()),
        ])
    }
}

impl Fake {
    fn save(&self, studio_id: &str) -> serde_json::Value {
        if self.dir.join("needs_user").exists() {
            return serde_json::json!({ "status": "NeedsUserAction", "message": "never saved" });
        }
        let opened = std::fs::read_to_string(self.dir.join("opened")).unwrap_or_default();
        let counter = if opened.starts_with("roblox-studio:") {
            "cloud_saves"
        } else {
            "saves"
        };
        let n: u32 = std::fs::read_to_string(self.dir.join(counter))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        std::fs::write(self.dir.join(counter), (n + 1).to_string()).unwrap();
        serde_json::json!({ "status": "Saved", "filePath": studio_id })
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

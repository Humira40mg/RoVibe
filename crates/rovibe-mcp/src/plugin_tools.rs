//! Tools that go through RoVibe's Studio plugin (core `studiobridge.rs`), for what Studio's MCP server
//! cannot do: a multiplayer test (`StudioTestService`, plugins only) and the world's differences.

use std::sync::Mutex;
use std::time::Duration;

use anyhow::Context;
use rovibe_core::util::now;
use rovibe_core::{Ctx, checks, journal, studiobridge};
use serde::Serialize;
use serde_json::{Value, json};

use crate::playtest::{self, own_session};
use crate::studio_client::StudioMcp;

/// The scenario around the agent's code: runs on the server of a multiplayer test started by the
/// plugin (only when the test's arguments carry the token), waits for the players, and ends the test
/// with its verdict and the server's errors.
const MULTI_WRAP: &str = r#"local StudioTestService = game:GetService("StudioTestService")
local args = StudioTestService:GetTestArgs()
if type(args) ~= "table" or args.rovibe ~= "__TOKEN" then
	return
end
local HttpService = game:GetService("HttpService")
local LogService = game:GetService("LogService")
local Players = game:GetService("Players")
local errors = {}
LogService.MessageOut:Connect(function(message, kind)
	if kind == Enum.MessageType.MessageError and #errors < 60 then
		table.insert(errors, string.sub(message, 1, 500))
	end
end)
local finished = false
local function finish(ok, message)
	if finished then
		return
	end
	finished = true
	StudioTestService:EndTest(HttpService:JSONEncode({
		ok = ok, message = message, players = #Players:GetPlayers(), errors = errors,
	}))
end
task.delay(__TIMEOUT, function()
	finish(false, "timed out after __TIMEOUT s")
end)
local t = os.clock()
while #Players:GetPlayers() < __PLAYERS and os.clock() - t < 60 do
	task.wait(0.2)
end
for _, p in Players:GetPlayers() do
	if not p.Character then
		p.CharacterAdded:Wait()
	end
end
local function __scenario()
__CODE
end
local ok, res = pcall(__scenario)
if not ok then
	finish(false, tostring(res))
elseif type(res) == "table" then
	finish(res.ok ~= false, tostring(res.message or ""))
elseif res == false then
	finish(false, "the scenario returned false")
else
	finish(true, res ~= nil and tostring(res) or "")
end"#;

fn plugin_ready(c: &Ctx) -> anyhow::Result<()> {
    let exe = std::env::current_exe().unwrap_or_else(|_| "rovibe".into());
    studiobridge::ensure_running(&c.config, &exe)?;
    if studiobridge::connected(&c.paths).is_none() {
        anyhow::bail!(
            "RoVibe's Studio plugin is not connected: the user installs it once with \
             `rovibe studio plugin install`, restarts Studio and allows it to reach 127.0.0.1"
        );
    }
    Ok(())
}

pub struct MultiArgs {
    pub players: u32,
    pub scenario: Option<String>,
    pub code: Option<String>,
    pub timeout: Option<u64>,
    pub sync_code: Option<bool>,
}

#[derive(Debug, Serialize)]
pub struct MultiReport {
    pub ok: bool,
    pub players: u32,
    pub joined: u32,
    pub message: String,
    pub errors: Vec<String>,
}

pub fn multi_text(r: &MultiReport, scenario: &str) -> String {
    let mut out = format!(
        "{} — {} players asked, {} joined, scenario {scenario}",
        if r.ok { "PASSED" } else { "FAILED" },
        r.players,
        r.joined
    );
    if !r.message.is_empty() {
        out.push_str(&format!(": {}", r.message));
    }
    if !r.errors.is_empty() {
        out.push_str(&format!("\nServer errors ({}):", r.errors.len()));
        for e in r.errors.iter().take(20) {
            out.push_str(&format!("\n- {e}"));
        }
    }
    out
}

pub async fn studio_multiplayer_test(ctx: &Mutex<Ctx>, a: MultiArgs) -> anyhow::Result<String> {
    let s = own_session(ctx)?;
    anyhow::ensure!(
        (1..=8).contains(&a.players),
        "players: 1 to 8 (Studio's limit)"
    );
    let (name, code) = playtest::scenario_code(
        &s,
        &playtest::TestArgs {
            scenario: a.scenario.clone(),
            code: a.code.clone(),
            seconds: None,
            capture: None,
            sync_code: None,
        },
    )?
    .context(
        "give a scenario (a file of tests/) or code: it runs on the server once the players are in",
    )?;
    let timeout = a.timeout.unwrap_or(60).clamp(10, 600);
    {
        let c = ctx
            .lock()
            .map_err(|_| anyhow::anyhow!("internal lock poisoned"))?;
        plugin_ready(&c)?;
    }
    let items = match &s.root {
        Some(r) => playtest::project_scripts(ctx, r).unwrap_or_default(),
        None => vec![],
    };
    let files = checks::script_files(&items);
    if a.sync_code.unwrap_or(true) && s.kind != "cloud" && !items.is_empty() {
        if let Some(r) = &s.root {
            let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;
            let synced = playtest::sync_code(&m, &s.studio_id, r, &items).await;
            m.close().await;
            synced?;
        }
    }
    let token = format!("rv{}{}", now(), std::process::id());
    let source = MULTI_WRAP
        .replace("__TOKEN", &token)
        .replace("__TIMEOUT", &timeout.to_string())
        .replace("__PLAYERS", &a.players.to_string())
        .replace("__CODE", &code);
    let paths = ctx
        .lock()
        .map_err(|_| anyhow::anyhow!("internal lock poisoned"))?
        .paths
        .clone();
    let id = studiobridge::submit(
        &paths,
        "multiplayer",
        json!({ "players": a.players, "source": source, "token": token }),
    )?;
    let p2 = paths.clone();
    let answer = tokio::task::spawn_blocking(move || {
        studiobridge::wait(&p2, &id, Duration::from_secs(timeout + 180))
    })
    .await??;
    if answer["ok"] != json!(true) {
        anyhow::bail!(
            "the plugin could not run the test: {}",
            answer["error"].as_str().unwrap_or("no reason given")
        );
    }
    let v: Value = answer["value"]
        .as_str()
        .and_then(|t| serde_json::from_str(t).ok())
        .unwrap_or(Value::Null);
    let errors: Vec<String> = v["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|e| match checks::locate(e, &files) {
            Some((f, l)) => format!("{f}:{l}: {e}"),
            None => e.to_string(),
        })
        .collect();
    let r = MultiReport {
        ok: v["ok"] == json!(true) && errors.is_empty(),
        players: a.players,
        joined: v["players"].as_u64().unwrap_or(0) as u32,
        message: if v.is_null() {
            "the test ended without the scenario's verdict (stopped by hand?)".into()
        } else {
            v["message"].as_str().unwrap_or_default().to_string()
        },
        errors,
    };
    let text = multi_text(&r, &name);
    let dir = s.captures.join("tests");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!(
        "{}-multiplayer.json",
        rovibe_core::util::stamp(now())
    ));
    std::fs::write(&file, serde_json::to_string_pretty(&r)?)?;
    let c = ctx
        .lock()
        .map_err(|_| anyhow::anyhow!("internal lock poisoned"))?;
    if let Some(agent) = std::env::var("ROVIBE_AGENT_ID")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
    {
        checks::record_test(
            &c.paths,
            agent,
            checks::Proof {
                at: now(),
                ok: r.ok,
                summary: text.lines().next().unwrap_or_default().to_string(),
                file: Some(file.to_string_lossy().into_owned()),
            },
        )?;
    }
    let _ = journal::log(
        &c.db,
        &crate::agent_label(),
        Some(s.game.id),
        "studio.multiplayer",
        &json!({ "players": a.players, "ok": r.ok, "file": file }),
    );
    Ok(format!("{text}\nReport: {}", file.display()))
}

pub fn diff_text(v: &Value) -> String {
    let n = |k: &str| v[k].as_u64().unwrap_or(0);
    let mut out = format!(
        "{} added, {} removed, {} changed ({} instances looked at).",
        n("added_count"),
        n("removed_count"),
        n("changed_count"),
        n("count")
    );
    let list = |out: &mut String, title: &str, k: &str, sign: char| {
        let items: Vec<&str> = v[k]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        if items.is_empty() {
            return;
        }
        out.push_str(&format!("\n\n{title}:"));
        for i in items.iter().take(80) {
            out.push_str(&format!("\n{sign} {i}"));
        }
        if items.len() > 80 {
            out.push_str(&format!("\n… {} more", items.len() - 80));
        }
    };
    list(&mut out, "Added", "added", '+');
    list(&mut out, "Removed", "removed", '-');
    let changed: Vec<&Value> = v["changed"].as_array().into_iter().flatten().collect();
    if !changed.is_empty() {
        out.push_str("\n\nChanged:");
        for c in changed.iter().take(80) {
            let what: Vec<&str> = c["what"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            out.push_str(&format!(
                "\n~ {} ({})",
                c["path"].as_str().unwrap_or_default(),
                what.join(", ")
            ));
        }
        if changed.len() > 80 {
            out.push_str(&format!("\n… {} more", changed.len() - 80));
        }
    }
    out
}

pub async fn studio_world_diff(
    ctx: &Mutex<Ctx>,
    action: &str,
    name: Option<String>,
) -> anyhow::Result<String> {
    let s = own_session(ctx)?;
    let paths = {
        let c = ctx
            .lock()
            .map_err(|_| anyhow::anyhow!("internal lock poisoned"))?;
        plugin_ready(&c)?;
        c.paths.clone()
    };
    let kind = match action {
        "snapshot" => "snapshot",
        "diff" => "diff",
        _ => anyhow::bail!("action: snapshot or diff"),
    };
    let name = name.unwrap_or_else(|| s.game.slug.clone());
    let id = studiobridge::submit(&paths, kind, json!({ "name": name }))?;
    let v = tokio::task::spawn_blocking(move || {
        studiobridge::wait(&paths, &id, Duration::from_secs(180))
    })
    .await??;
    if v["ok"] != json!(true) {
        anyhow::bail!("{}", v["error"].as_str().unwrap_or("the plugin failed"));
    }
    Ok(if kind == "snapshot" {
        format!(
            "Snapshot « {name} » taken: {} instances. Make your changes, then call studio_world_diff with action diff.",
            v["count"].as_u64().unwrap_or(0)
        )
    } else {
        format!("Since snapshot « {name} »: {}", diff_text(&v))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts() {
        let r = MultiReport {
            ok: false,
            players: 4,
            joined: 4,
            message: "two players got the same spawn".into(),
            errors: vec!["src/server/Spawn.server.luau:3: boom".into()],
        };
        let t = multi_text(&r, "spawns");
        assert!(
            t.starts_with("FAILED — 4 players asked, 4 joined, scenario spawns: two players"),
            "{t}"
        );
        assert!(t.contains("- src/server/Spawn.server.luau:3: boom"));
        let v = json!({ "count": 10, "added_count": 1, "removed_count": 1, "changed_count": 1,
            "added": ["Workspace.Lamp (Part)"], "removed": ["Workspace.Old (Part)"],
            "changed": [{ "path": "Workspace.Door", "what": ["position", "look"] }] });
        let t = diff_text(&v);
        assert!(
            t.starts_with("1 added, 1 removed, 1 changed (10 instances looked at)."),
            "{t}"
        );
        assert!(t.contains("Added:\n+ Workspace.Lamp (Part)"), "{t}");
        assert!(t.contains("Removed:\n- Workspace.Old (Part)"), "{t}");
        assert!(t.contains("~ Workspace.Door (position, look)"), "{t}");
    }
}

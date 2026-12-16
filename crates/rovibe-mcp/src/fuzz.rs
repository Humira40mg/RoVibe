//! `studio_fuzz_remotes`: during a play test, the player's client sends every remote of the game the
//! inputs a cheater would (nothing, NaN, infinities, negative numbers, huge strings, deep tables, wrong
//! types, instances), one remote at a time, and RoVibe reads the server's Output after each: a handler
//! that errors on bad input did not check it, and one that hangs a `RemoteFunction` blocks the player.
//!
//! It only runs in a play test of the place the agent opened (never in a live game), through the Studio
//! MCP server like `studio_test`.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

use rovibe_core::util::{now, stamp};
use rovibe_core::{Ctx, checks, journal};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::playtest::{self, eval, own_session, start_play};
use crate::studio_client::StudioMcp;

/// Remotes tried in one run.
pub const MAX_REMOTES: usize = 40;

const LIST_LUA: &str = r#"local out = {}
local function scan(root)
	for _, d in root:GetDescendants() do
		if #out >= __MAX then
			return
		end
		if d:IsA("RemoteEvent") or d:IsA("UnreliableRemoteEvent") or d:IsA("RemoteFunction") then
			local segs = {}
			local p = d
			while p and p ~= game do
				table.insert(segs, 1, p.Name)
				p = p.Parent
			end
			table.insert(out, { path = segs, class = d.ClassName })
		end
	end
end
scan(game:GetService("ReplicatedStorage"))
scan(workspace)
return out"#;

/// Sends the bad inputs to one remote. `__SEGS` is a JSON array of names from `game`.
const FIRE_LUA: &str = r#"local HttpService = game:GetService("HttpService")
local segs = HttpService:JSONDecode(__SEGS)
local r = game
for _, n in segs do
	r = r and r:FindFirstChild(n)
end
if not r then
	return { missing = true }
end
local deep = {}
local cur = deep
for _ = 1, 40 do
	cur.x = {}
	cur = cur.x
end
local payloads = {
	{},
	{ nil, nil },
	{ 0 / 0 },
	{ math.huge },
	{ -math.huge },
	{ -1 },
	{ 1e308 },
	{ string.rep("x", 60000) },
	{ deep },
	{ { 1, 2, 3, n = 4 } },
	{ workspace },
	{ Vector3.new(0 / 0, 0, 0) },
	{ "x", "x", "x", "x" },
	{ {}, {}, {} },
	{ true, false },
	{ -99999999, "", {} },
}
local sent, refused, hung, invokeErrors = 0, 0, 0, {}
for _, args in payloads do
	if r:IsA("RemoteFunction") then
		local done = false
		task.spawn(function()
			local ok, e = pcall(function()
				return r:InvokeServer(table.unpack(args, 1, 4))
			end)
			done = true
			if not ok then
				table.insert(invokeErrors, string.sub(tostring(e), 1, 200))
			end
		end)
		local t = os.clock()
		while not done and os.clock() - t < 3 do
			task.wait(0.05)
		end
		if not done then
			hung += 1
		end
		sent += 1
	else
		local ok = pcall(function()
			r:FireServer(table.unpack(args, 1, 4))
		end)
		if ok then
			sent += 1
		else
			refused += 1
		end
	end
	task.wait(0.05)
end
task.wait(0.4)
local Players = game:GetService("Players")
return { sent = sent, refused = refused, hung = hung, invoke_errors = invokeErrors,
	still_here = Players.LocalPlayer.Parent ~= nil }"#;

#[derive(Debug, Clone, Deserialize)]
struct Found {
    path: Vec<String>,
    class: String,
}

/// What one remote did with bad input.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RemoteResult {
    pub remote: String,
    pub class: String,
    pub sent: u32,
    /// Payloads the client could not even send (Roblox refuses them before the server).
    pub refused: u32,
    /// `RemoteFunction` calls that did not answer within 3 s.
    pub hung: u32,
    pub server_errors: Vec<playtest::StudioProblem>,
    /// The player was kicked or left during this remote.
    pub kicked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl RemoteResult {
    pub fn weak(&self) -> bool {
        !self.server_errors.is_empty() || self.hung > 0 || self.error.is_some()
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct FuzzArgs {
    /// Only remotes whose path contains one of these words.
    pub only: Vec<String>,
    pub sync_code: Option<bool>,
}

fn dotted(p: &[String]) -> String {
    p.join(".")
}

/// The report's text.
pub fn fuzz_text(results: &[RemoteResult], skipped: usize) -> String {
    let weak: Vec<&RemoteResult> = results.iter().filter(|r| r.weak()).collect();
    let mut out = format!(
        "{} remote(s) tried with bad input: {} let it through badly.",
        results.len(),
        weak.len()
    );
    if skipped > 0 {
        out.push_str(&format!(
            " {skipped} more not tried (limit {MAX_REMOTES}): use `only`."
        ));
    }
    for r in &weak {
        out.push_str(&format!("\n\n{} ({})", r.remote, r.class));
        if let Some(e) = &r.error {
            out.push_str(&format!("\n- could not test it: {e}"));
        }
        if r.hung > 0 {
            out.push_str(&format!(
                "\n- {} call(s) never answered: the handler yields or errors without returning, and the player waits",
                r.hung
            ));
        }
        for p in &r.server_errors {
            let at = match (&p.file, p.line) {
                (Some(f), Some(l)) => format!(" ({f}:{l})"),
                _ => String::new(),
            };
            out.push_str(&format!(
                "\n- server error{at}{}: {}",
                if p.count > 1 {
                    format!(" ×{}", p.count)
                } else {
                    String::new()
                },
                p.message.lines().next().unwrap_or_default()
            ));
        }
        if r.kicked {
            out.push_str("\n- the player was gone afterwards");
        }
    }
    if !weak.is_empty() {
        out.push_str(
            "\n\nCheck every argument a client sends (typeof, ranges, NaN with `x ~= x`, string length, \
             what the player may do) before using it, and answer every RemoteFunction call.",
        );
    }
    let fine: Vec<&str> = results
        .iter()
        .filter(|r| !r.weak())
        .map(|r| r.remote.as_str())
        .collect();
    if !fine.is_empty() {
        out.push_str(&format!("\n\nHeld: {}.", fine.join(", ")));
    }
    out
}

pub async fn studio_fuzz_remotes(ctx: &Mutex<Ctx>, a: FuzzArgs) -> anyhow::Result<String> {
    let s = own_session(ctx)?;
    let items = match &s.root {
        Some(r) => playtest::project_scripts(ctx, r).unwrap_or_default(),
        None => vec![],
    };
    let files = checks::script_files(&items);
    let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;
    if a.sync_code.unwrap_or(true) && s.kind != "cloud" && !items.is_empty() {
        if let Some(r) = &s.root {
            playtest::sync_code(&m, &s.studio_id, r, &items).await?;
        }
    }
    let run = async {
        start_play(&m, &s.studio_id).await?;
        let found: Vec<Found> = {
            let v = eval(
                &m,
                &s.studio_id,
                "Client",
                &LIST_LUA.replace("__MAX", "500"),
                Duration::from_secs(30),
            )
            .await?;
            if v.as_object().is_some_and(|o| o.is_empty()) {
                vec![]
            } else {
                serde_json::from_value(v)?
            }
        };
        let wanted: Vec<Found> = found
            .into_iter()
            .filter(|f| {
                a.only.is_empty() || {
                    let p = dotted(&f.path).to_lowercase();
                    a.only.iter().any(|w| p.contains(&w.to_lowercase()))
                }
            })
            .collect();
        let skipped = wanted.len().saturating_sub(MAX_REMOTES);
        // What the server's Output already holds is not this run's.
        let mut seen: BTreeSet<(String, String)> = playtest::server_log(&m, &s.studio_id)
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|e| (e.0, e.1.clone()))
            .collect();
        let mut results = vec![];
        for f in wanted.into_iter().take(MAX_REMOTES) {
            let segs = serde_json::to_string(&f.path)?;
            let code = FIRE_LUA.replace("__SEGS", &playtest::long_string(&segs));
            let mut r = RemoteResult {
                remote: dotted(&f.path),
                class: f.class.clone(),
                sent: 0,
                refused: 0,
                hung: 0,
                server_errors: vec![],
                kicked: false,
                error: None,
            };
            match eval(&m, &s.studio_id, "Client", &code, Duration::from_secs(120)).await {
                Ok(v) => {
                    r.sent = v["sent"].as_u64().unwrap_or(0) as u32;
                    r.refused = v["refused"].as_u64().unwrap_or(0) as u32;
                    r.hung = v["hung"].as_u64().unwrap_or(0) as u32;
                    r.kicked = v["still_here"] == json!(false);
                    if v["missing"] == json!(true) {
                        r.error = Some("gone before it was tried".into());
                    }
                }
                Err(e) => r.error = Some(format!("{e:#}")),
            }
            let entries: Vec<_> = playtest::server_log(&m, &s.studio_id)
                .await
                .unwrap_or_default()
                .into_iter()
                .filter(|e| seen.insert((e.0.clone(), e.1.clone())))
                .map(|e| e.2)
                .collect();
            r.server_errors = playtest::server_problems(&entries, &files)
                .into_iter()
                .filter(|p| p.kind == "error")
                .collect();
            let kicked = r.kicked;
            results.push(r);
            if kicked {
                break;
            }
        }
        Ok::<_, anyhow::Error>((results, skipped))
    }
    .await;
    let _ = m.play(&s.studio_id, false).await;
    m.close().await;
    let (results, skipped) = run?;
    let text = fuzz_text(&results, skipped);
    let dir = s.captures.join("fuzz");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{}.json", stamp(now())));
    std::fs::write(&file, serde_json::to_string_pretty(&results)?)?;
    {
        let c = ctx
            .lock()
            .map_err(|_| anyhow::anyhow!("internal lock poisoned"))?;
        let _ = journal::log(
            &c.db,
            &crate::agent_label(),
            Some(s.game.id),
            "studio.fuzz",
            &json!({
                "remotes": results.len(),
                "weak": results.iter().filter(|r| r.weak()).count(),
                "file": file,
            }),
        );
    }
    Ok(format!("{text}\n\nSaved in {}.", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_weak_remotes() {
        let r = vec![
            RemoteResult {
                remote: "ReplicatedStorage.Remotes.Buy".into(),
                class: "RemoteFunction".into(),
                sent: 16,
                refused: 0,
                hung: 2,
                server_errors: vec![playtest::StudioProblem {
                    context: "server".into(),
                    kind: "error".into(),
                    message: "attempt to compare number and nil".into(),
                    file: Some("src/server/Shop.server.luau".into()),
                    line: Some(12),
                    count: 3,
                }],
                kicked: false,
                error: None,
            },
            RemoteResult {
                remote: "ReplicatedStorage.Remotes.Ping".into(),
                class: "RemoteEvent".into(),
                sent: 14,
                refused: 2,
                hung: 0,
                server_errors: vec![],
                kicked: false,
                error: None,
            },
        ];
        let t = fuzz_text(&r, 0);
        assert!(
            t.starts_with("2 remote(s) tried with bad input: 1 let it through badly."),
            "{t}"
        );
        assert!(t.contains("(src/server/Shop.server.luau:12) ×3"), "{t}");
        assert!(t.contains("2 call(s) never answered"), "{t}");
        assert!(t.contains("Held: ReplicatedStorage.Remotes.Ping."), "{t}");
    }
}

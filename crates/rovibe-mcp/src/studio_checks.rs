//! Performance and interface checks during a play test, through the Studio MCP server:
//!
//! - `studio_perf`: measures the server (heartbeat, physics, memory by category, instances, network) and
//!   the client (frame time, render CPU and GPU, draw calls, triangles, memory) for a few seconds, compares
//!   with the game's last measurement and says what got worse.
//! - `studio_ui_check`: looks at every visible element of the player's screen: off the screen, text that
//!   does not fit, buttons too small to touch, buttons under Roblox's top bar, buttons covering each other.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::Context;
use rovibe_core::util::{now, stamp};
use rovibe_core::{Ctx, journal};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::playtest::{self, eval, own_session, start_play};
use crate::studio_client::StudioMcp;

// ---------------------------------------------------------------------------------------------
// Performance

const PERF_SERVER_LUA: &str = r#"local Stats = game:GetService("Stats")
local hb, phys, fps = {}, {}, {}
for _ = 1, __SECONDS do
	task.wait(1)
	table.insert(hb, Stats.HeartbeatTime * 1000)
	table.insert(phys, Stats.PhysicsStepTime * 1000)
	table.insert(fps, workspace:GetRealPhysicsFPS())
end
local cats = {}
for _, tag in Enum.DeveloperMemoryTag:GetEnumItems() do
	local ok, mb = pcall(function()
		return Stats:GetMemoryUsageMbForTag(tag)
	end)
	if ok and type(mb) == "number" and mb >= 1 then
		cats[tag.Name] = math.floor(mb * 10) / 10
	end
end
return {
	heartbeat_ms = hb, physics_ms = phys, physics_fps = fps,
	memory_mb = Stats:GetTotalMemoryUsageMb(), categories = cats,
	instances = Stats.InstanceCount, primitives = Stats.PrimitivesCount,
	moving = Stats.MovingPrimitivesCount, contacts = Stats.ContactsCount,
	send_kbps = Stats.DataSendKbps, receive_kbps = Stats.DataReceiveKbps,
	players = #game:GetService("Players"):GetPlayers(),
}"#;

const PERF_CLIENT_LUA: &str = r#"local Stats = game:GetService("Stats")
local RunService = game:GetService("RunService")
local frames, cpu, gpu = {}, {}, {}
local stop = os.clock() + __SECONDS
local nextSample = os.clock() + 1
while os.clock() < stop do
	table.insert(frames, RunService.RenderStepped:Wait() * 1000)
	if os.clock() >= nextSample then
		nextSample += 1
		table.insert(cpu, Stats.RenderCPUFrameTime * 1000)
		table.insert(gpu, Stats.RenderGPUFrameTime * 1000)
	end
end
return {
	frame_ms = frames, render_cpu_ms = cpu, render_gpu_ms = gpu,
	drawcalls = Stats.SceneDrawcallCount, triangles = Stats.SceneTriangleCount,
	ui_drawcalls = Stats.UI2DDrawcallCount, memory_mb = Stats:GetTotalMemoryUsageMb(),
	instances = Stats.InstanceCount, receive_kbps = Stats.DataReceiveKbps,
}"#;

/// avg, p95 and max of samples.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Spread {
    pub avg: f64,
    pub p95: f64,
    pub max: f64,
}

pub fn spread(v: &Value) -> Spread {
    let mut xs: Vec<f64> = v
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_f64)
        .filter(|x| x.is_finite())
        .collect();
    if xs.is_empty() {
        return Spread::default();
    }
    xs.sort_by(|a, b| a.total_cmp(b));
    let n = xs.len();
    let r = |x: f64| (x * 10.0).round() / 10.0;
    Spread {
        avg: r(xs.iter().sum::<f64>() / n as f64),
        p95: r(xs[((n as f64 * 0.95).ceil() as usize).clamp(1, n) - 1]),
        max: r(xs[n - 1]),
    }
}

/// One measurement, kept in `captures/perf/`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Perf {
    pub at: i64,
    pub seconds: u64,
    pub server_heartbeat_ms: Spread,
    pub server_physics_ms: Spread,
    pub physics_fps: Spread,
    pub server_memory_mb: f64,
    pub server_memory: std::collections::BTreeMap<String, f64>,
    pub server_instances: i64,
    pub moving_parts: i64,
    pub contacts: i64,
    pub send_kbps: f64,
    pub client_frame_ms: Spread,
    pub render_cpu_ms: Spread,
    pub render_gpu_ms: Spread,
    pub drawcalls: i64,
    pub triangles: i64,
    pub client_memory_mb: f64,
    pub client_instances: i64,
    pub client_error: Option<String>,
}

pub fn perf_of(server: &Value, client: Option<&Value>, seconds: u64) -> Perf {
    let mut p = Perf {
        at: now(),
        seconds,
        server_heartbeat_ms: spread(&server["heartbeat_ms"]),
        server_physics_ms: spread(&server["physics_ms"]),
        physics_fps: spread(&server["physics_fps"]),
        server_memory_mb: server["memory_mb"].as_f64().unwrap_or(0.0).round(),
        server_memory: server["categories"]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter_map(|(k, v)| v.as_f64().map(|x| (k.clone(), x)))
                    .collect()
            })
            .unwrap_or_default(),
        server_instances: server["instances"].as_i64().unwrap_or(0),
        moving_parts: server["moving"].as_i64().unwrap_or(0),
        contacts: server["contacts"].as_i64().unwrap_or(0),
        send_kbps: (server["send_kbps"].as_f64().unwrap_or(0.0) * 10.0).round() / 10.0,
        ..Perf::default()
    };
    if let Some(c) = client {
        p.client_frame_ms = spread(&c["frame_ms"]);
        p.render_cpu_ms = spread(&c["render_cpu_ms"]);
        p.render_gpu_ms = spread(&c["render_gpu_ms"]);
        p.drawcalls = c["drawcalls"].as_i64().unwrap_or(0);
        p.triangles = c["triangles"].as_i64().unwrap_or(0);
        p.client_memory_mb = c["memory_mb"].as_f64().unwrap_or(0.0).round();
        p.client_instances = c["instances"].as_i64().unwrap_or(0);
    }
    p
}

/// Problems on their own and compared with the last measurement (None: the first one).
pub fn perf_findings(p: &Perf, last: Option<&Perf>) -> Vec<String> {
    let mut out = vec![];
    // A little over 16.7 ms is timer jitter, not a slow server.
    if p.server_heartbeat_ms.avg > 18.0 {
        out.push(format!(
            "the server runs below 60 Hz: heartbeat {} ms on average (scripts or physics too heavy)",
            p.server_heartbeat_ms.avg
        ));
    }
    if p.physics_fps.avg > 0.0 && p.physics_fps.avg < 55.0 {
        out.push(format!(
            "physics at {} steps/s (60 expected): too many moving or touching parts",
            p.physics_fps.avg
        ));
    }
    if p.client_error.is_none() && p.client_frame_ms.avg > 0.0 {
        if p.client_frame_ms.avg > 18.0 {
            out.push(format!(
                "the client draws below 55 FPS here: {} ms per frame on average",
                p.client_frame_ms.avg
            ));
        } else if p.client_frame_ms.p95 > 33.4 {
            out.push(format!(
                "the client stutters: 5 % of frames take more than {} ms",
                p.client_frame_ms.p95
            ));
        }
        if p.drawcalls > 1500 {
            out.push(format!(
                "{} draw calls: heavy for phones (aim below 1 000)",
                p.drawcalls
            ));
        }
        if p.triangles > 2_000_000 {
            out.push(format!(
                "{} triangles on screen: heavy for phones",
                p.triangles
            ));
        }
        if p.client_memory_mb > 1500.0 {
            out.push(format!(
                "the client uses {} MB: phones with 3 GB may close the game",
                p.client_memory_mb
            ));
        }
    }
    if let Some(l) = last {
        let worse = |name: &str, now: f64, before: f64, min_delta: f64| -> Option<String> {
            (before > 0.0 && now > before * 1.2 && now - before >= min_delta).then(|| {
                format!(
                    "{name}: {now} (was {before}, +{} %)",
                    ((now / before - 1.0) * 100.0).round()
                )
            })
        };
        let mut regress = vec![
            worse(
                "server heartbeat ms",
                p.server_heartbeat_ms.avg,
                l.server_heartbeat_ms.avg,
                1.0,
            ),
            worse(
                "server physics ms",
                p.server_physics_ms.avg,
                l.server_physics_ms.avg,
                1.0,
            ),
            worse(
                "server memory MB",
                p.server_memory_mb,
                l.server_memory_mb,
                50.0,
            ),
            worse(
                "server instances",
                p.server_instances as f64,
                l.server_instances as f64,
                1000.0,
            ),
        ];
        if p.client_error.is_none() && l.client_error.is_none() {
            regress.extend([
                worse(
                    "client frame ms",
                    p.client_frame_ms.avg,
                    l.client_frame_ms.avg,
                    1.0,
                ),
                worse("draw calls", p.drawcalls as f64, l.drawcalls as f64, 100.0),
                worse(
                    "triangles",
                    p.triangles as f64,
                    l.triangles as f64,
                    100_000.0,
                ),
                worse(
                    "client memory MB",
                    p.client_memory_mb,
                    l.client_memory_mb,
                    50.0,
                ),
            ]);
        }
        for r in regress.into_iter().flatten() {
            out.push(format!("worse than the last measurement: {r}"));
        }
    }
    out
}

pub fn perf_text(p: &Perf, last: Option<&Perf>, findings: &[String]) -> String {
    let mut out = format!(
        "{} s of play.\nServer: heartbeat {} ms (p95 {}), physics {} ms at {} steps/s, {} MB, {} instances, {} moving parts, {} contacts, sends {} kB/s.\n",
        p.seconds,
        p.server_heartbeat_ms.avg,
        p.server_heartbeat_ms.p95,
        p.server_physics_ms.avg,
        p.physics_fps.avg,
        p.server_memory_mb,
        p.server_instances,
        p.moving_parts,
        p.contacts,
        p.send_kbps
    );
    let mut cats: Vec<(&String, &f64)> = p.server_memory.iter().collect();
    cats.sort_by(|a, b| b.1.total_cmp(a.1));
    if !cats.is_empty() {
        out.push_str(&format!(
            "Server memory: {}.\n",
            cats.iter()
                .take(6)
                .map(|(k, v)| format!("{k} {v} MB"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    match &p.client_error {
        Some(e) => out.push_str(&format!("Client: not measured ({e}).\n")),
        None => out.push_str(&format!(
            "Client: {} ms per frame (p95 {}, max {}), render CPU {} ms, GPU {} ms, {} draw calls, {} triangles, {} MB, {} instances.\n",
            p.client_frame_ms.avg,
            p.client_frame_ms.p95,
            p.client_frame_ms.max,
            p.render_cpu_ms.avg,
            p.render_gpu_ms.avg,
            p.drawcalls,
            p.triangles,
            p.client_memory_mb,
            p.client_instances
        )),
    }
    out.push_str("Measured in Studio on this computer: compare with earlier measurements, not with phones.\n");
    if last.is_none() {
        out.push_str("First measurement of this game: the next ones are compared with it.\n");
    }
    if findings.is_empty() {
        out.push_str("Nothing worrying.\n");
    } else {
        for f in findings {
            out.push_str(&format!("- {f}\n"));
        }
    }
    out
}

fn perf_dir(s: &playtest::Session) -> PathBuf {
    s.captures.join("perf")
}

#[derive(Debug, Clone, Deserialize)]
pub struct PerfArgs {
    pub seconds: Option<u64>,
    pub sync_code: Option<bool>,
}

pub async fn studio_perf(ctx: &Mutex<Ctx>, a: PerfArgs) -> anyhow::Result<String> {
    let s = own_session(ctx)?;
    let seconds = a.seconds.unwrap_or(20).clamp(5, 60);
    let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;
    if a.sync_code.unwrap_or(true) && s.kind != "cloud" {
        if let Some(r) = &s.root {
            let items = playtest::project_scripts(ctx, r).unwrap_or_default();
            if !items.is_empty() {
                playtest::sync_code(&m, &s.studio_id, r, &items).await?;
            }
        }
    }
    let run = async {
        start_play(&m, &s.studio_id).await?;
        let t = Duration::from_secs(seconds + 60);
        let server = eval(
            &m,
            &s.studio_id,
            "Server",
            &PERF_SERVER_LUA.replace("__SECONDS", &seconds.to_string()),
            t,
        )
        .await?;
        let client_s = seconds.min(10);
        let client = eval(
            &m,
            &s.studio_id,
            "Client",
            &PERF_CLIENT_LUA.replace("__SECONDS", &client_s.to_string()),
            Duration::from_secs(client_s + 60),
        )
        .await;
        Ok::<_, anyhow::Error>((server, client))
    }
    .await;
    let _ = m.play(&s.studio_id, false).await;
    m.close().await;
    let (server, client) = run?;
    let mut p = perf_of(&server, client.as_ref().ok(), seconds);
    if let Err(e) = &client {
        p.client_error = Some(format!("{e:#}"));
    }
    let dir = perf_dir(&s);
    std::fs::create_dir_all(&dir)?;
    let last: Option<Perf> = std::fs::read_to_string(dir.join("last.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let findings = perf_findings(&p, last.as_ref());
    let text = perf_text(&p, last.as_ref(), &findings);
    let file = dir.join(format!("{}.json", stamp(now())));
    std::fs::write(&file, serde_json::to_string_pretty(&p)?)?;
    std::fs::write(dir.join("last.json"), serde_json::to_string_pretty(&p)?)?;
    {
        let c = ctx
            .lock()
            .map_err(|_| anyhow::anyhow!("internal lock poisoned"))?;
        let _ = journal::log(
            &c.db,
            &crate::agent_label(),
            Some(s.game.id),
            "studio.perf",
            &json!({ "findings": findings.len(), "file": file }),
        );
    }
    Ok(format!("{text}Saved in {}.", file.display()))
}

// ---------------------------------------------------------------------------------------------
// Interface

const UI_LUA: &str = r#"local Players = game:GetService("Players")
local GuiService = game:GetService("GuiService")
local player = Players.LocalPlayer
local pg = player:WaitForChild("PlayerGui", 15)
task.wait(__WAIT)
local vp = workspace.CurrentCamera.ViewportSize
local inset = GuiService:GetGuiInset()
local out = { viewport = { vp.X, vp.Y }, inset = inset.Y, items = {} }
local function shown(g)
	local p = g
	while p and p ~= pg do
		if p:IsA("GuiObject") and not p.Visible then
			return false
		end
		if p:IsA("LayerCollector") and not p.Enabled then
			return false
		end
		p = p.Parent
	end
	return true
end
for _, d in pg:GetDescendants() do
	if #out.items >= 1500 then
		break
	end
	if d:IsA("GuiObject") and shown(d) then
		local sg = d:FindFirstAncestorWhichIsA("LayerCollector")
		if sg and sg:IsA("ScreenGui") then
			local clipped = false
			local p = d.Parent
			while p and p ~= sg do
				if p:IsA("ScrollingFrame") or (p:IsA("GuiObject") and p.ClipsDescendants) then
					clipped = true
					break
				end
				p = p.Parent
			end
			local item = {
				p = string.sub(d:GetFullName(), #pg:GetFullName() + 2),
				c = d.ClassName,
				x = d.AbsolutePosition.X, y = d.AbsolutePosition.Y,
				w = d.AbsoluteSize.X, h = d.AbsoluteSize.Y,
				top = sg.IgnoreGuiInset, clipped = clipped,
				button = d:IsA("GuiButton") and d.Active,
			}
			if d:IsA("TextLabel") or d:IsA("TextButton") or d:IsA("TextBox") then
				item.text = string.sub(d.Text, 1, 40)
				item.fits = d.TextFits
				item.scaled = d.TextScaled
			end
			table.insert(out.items, item)
		end
	end
end
return out"#;

#[derive(Debug, Clone, PartialEq, Deserialize)]
struct UiItem {
    p: String,
    c: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    #[serde(default)]
    top: bool,
    #[serde(default)]
    clipped: bool,
    #[serde(default)]
    button: bool,
    text: Option<String>,
    fits: Option<bool>,
    scaled: Option<bool>,
}

/// Smallest comfortable touch target, in pixels (Apple and Google guidance, Roblox's too).
const TOUCH_MIN: f64 = 44.0;
/// Width of the corners of Roblox's top bar that hold its own buttons.
const TOPBAR_LEFT: f64 = 250.0;
const TOPBAR_RIGHT: f64 = 120.0;

fn list(title: &str, items: &[String]) -> Option<String> {
    if items.is_empty() {
        return None;
    }
    let mut s = format!("{title} ({}):", items.len());
    for i in items.iter().take(8) {
        s.push_str(&format!("\n  - {i}"));
    }
    if items.len() > 8 {
        s.push_str("\n  - …");
    }
    Some(s)
}

/// What is wrong with a screen, as sentences (empty: nothing found).
pub fn ui_findings(v: &Value) -> (String, Vec<String>) {
    let vw = v["viewport"][0].as_f64().unwrap_or(0.0);
    let vh = v["viewport"][1].as_f64().unwrap_or(0.0);
    let inset = v["inset"].as_f64().unwrap_or(0.0);
    let items: Vec<UiItem> = v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| serde_json::from_value(i.clone()).ok())
        .collect();
    let head = format!(
        "{} visible elements on a {}×{} screen (Studio's window; phones are smaller: check again in the device emulator).",
        items.len(),
        vw.round(),
        vh.round()
    );
    // Screen rectangle of an element.
    let rect = |i: &UiItem| {
        let y = if i.top { i.y } else { i.y + inset };
        (i.x, y, i.x + i.w, y + i.h)
    };
    let mut off = vec![];
    let mut cut = vec![];
    let mut small = vec![];
    let mut topbar = vec![];
    for i in &items {
        if i.w <= 0.0 || i.h <= 0.0 {
            continue;
        }
        let (x0, y0, x1, y1) = rect(i);
        if !i.clipped {
            let ox = (x1.min(vw) - x0.max(0.0)).max(0.0);
            let oy = (y1.min(vh) - y0.max(0.0)).max(0.0);
            let inside = ox * oy / (i.w * i.h);
            if inside < 0.9 {
                off.push(format!(
                    "{} ({}): {} % outside the screen",
                    i.p,
                    i.c,
                    ((1.0 - inside) * 100.0).round()
                ));
            }
        }
        if i.fits == Some(false)
            && i.scaled != Some(true)
            && i.text.as_deref().is_some_and(|t| !t.trim().is_empty())
        {
            cut.push(format!(
                "{} « {} »",
                i.p,
                i.text.as_deref().unwrap_or_default()
            ));
        }
        if i.button && (i.w < TOUCH_MIN || i.h < TOUCH_MIN) {
            small.push(format!("{} ({}×{} px)", i.p, i.w.round(), i.h.round()));
        }
        if i.button && i.top && y0 < inset && (x0 < TOPBAR_LEFT || x1 > vw - TOPBAR_RIGHT) {
            topbar.push(i.p.clone());
        }
    }
    // Buttons covering each other (not one inside the other).
    let buttons: Vec<&UiItem> = items
        .iter()
        .filter(|i| i.button && i.w > 0.0 && i.h > 0.0)
        .collect();
    let mut overlap = vec![];
    'outer: for (a_i, a) in buttons.iter().enumerate() {
        for b in &buttons[a_i + 1..] {
            if a.p.starts_with(&format!("{}.", b.p)) || b.p.starts_with(&format!("{}.", a.p)) {
                continue;
            }
            let (ax0, ay0, ax1, ay1) = rect(a);
            let (bx0, by0, bx1, by1) = rect(b);
            let ix = (ax1.min(bx1) - ax0.max(bx0)).max(0.0);
            let iy = (ay1.min(by1) - ay0.max(by0)).max(0.0);
            let smaller = (a.w * a.h).min(b.w * b.h);
            if smaller > 0.0 && ix * iy / smaller > 0.25 {
                overlap.push(format!("{} and {}", a.p, b.p));
                if overlap.len() >= 20 {
                    break 'outer;
                }
            }
        }
    }
    let out: Vec<String> = [
        list("Off the screen", &off),
        list("Text that does not fit (TextFits false)", &cut),
        list(
            "Buttons smaller than 44 px (hard to touch on a phone)",
            &small,
        ),
        list("Buttons under Roblox's top bar buttons", &topbar),
        list("Buttons covering each other", &overlap),
    ]
    .into_iter()
    .flatten()
    .collect();
    (head, out)
}

#[derive(Debug, Clone, Deserialize)]
pub struct UiArgs {
    /// Seconds to wait after the player spawns, for menus that open late.
    pub wait: Option<u64>,
    pub sync_code: Option<bool>,
}

pub async fn studio_ui_check(
    ctx: &Mutex<Ctx>,
    a: UiArgs,
) -> anyhow::Result<(String, Vec<(Vec<u8>, String)>)> {
    let s = own_session(ctx)?;
    let wait = a.wait.unwrap_or(2).min(30);
    let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;
    if a.sync_code.unwrap_or(true) && s.kind != "cloud" {
        if let Some(r) = &s.root {
            let items = playtest::project_scripts(ctx, r).unwrap_or_default();
            if !items.is_empty() {
                playtest::sync_code(&m, &s.studio_id, r, &items).await?;
            }
        }
    }
    let run = async {
        start_play(&m, &s.studio_id).await?;
        let v = eval(
            &m,
            &s.studio_id,
            "Client",
            &UI_LUA.replace("__WAIT", &wait.to_string()),
            Duration::from_secs(wait + 60),
        )
        .await
        .context("reading the player's screen")?;
        let shots = m
            .capture(&s.studio_id, "rovibe-ui")
            .await
            .map(|(i, _)| i)
            .unwrap_or_default();
        Ok::<_, anyhow::Error>((v, shots))
    }
    .await;
    let _ = m.play(&s.studio_id, false).await;
    m.close().await;
    let (v, shots) = run?;
    let (head, findings) = ui_findings(&v);
    let dir = s
        .captures
        .join("ui")
        .join(format!("{}-{}", stamp(now()), s.game.slug));
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("screen.json"), serde_json::to_string_pretty(&v)?)?;
    for (i, (bytes, mime)) in shots.iter().enumerate() {
        std::fs::write(
            dir.join(format!("screen-{}.{}", i + 1, playtest::image_ext(mime))),
            bytes,
        )?;
    }
    let mut text = head;
    if findings.is_empty() {
        text.push_str("\nNothing found.");
    } else {
        for f in &findings {
            text.push('\n');
            text.push_str(f);
        }
    }
    text.push_str(&format!("\nSaved in {}.", dir.display()));
    Ok((text, shots))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spreads_and_regressions() {
        let s = spread(&json!([10.0, 12.0, 11.0, 40.0]));
        assert_eq!(s.max, 40.0);
        assert_eq!(s.p95, 40.0);
        assert_eq!(s.avg, 18.3);
        let server = json!({"heartbeat_ms": [20.0, 22.0], "physics_ms": [2.0], "physics_fps": [60.0],
            "memory_mb": 700.0, "categories": {"Script": 50.5, "Instances": 120.0}, "instances": 50000});
        let client = json!({"frame_ms": [16.0, 16.5, 60.0], "drawcalls": 2000, "triangles": 100, "memory_mb": 900});
        let p = perf_of(&server, Some(&client), 20);
        let f = perf_findings(&p, None);
        assert!(f.iter().any(|x| x.contains("below 60 Hz")), "{f:?}");
        assert!(f.iter().any(|x| x.contains("2000 draw calls")), "{f:?}");
        let mut before = p.clone();
        before.server_instances = 20_000;
        before.drawcalls = 1000;
        let f = perf_findings(&p, Some(&before));
        assert!(
            f.iter()
                .any(|x| x.contains("server instances: 50000 (was 20000, +150 %)")),
            "{f:?}"
        );
        assert!(
            f.iter().any(|x| x.contains("draw calls: 2000 (was 1000")),
            "{f:?}"
        );
        let t = perf_text(&p, Some(&before), &f);
        assert!(
            t.contains("Server memory: Instances 120 MB, Script 50.5 MB"),
            "{t}"
        );
    }

    #[test]
    fn finds_screen_problems() {
        let v = json!({
            "viewport": [1000, 600], "inset": 58,
            "items": [
                {"p": "Shop.Frame", "c": "Frame", "x": 900, "y": 100, "w": 300, "h": 200, "button": false},
                {"p": "Shop.Frame.Buy", "c": "TextButton", "x": 910, "y": 120, "w": 30, "h": 30, "button": true,
                 "text": "Buy", "fits": true, "clipped": true},
                {"p": "Hud.Title", "c": "TextLabel", "x": 10, "y": 10, "w": 50, "h": 20, "text": "Welcome to the game", "fits": false},
                {"p": "Hud.Menu", "c": "ImageButton", "x": 0, "y": 0, "w": 60, "h": 50, "button": true, "top": true},
                {"p": "Hud.A", "c": "TextButton", "x": 400, "y": 400, "w": 100, "h": 50, "button": true},
                {"p": "Hud.B", "c": "TextButton", "x": 420, "y": 410, "w": 100, "h": 50, "button": true},
                {"p": "Hud.Ok", "c": "TextButton", "x": 600, "y": 400, "w": 100, "h": 50, "button": true}
            ]
        });
        let (head, f) = ui_findings(&v);
        assert!(
            head.starts_with("7 visible elements on a 1000×600 screen"),
            "{head}"
        );
        let all = f.join("\n");
        assert!(
            all.contains("Off the screen (1):\n  - Shop.Frame (Frame): 67 % outside"),
            "{all}"
        );
        assert!(all.contains("Hud.Title « Welcome to the game »"), "{all}");
        assert!(all.contains("Shop.Frame.Buy (30×30 px)"), "{all}");
        assert!(
            all.contains("under Roblox's top bar buttons (1):\n  - Hud.Menu"),
            "{all}"
        );
        assert!(all.contains("Hud.A and Hud.B"), "{all}");
        assert!(!all.contains("Hud.Ok"), "{all}");
    }
}

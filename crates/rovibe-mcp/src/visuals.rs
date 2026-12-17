//! Pictures an agent can read in one look, made from Studio's screenshots (sheet.rs draws them):
//!
//! - `studio_film`: a play test filmed as a numbered sheet of frames with their time, so movement,
//!   effects and animations show in one image instead of one screenshot.
//! - `studio_angles`: the selection (or any instance) from the front, the side, above and three-quarter,
//!   with its parts' names written on the pictures.
//! - `labels`: names of what the camera sees, as fractions of the picture, for `sheet::annotate` (also
//!   used by `studio_views`).
//!
//! The sheets go back to the agent as one JPEG; the frames are kept as Studio gave them in the game's
//! captures folder.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::Context;
use rovibe_core::sheet::{self, Cell, Label};
use rovibe_core::util::{now, stamp};
use rovibe_core::{Ctx, checks, journal};
use serde_json::{Value, json};

use crate::playtest::{self, eval, image_ext, long_string, own_session, start_play};
use crate::studio_client::StudioMcp;

/// JPEG quality of the sheets sent back.
const QUALITY: u8 = 80;

/// Luau: `__labels(root, cam, max)` lists `{ t, x, y }` for the parts and models under `root` that the
/// camera sees, biggest on screen first (one level down, two when the first has fewer than 4).
pub(crate) const LABELS_FN: &str = r#"
local function __labels(root, cam, max)
	local vs = cam.ViewportSize
	local function seen(list, depth, into)
		for _, ch in ipairs(list) do
			if (ch:IsA("BasePart") or ch:IsA("Model")) and not ch:IsA("Terrain") then
				local ok, cf, size = pcall(function()
					if ch:IsA("Model") then
						return ch:GetBoundingBox()
					end
					return ch.CFrame, ch.Size
				end)
				if ok and cf then
					local p, on = cam:WorldToViewportPoint(cf.Position)
					if on and p.Z > 0 then
						table.insert(into, { t = ch.Name, x = p.X / vs.X, y = p.Y / vs.Y, s = size.Magnitude / p.Z, m = ch, d = depth })
					end
				end
			end
		end
	end
	local items = {}
	seen(root:GetChildren(), 1, items)
	if #items < 4 then
		local deeper = {}
		for _, it in ipairs(items) do
			if it.m:IsA("Model") then
				seen(it.m:GetChildren(), 2, deeper)
			end
		end
		for _, it in ipairs(deeper) do
			table.insert(items, it)
		end
	end
	if #items == 0 and root:IsA("BasePart") then
		seen({ root }, 0, items)
	end
	table.sort(items, function(a, b) return a.s > b.s end)
	local out = {}
	for i = 1, math.min(max, #items) do
		local it = items[i]
		table.insert(out, { t = it.t, x = it.x, y = it.y })
	end
	return out
end
"#;

/// The labels in a Luau answer (`[{t, x, y}]`).
pub(crate) fn parse_labels(v: &Value) -> Vec<Label> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|l| {
                    Some(Label {
                        text: l["t"].as_str()?.to_string(),
                        x: l["x"].as_f64()? as f32,
                        y: l["y"].as_f64()? as f32,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn agent_id() -> Option<i64> {
    std::env::var("ROVIBE_AGENT_ID")
        .ok()
        .and_then(|s| s.parse::<i64>().ok())
}

fn lock(ctx: &Mutex<Ctx>) -> anyhow::Result<std::sync::MutexGuard<'_, Ctx>> {
    ctx.lock()
        .map_err(|_| anyhow::anyhow!("internal lock poisoned"))
}

// ---------------------------------------------------------------------------------------------
// Film

#[derive(Debug, Default, Clone)]
pub struct FilmArgs {
    pub frames: Option<u32>,
    pub every_ms: Option<u64>,
    pub play: Option<bool>,
    pub code: Option<String>,
    pub warmup: Option<u64>,
    pub sync_code: Option<bool>,
}

/// Columns and width of a picture for a sheet of `n` (about 1 560 pixels wide).
pub fn layout(n: usize) -> (u32, u32) {
    match n {
        0..=1 => (1, 960),
        2 => (2, 760),
        3 | 5 | 6 | 9 => (3, 500),
        4 => (2, 640),
        _ => (4, 380),
    }
}

/// What `studio_film` made: where the frames are, and the sheet.
pub struct Film {
    pub text: String,
    pub sheet: Option<(Vec<u8>, String)>,
}

pub async fn studio_film(ctx: &Mutex<Ctx>, a: FilmArgs) -> anyhow::Result<Film> {
    let s = own_session(ctx)?;
    let frames = a.frames.unwrap_or(8).clamp(3, 12) as usize;
    let every = Duration::from_millis(a.every_ms.unwrap_or(500).clamp(100, 5000));
    let play = a.play.unwrap_or(true);
    let warmup = Duration::from_secs(a.warmup.unwrap_or(0).min(30));
    let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;

    let synced = if play && a.sync_code.unwrap_or(true) && s.kind != "cloud" {
        match &s.root {
            Some(r) => {
                let items = playtest::project_scripts(ctx, r).unwrap_or_default();
                if items.is_empty() {
                    None
                } else {
                    Some(playtest::sync_code(&m, &s.studio_id, r, &items).await?)
                }
            }
            None => None,
        }
    } else {
        None
    };

    let run = async {
        if play {
            start_play(&m, &s.studio_id).await?;
        }
        tokio::time::sleep(warmup).await;
        if let Some(code) = a.code.as_deref().filter(|c| !c.trim().is_empty()) {
            // The action to film runs beside the camera, on the server (or in Edit without a play test).
            let body = format!("task.spawn(function()\n{code}\nend)\nreturn true");
            let dm = if play { "Server" } else { "Edit" };
            eval(&m, &s.studio_id, dm, &body, Duration::from_secs(30)).await?;
        }
        let start = Instant::now();
        let mut shots: Vec<(f32, Vec<u8>, String)> = vec![];
        let mut missed = 0;
        for i in 0..frames {
            let due = every * i as u32;
            if let Some(wait) = due.checked_sub(start.elapsed()) {
                tokio::time::sleep(wait).await;
            }
            let t = start.elapsed().as_secs_f32();
            match m.capture(&s.studio_id, &format!("film-{}", i + 1)).await {
                Ok((imgs, _)) if !imgs.is_empty() => {
                    let (b, mime) = imgs.into_iter().next().unwrap_or_default();
                    shots.push((t, b, mime));
                }
                _ => missed += 1,
            }
        }
        Ok::<_, anyhow::Error>((shots, missed))
    }
    .await;
    let stopped = if play {
        m.play(&s.studio_id, false).await
    } else {
        Ok(())
    };
    m.close().await;
    let (shots, missed) = run?;
    if let Err(e) = stopped {
        eprintln!("rovibe: stopping the play test: {e:#}");
    }
    anyhow::ensure!(!shots.is_empty(), "Studio returned no image");

    let folder = s.captures.join("film").join(stamp(now()));
    std::fs::create_dir_all(&folder)?;
    let mut cells = vec![];
    for (i, (t, bytes, mime)) in shots.iter().enumerate() {
        std::fs::write(
            folder.join(format!("{:02}.{}", i + 1, image_ext(mime))),
            bytes,
        )?;
        if let Ok(img) = sheet::decode(bytes) {
            cells.push(Cell {
                image: img,
                badge: (i + 1).to_string(),
                caption: format!("{t:.1} s"),
            });
        }
    }
    let span = shots.last().map(|x| x.0).unwrap_or(0.0);
    let title = format!(
        "{} — {} frames over {span:.1} s{}",
        s.game.name,
        shots.len(),
        if play { " of play" } else { "" }
    );
    let sheet_bytes = if cells.is_empty() {
        None
    } else {
        let (cols, w) = layout(cells.len());
        let img = sheet::grid(&cells, cols, w, Some(&title));
        let bytes = sheet::jpeg(&img, QUALITY)?;
        std::fs::write(folder.join("sheet.jpg"), &bytes)?;
        Some((bytes, "image/jpeg".to_string()))
    };

    let mut text = format!(
        "{title}. Read the frames in order (number in the corner, time under each).\nFrames and sheet: {}",
        folder.display()
    );
    if missed > 0 {
        text.push_str(&format!(
            "\n{missed} frame(s) missing: Studio returned no image."
        ));
    }
    if let Some(sy) = &synced {
        text.push_str(&format!(
            "\nScripts put into the place first: {} updated, {} created.",
            sy.updated, sy.created
        ));
    }
    {
        let c = lock(ctx)?;
        if let Some(agent) = agent_id() {
            checks::record_views(
                &c.paths,
                agent,
                checks::Proof {
                    at: now(),
                    ok: true,
                    summary: format!("filmed {} frames", shots.len()),
                    file: Some(folder.join("sheet.jpg").to_string_lossy().into_owned()),
                },
            )?;
        }
        let _ = journal::log(
            &c.db,
            &crate::agent_label(),
            Some(s.game.id),
            "studio.film",
            &json!({ "frames": shots.len(), "folder": folder }),
        );
    }
    Ok(Film {
        text,
        sheet: sheet_bytes,
    })
}

// ---------------------------------------------------------------------------------------------
// Angles

#[derive(Debug, Default, Clone)]
pub struct AnglesArgs {
    pub target: Option<String>,
    pub labels: Option<bool>,
    pub angles: Vec<String>,
}

pub const ANGLES: [&str; 4] = ["front", "side", "top", "three-quarter"];

/// Luau that finds the target, frames it from `__ANGLE` and returns the old camera, the labels and
/// what the target is.
const ANGLE_CODE: &str = r#"
local cam = workspace.CurrentCamera
local old = { cam.CFrame:GetComponents() }
local targets = {}
local path = __PATH
if path then
	local cur = game
	for name in string.gmatch(path, "[^%.]+") do
		local nxt = cur:FindFirstChild(name)
		if not nxt and cur == game then
			pcall(function() nxt = game:GetService(name) end)
		end
		if not nxt then
			error("nothing at " .. path .. " (no " .. name .. " in " .. cur:GetFullName() .. ")")
		end
		cur = nxt
	end
	targets = { cur }
else
	targets = game:GetService("Selection"):Get()
	if #targets == 0 then
		error("nothing is selected in Studio: select something, or give target (like Workspace.Boat)")
	end
end
local lo, hi = Vector3.new(math.huge, math.huge, math.huge), Vector3.new(-math.huge, -math.huge, -math.huge)
local function box(cf, size)
	for _, sx in ipairs({ -0.5, 0.5 }) do
		for _, sy in ipairs({ -0.5, 0.5 }) do
			for _, sz in ipairs({ -0.5, 0.5 }) do
				local p = cf:PointToWorldSpace(Vector3.new(size.X * sx, size.Y * sy, size.Z * sz))
				lo = lo:Min(p)
				hi = hi:Max(p)
			end
		end
	end
end
local facing = nil
for _, t in ipairs(targets) do
	if t:IsA("Model") then
		local ok, cf, size = pcall(function() return t:GetBoundingBox() end)
		if ok then box(cf, size) end
	elseif t:IsA("BasePart") then
		box(t.CFrame, t.Size)
	else
		for _, d in ipairs(t:GetDescendants()) do
			if d:IsA("BasePart") then box(d.CFrame, d.Size) end
		end
	end
	if not facing and t:IsA("PVInstance") then
		local ok, pv = pcall(function() return t:GetPivot() end)
		if ok then facing = pv end
	end
end
if lo.X == math.huge then
	error("nothing to see: the target has no parts")
end
local c = (lo + hi) / 2
local r = math.max((hi - lo).Magnitude / 2, 1)
facing = facing or CFrame.new()
local lv = Vector3.new(facing.LookVector.X, 0, facing.LookVector.Z)
if lv.Magnitude < 0.01 then lv = Vector3.new(0, 0, -1) end
lv = lv.Unit
local rv = lv:Cross(Vector3.yAxis).Unit
local fov = math.rad(cam.FieldOfView)
local dist = r / math.sin(fov / 2) * 1.05 + 1
local angle = __ANGLE
local cf
if angle == "front" then
	cf = CFrame.lookAt(c + lv * dist, c)
elseif angle == "side" then
	cf = CFrame.lookAt(c + rv * dist, c)
elseif angle == "top" then
	cf = CFrame.lookAt(c + Vector3.yAxis * dist, c, lv)
else
	cf = CFrame.lookAt(c + (lv + rv + Vector3.yAxis * 0.8).Unit * dist, c)
end
cam.CFrame = cf
cam.Focus = CFrame.new(c)
local names = {}
for i, t in ipairs(targets) do
	if i > 3 then break end
	table.insert(names, t:GetFullName())
end
local labels = {}
if __LABELS then
	local root = targets[1]
	if #targets > 1 then
		root = { GetChildren = function() return targets end, IsA = function() return false end }
	end
	labels = __labels(root, cam, 16)
end
return { old = old, labels = labels, names = names, count = #targets, size = { hi.X - lo.X, hi.Y - lo.Y, hi.Z - lo.Z } }
"#;

pub(crate) fn restore_camera(old: &[f64]) -> Option<String> {
    (old.len() == 12).then(|| {
        format!(
            "workspace.CurrentCamera.CFrame = CFrame.new({})\nreturn true",
            old.iter()
                .map(|v| format!("{v:.4}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

pub async fn studio_angles(
    ctx: &Mutex<Ctx>,
    a: AnglesArgs,
) -> anyhow::Result<(String, Option<(Vec<u8>, String)>)> {
    let s = own_session(ctx)?;
    let labels_on = a.labels.unwrap_or(true);
    let angles: Vec<&str> = if a.angles.is_empty() {
        ANGLES.to_vec()
    } else {
        let mut l = vec![];
        for n in &a.angles {
            let n = n.trim().to_lowercase().replace(['_', ' '], "-");
            let n = if n == "3/4" || n == "34" {
                "three-quarter".to_string()
            } else {
                n
            };
            let found = ANGLES.iter().find(|x| **x == n).with_context(|| {
                format!("unknown angle « {n} » (front, side, top, three-quarter)")
            })?;
            if !l.contains(found) {
                l.push(*found);
            }
        }
        l
    };
    let path = match a.target.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => long_string(t).replace('\n', ""),
        None => "nil".to_string(),
    };
    let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;
    let mut old: Vec<f64> = vec![];
    let mut cells = vec![];
    let mut failed = vec![];
    let mut what = Value::Null;
    let folder = s.captures.join("angles").join(stamp(now()));
    let run = async {
        for angle in &angles {
            let body = format!(
                "{LABELS_FN}\n{}",
                ANGLE_CODE
                    .replace("__PATH", &path)
                    .replace("__ANGLE", &format!("\"{angle}\""))
                    .replace("__LABELS", if labels_on { "true" } else { "false" })
            );
            let v = eval(&m, &s.studio_id, "Edit", &body, Duration::from_secs(30)).await?;
            if old.is_empty() {
                old = serde_json::from_value(v["old"].clone()).unwrap_or_default();
                what = json!({ "names": v["names"], "count": v["count"], "size": v["size"] });
            }
            tokio::time::sleep(Duration::from_millis(400)).await;
            match m.capture(&s.studio_id, &format!("angle-{angle}")).await {
                Ok((imgs, _)) if !imgs.is_empty() => {
                    let (bytes, mime) = imgs.into_iter().next().unwrap_or_default();
                    std::fs::create_dir_all(&folder)?;
                    std::fs::write(folder.join(format!("{angle}.{}", image_ext(&mime))), &bytes)?;
                    match sheet::decode(&bytes) {
                        Ok(img) => {
                            let mut img = sheet::fit_width(&img, layout(angles.len()).1);
                            if labels_on {
                                sheet::annotate(&mut img, &parse_labels(&v["labels"]));
                            }
                            cells.push(Cell {
                                image: img,
                                badge: angle.to_string(),
                                caption: String::new(),
                            });
                        }
                        Err(e) => failed.push(format!("{angle}: {e:#}")),
                    }
                }
                Ok(_) => failed.push(format!("{angle}: Studio returned no image")),
                Err(e) => failed.push(format!("{angle}: {e:#}")),
            }
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    // Put the camera back where the user had it.
    if let Some(code) = restore_camera(&old) {
        let _ = eval(&m, &s.studio_id, "Edit", &code, Duration::from_secs(30)).await;
    }
    m.close().await;
    run?;
    anyhow::ensure!(!cells.is_empty(), "no picture: {}", failed.join("; "));

    let names: Vec<String> = serde_json::from_value(what["names"].clone()).unwrap_or_default();
    let count = what["count"].as_u64().unwrap_or(1);
    let size: Vec<f64> = serde_json::from_value(what["size"].clone()).unwrap_or_default();
    let shown = match (names.first(), count) {
        (Some(n), 1) => n.clone(),
        (Some(n), c) => format!("{n} and {} more", c - 1),
        _ => "selection".to_string(),
    };
    let size_text = if size.len() == 3 {
        format!(" — {:.1} × {:.1} × {:.1} studs", size[0], size[1], size[2])
    } else {
        String::new()
    };
    let title = format!("{shown}{size_text}");
    let (cols, w) = layout(cells.len());
    let img = sheet::grid(&cells, cols, w, Some(&title));
    let bytes = sheet::jpeg(&img, QUALITY)?;
    std::fs::write(folder.join("sheet.jpg"), &bytes)?;
    let mut text = format!(
        "{title}. Angles: {}{}. The camera is back where it was.\nPictures: {}",
        angles.join(", "),
        if labels_on {
            " (names of the biggest parts written on them)"
        } else {
            ""
        },
        folder.display()
    );
    if !failed.is_empty() {
        text.push_str(&format!("\nMissing: {}", failed.join("; ")));
    }
    Ok((text, Some((bytes, "image/jpeg".to_string()))))
}

// ---------------------------------------------------------------------------------------------
// Before / after

/// Width of each picture of a before/after (and of a view's picture before its names are written).
pub const VIEW_W: u32 = 760;

/// One picture with the previous capture of the same view on its left.
pub fn before_after(
    before: sheet::RgbaImage,
    after: sheet::RgbaImage,
    view: &str,
    before_when: &str,
) -> anyhow::Result<Vec<u8>> {
    let cells = [
        Cell {
            image: before,
            badge: "before".into(),
            caption: before_when.to_string(),
        },
        Cell {
            image: after,
            badge: "after".into(),
            caption: "now".into(),
        },
    ];
    let img = sheet::grid(&cells, 2, VIEW_W, Some(view));
    sheet::jpeg(&img, QUALITY)
}

/// "2026-12-17 09:40" from a capture folder named by `stamp` ("20261217-094012").
pub fn folder_when(p: &std::path::Path) -> String {
    let n = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let d: String = n.chars().filter(|c| c.is_ascii_digit()).collect();
    if d.len() >= 12 {
        format!(
            "{}-{}-{} {}:{} UTC",
            &d[0..4],
            &d[4..6],
            &d[6..8],
            &d[8..10],
            &d[10..12]
        )
    } else {
        n.to_string()
    }
}

/// Where a view's earlier picture is, for the agent's text.
pub fn previous_file(dir: Option<&PathBuf>, slug: &str) -> Option<PathBuf> {
    std::fs::read_dir(dir?)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|x| x.file_stem().and_then(|s| s.to_str()) == Some(slug))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sheets_stay_about_as_wide_as_a_screen() {
        for n in 1..=12 {
            let (cols, w) = layout(n);
            let width = cols * w + (cols + 1) * 8;
            assert!((900..=1600).contains(&width), "{n} pictures: {width}");
        }
    }

    #[test]
    fn labels_and_camera_from_luau() {
        let v = json!([{ "t": "Hull", "x": 0.5, "y": 0.4 }, { "t": 3 }, { "t": "Mast", "x": 0.2, "y": 0.1 }]);
        let l = parse_labels(&v);
        assert_eq!(l.len(), 2);
        assert_eq!(l[1].text, "Mast");
        assert!(restore_camera(&[1.0; 11]).is_none());
        let r = restore_camera(&[0.0; 12]).unwrap();
        assert!(r.starts_with("workspace.CurrentCamera.CFrame = CFrame.new(0.0000, "));
    }

    #[test]
    fn before_and_after_side_by_side() {
        let pic = |c: [u8; 4]| sheet::RgbaImage::from_pixel(320, 180, sheet::Rgba(c));
        let out = before_after(
            pic([200, 0, 0, 255]),
            pic([0, 200, 0, 255]),
            "spawn",
            "2026-12-17 09:40 UTC",
        )
        .unwrap();
        let img = sheet::decode(&out).unwrap();
        assert_eq!(img.width(), 2 * 760 + 3 * 8);
        assert_eq!(
            folder_when(std::path::Path::new("/x/views/20261217-094012")),
            "2026-12-17 09:40 UTC"
        );
        assert_eq!(folder_when(std::path::Path::new("odd")), "odd");
    }
}

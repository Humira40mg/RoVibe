//! Films the game in Studio for a presentation video (rovibe_core::video): a play test recorded from the
//! screen at 60 images per second, with the game's sound effects and without its music.
//!
//! How it finds and times what it films:
//!
//! - the player's client covers its view with one plain colour (the marker). RoVibe looks for that colour on the
//!   screen: that rectangle is Studio's view, wherever its window is;
//! - the recording starts, then the marker goes away and the action begins at the same instant: the take is
//!   cut there, to the image;
//! - the game's music is sent to a silent sound group on that client only (nothing changes in the place), so its
//!   sound effects are recorded alone. Only Studio's own sound is recorded, whatever else the computer plays.
//!
//! Screen capture needs an X11 session (`ffmpeg -f x11grab`); sound needs PulseAudio or PipeWire (`pactl`,
//! `parec`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail, ensure};
use rmcp::schemars::{self, JsonSchema};
use rovibe_core::util::find_program;
use rovibe_core::{Ctx, agents, journal, sheet, video};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::playtest::{self, eval, long_string, own_session, start_play};
use crate::studio_client::StudioMcp;

/// How long RoVibe looks for Studio's view on the screen (the user may have to show the window).
const FIND: Duration = Duration::from_secs(25);

/// A place the camera goes through.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Key {
    /// Seconds after the start; without any, the points are spread over the take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<f64>,
    pub position: [f64; 3],
    pub look_at: [f64; 3],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fov: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Camera {
    /// `player` (what a player sees, the default), `path` (goes smoothly through `keys`), `orbit` (turns
    /// around `target`) or `follow` (stays at `offset` from `target` and looks at it).
    pub kind: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<Key>,
    /// `player`, or a path such as `Workspace.Boss`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// orbit: distance and height in studs, first angle and how far it turns in degrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_angle: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<f64>,
    /// follow: right, up, back, in studs (default 0, 6, 14).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<[f64; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fov: Option<f64>,
}

#[derive(Debug, Default, Clone)]
pub struct ShootArgs {
    pub video: Option<String>,
    pub name: String,
    pub about: Option<String>,
    pub seconds: Option<f64>,
    pub code: Option<String>,
    pub client_code: Option<String>,
    pub camera: Option<Camera>,
    /// Show the game's interface (its own screens; Roblox's are always hidden).
    pub interface: Option<bool>,
    pub you_play: Option<bool>,
    pub warmup: Option<u64>,
    pub mute: Vec<String>,
    pub keep: Vec<String>,
    pub sync_code: Option<bool>,
}

// ---------------------------------------------------------------------------------------------
// Luau

/// Silences the music on the client, hides the interface, then covers the view with the marker.
const PREPARE: &str = r#"
local o = __HS:JSONDecode(__OPTS)
local Players = game:GetService("Players")
local SoundService = game:GetService("SoundService")
local lp = Players.LocalPlayer
local pg = lp:WaitForChild("PlayerGui", 10)
local function set(list)
	local t = {}
	for _, v in ipairs(list) do t[v] = true end
	return t
end
local musicIds, sfxIds = set(o.music), set(o.sfx)
local off = Instance.new("SoundGroup")
off.Name = "RoVibeMusicOff"
off.Volume = 0
off.Parent = SoundService
local function named(text)
	text = string.lower(text)
	for _, w in ipairs({ "music", "musique", "bgm", "soundtrack", "song", "jukebox", "playlist" }) do
		if string.find(text, w, 1, true) then return true end
	end
	return string.find(text, "%f[%a]ost%f[%A]") ~= nil or string.find(text, "%f[%a]theme%f[%A]") ~= nil
end
local function has(path, words)
	for _, w in ipairs(words) do
		if string.find(path, string.lower(w), 1, true) then return true end
	end
	return false
end
local function assetOf(s)
	local v
	if s:IsA("Sound") then
		v = s.SoundId
	else
		pcall(function() v = s.AssetId end)
		if not v or v == "" then pcall(function() v = tostring(s.Asset) end) end
	end
	return tonumber(string.match(tostring(v), "%d+"))
end
local function isMusic(s)
	local path = string.lower(s:GetFullName())
	if has(path, o.keep) then return false end
	if has(path, o.mute) then return true end
	local id = assetOf(s)
	if id and musicIds[id] then return true end
	if id and sfxIds[id] then return false end
	if named(s.Name) or (s.Parent and s.Parent ~= game and named(s.Parent.Name)) then return true end
	if s:IsA("Sound") then
		local g = s.SoundGroup
		if g and g ~= off and named(g.Name) then return true end
		local place = s.Parent and (s.Parent:IsA("BasePart") or s.Parent:IsA("Attachment"))
		return s.Looped and s.TimeLength >= 40 and not place
	end
	local loops = false
	pcall(function() loops = s.Looping end)
	return loops and s.TimeLength >= 40
end
local function silence(s)
	if s:GetAttribute("RoVibeOff") then return end
	s:SetAttribute("RoVibeOff", true)
	if s:IsA("Sound") then
		s.SoundGroup = off
		s:GetPropertyChangedSignal("SoundGroup"):Connect(function()
			if s.SoundGroup ~= off then s.SoundGroup = off end
		end)
	else
		s.Volume = 0
		s:GetPropertyChangedSignal("Volume"):Connect(function()
			if s.Volume ~= 0 then s.Volume = 0 end
		end)
	end
end
local function watch(s)
	if not (s:IsA("Sound") or s:IsA("AudioPlayer")) then return end
	local function check()
		if isMusic(s) then silence(s) end
	end
	check()
	-- A sound's length is known once loaded; scripts also change what a Sound plays.
	s:GetPropertyChangedSignal("TimeLength"):Connect(check)
	if s:IsA("Sound") then s:GetPropertyChangedSignal("SoundId"):Connect(check) end
end
for _, d in ipairs(game:GetDescendants()) do pcall(watch, d) end
game.DescendantAdded:Connect(function(d) pcall(watch, d) end)
local StarterGui = game:GetService("StarterGui")
pcall(function() StarterGui:SetCoreGuiEnabled(Enum.CoreGuiType.All, false) end)
pcall(function() StarterGui:SetCore("TopbarEnabled", false) end)
if not o.interface then
	local function hide(g)
		if g:IsA("LayerCollector") and g.Name ~= "RoVibeMarker" and not g:IsA("PluginGui") then
			g.Enabled = false
			g:GetPropertyChangedSignal("Enabled"):Connect(function()
				if g.Enabled then g.Enabled = false end
			end)
		end
	end
	for _, g in ipairs(pg:GetChildren()) do hide(g) end
	pg.ChildAdded:Connect(hide)
end
local marker = Instance.new("ScreenGui")
marker.Name = "RoVibeMarker"
marker.ResetOnSpawn = false
marker.IgnoreGuiInset = true
marker.DisplayOrder = 2147483647
pcall(function() marker.ScreenInsets = Enum.ScreenInsets.None end)
local f = Instance.new("Frame")
f.Size = UDim2.fromScale(1, 1)
f.BorderSizePixel = 0
f.BackgroundColor3 = Color3.fromRGB(255, 0, 255)
f.Parent = marker
marker.Parent = pg
return true
"#;

/// Finds an instance by its path, and where it is.
const FIND_FN: &str = r#"
local function __find(path)
	local lp = game:GetService("Players").LocalPlayer or game:GetService("Players"):GetPlayers()[1]
	if string.lower(path) == "player" then
		return lp.Character or lp.CharacterAdded:Wait()
	end
	local cur = game
	for name in string.gmatch(path, "[^%.]+") do
		local nxt = cur:FindFirstChild(name)
		if not nxt and cur == game then pcall(function() nxt = game:GetService(name) end) end
		if not nxt then error("camera: nothing at " .. path .. " (no " .. name .. " in " .. cur:GetFullName() .. ")") end
		cur = nxt
	end
	return cur
end
local function __cf(i)
	if i:IsA("Model") then
		local ok, cf = pcall(function() return (i:GetBoundingBox()) end)
		if ok then return CFrame.new(cf.Position) * i:GetPivot().Rotation end
	end
	if i:IsA("PVInstance") then return i:GetPivot() end
	if i:IsA("Attachment") then return i.WorldCFrame end
	error("camera: " .. i:GetFullName() .. " has no position")
end
"#;

/// With streaming, a map only exists around the player: the server loads it around what is filmed.
const FOCUS: &str = r#"
local o = __HS:JSONDecode(__OPTS)
if not workspace.StreamingEnabled then return false end
local at
if o.point then
	at = CFrame.new(o.point[1], o.point[2], o.point[3])
elseif o.target and string.lower(o.target) ~= "player" then
	at = __cf(__find(o.target))
else
	return false
end
local p = Instance.new("Part")
p.Name = "RoVibeFocus"
p.Anchored, p.CanCollide, p.CanQuery, p.CanTouch, p.Transparency = true, false, false, false, 1
p.Size = Vector3.one
p.CFrame = at
p.Parent = workspace
for _, pl in ipairs(game:GetService("Players"):GetPlayers()) do
	pl.ReplicationFocus = p
	pcall(function() pl:RequestStreamAroundAsync(at.Position, 5) end)
end
return true
"#;

/// Takes the marker away, starts the camera and the client's action.
const GO: &str = r#"
local o = __HS:JSONDecode(__OPTS)
local lp = game:GetService("Players").LocalPlayer
local c = o.camera
if c and c.kind ~= "player" then
	local cam = workspace.CurrentCamera
	local function v(t) return Vector3.new(t[1], t[2], t[3]) end
	local target = c.target and __find(c.target)
	local place
	if c.kind == "path" then
		local k = c.keys
		for i, x in ipairs(k) do
			x.at = x.at or (#k > 1 and (i - 1) / (#k - 1) * o.seconds or 0)
		end
		local function spline(a, b, d, e, t)
			return 0.5 * ((2 * b) + (d - a) * t + (2 * a - 5 * b + 4 * d - e) * t * t + (3 * b - a - 3 * d + e) * t * t * t)
		end
		place = function(t)
			local i = 1
			while i < #k - 1 and t > k[i + 1].at do i += 1 end
			local a, b = k[i], k[math.min(i + 1, #k)]
			local z, y = k[math.max(i - 1, 1)], k[math.min(i + 2, #k)]
			local u = b.at > a.at and math.clamp((t - a.at) / (b.at - a.at), 0, 1) or 0
			-- Eases in at the start and out at the end of the whole move.
			if #k == 2 then u = u * u * (3 - 2 * u) end
			local fov = (a.fov or c.fov or 70) + ((b.fov or c.fov or 70) - (a.fov or c.fov or 70)) * u
			local p = spline(v(z.position), v(a.position), v(b.position), v(y.position), u)
			local l = spline(v(z.look_at), v(a.look_at), v(b.look_at), v(y.look_at), u)
			return CFrame.lookAt(p, l), fov
		end
	elseif c.kind == "orbit" then
		local r, h = c.radius or 25, c.height or 8
		local a0, turn = math.rad(c.from_angle or 0), math.rad(c.turn or 60)
		place = function(t)
			local p = __cf(target).Position
			local a = a0 + turn * math.clamp(t / o.seconds, 0, 1)
			return CFrame.lookAt(p + Vector3.new(math.sin(a) * r, h, math.cos(a) * r), p), c.fov
		end
	else
		local off = c.offset and v(c.offset) or Vector3.new(0, 6, 14)
		local last
		place = function(_, dt)
			local at = __cf(target)
			local look = at.LookVector * Vector3.new(1, 0, 1)
			local base = look.Magnitude > 0.01 and CFrame.lookAt(at.Position, at.Position + look) or CFrame.new(at.Position)
			local want = CFrame.lookAt((base * CFrame.new(off)).Position, at.Position + Vector3.new(0, 1.5, 0))
			last = last and last:Lerp(want, 1 - math.exp(-8 * dt)) or want
			return last, c.fov
		end
	end
	place(0, 0)
	local t0 = os.clock()
	game:GetService("RunService"):BindToRenderStep("RoVibeCamera", Enum.RenderPriority.Camera.Value + 10, function(dt)
		cam = workspace.CurrentCamera
		cam.CameraType = Enum.CameraType.Scriptable
		local cf, fov = place(os.clock() - t0, dt)
		cam.CFrame = cf
		cam.Focus = cf * CFrame.new(0, 0, -20)
		if fov then cam.FieldOfView = fov end
	end)
	-- The camera is in place before the view is shown.
	game:GetService("RunService").RenderStepped:Wait()
end
local m = lp.PlayerGui:FindFirstChild("RoVibeMarker")
if m then m:Destroy() end
task.spawn(function()
__CLIENT
end)
return true
"#;

/// What was silenced, and long looping sounds still heard (music nobody named so?).
const HEARD: &str = r#"
local off, loops = {}, {}
for _, s in ipairs(game:GetDescendants()) do
	local ok, is = pcall(function() return s:IsA("Sound") or s:IsA("AudioPlayer") end)
	if ok and is then
		if s:GetAttribute("RoVibeOff") then
			if #off < 12 then table.insert(off, s:GetFullName()) end
		else
			pcall(function()
				if s.IsPlaying and s.TimeLength >= 20 and #loops < 8 then
					table.insert(loops, s:GetFullName())
				end
			end)
		end
	end
end
return { off = off, loops = loops }
"#;

// ---------------------------------------------------------------------------------------------
// The screen

fn magenta(p: &[u8]) -> bool {
    p[0] > 235 && p[1] < 25 && p[2] > 235
}

/// Where the marker is on a picture of the screen: x, y, width, height (even sizes). Something small over
/// it (a menu button, a tooltip) does not matter.
pub fn marker_rect(img: &image::RgbaImage) -> Option<(u32, u32, u32, u32)> {
    let (w, h) = img.dimensions();
    let (mut cols, mut rows) = (vec![0u32; w as usize], vec![0u32; h as usize]);
    for (x, y, p) in img.enumerate_pixels() {
        if magenta(&p.0) {
            cols[x as usize] += 1;
            rows[y as usize] += 1;
        }
    }
    let span = |v: &[u32]| -> Option<(u32, u32)> {
        let max = *v.iter().max()?;
        let wide = |c: &u32| max > 0 && *c * 2 > max;
        let a = v.iter().position(wide)?;
        let b = v.iter().rposition(wide)?;
        Some((a as u32, (b - a + 1) as u32))
    };
    let (x, rw) = span(&cols)?;
    let (y, rh) = span(&rows)?;
    let inside = cols.iter().map(|c| *c as u64).sum::<u64>();
    (rw >= 200 && rh >= 150 && inside * 10 > rw as u64 * rh as u64 * 7).then_some((
        x,
        y,
        rw & !1,
        rh & !1,
    ))
}

fn display() -> anyhow::Result<String> {
    if let Some(d) = std::env::var("DISPLAY").ok().filter(|d| !d.is_empty()) {
        return Ok(d);
    }
    // An agent's process may not have inherited it.
    std::fs::read_dir("/tmp/.X11-unix")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some(format!(":{}", e.file_name().to_str()?.strip_prefix('X')?)))
        .min()
        .context("no X11 screen to film (DISPLAY is not set)")
}

fn screen(display: &str) -> anyhow::Result<image::RgbaImage> {
    let a: Vec<String> = [
        "-f",
        "x11grab",
        "-draw_mouse",
        "0",
        "-i",
        display,
        "-frames:v",
        "1",
        "-c:v",
        "png",
        "-f",
        "image2pipe",
        "-",
    ]
    .map(String::from)
    .to_vec();
    sheet::decode(&video::run_ffmpeg(&a).context("reading the screen")?)
}

/// A window in `wmctrl -lG`: its id, its desktop (-1: on all of them) and its size.
#[derive(Debug, Clone, PartialEq)]
struct Window {
    id: String,
    desktop: i64,
    area: i64,
}

/// Studio's main window among the open ones: its splash screen and helpers have the same title, the main one
/// is the largest.
fn studio_window(list: &str) -> Option<Window> {
    list.lines()
        .filter(|l| l.contains("Roblox Studio"))
        .filter_map(|l| {
            // id, desktop, x, y, width, height, host, title
            let f: Vec<&str> = l.split_whitespace().take(6).collect();
            let n = |i: usize| f.get(i)?.parse::<i64>().ok();
            Some(Window {
                id: f.first()?.to_string(),
                desktop: n(1)?,
                area: n(4)? * n(5)?,
            })
        })
        .max_by_key(|w| w.area)
}

/// The desktop shown, in `wmctrl -d` (its line has a star).
fn shown_desktop(list: &str) -> Option<i64> {
    list.lines()
        .find(|l| l.split_whitespace().nth(1) == Some("*"))
        .and_then(|l| l.split_whitespace().next()?.parse().ok())
}

fn output(bin: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(find_program(bin)?)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    o.status
        .success()
        .then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Shows Studio's window with the tool that is installed, on its desktop when it is on another one. Returns
/// the desktop the user was on, when it changed.
fn show_studio() -> Option<i64> {
    let Some(w) = output("wmctrl", &["-lG"]).and_then(|l| studio_window(&l)) else {
        output(
            "xdotool",
            &["search", "--name", "Roblox Studio", "windowactivate"],
        );
        return None;
    };
    let before = output("wmctrl", &["-d"]).and_then(|l| shown_desktop(&l));
    let moves = w.desktop >= 0 && before.is_some_and(|d| d != w.desktop);
    if moves {
        // Some window managers do not follow a window to its desktop.
        output("wmctrl", &["-s", &w.desktop.to_string()]);
    }
    output("wmctrl", &["-i", "-a", &w.id]);
    before.filter(|_| moves)
}

/// Finds Studio's view on the screen, showing its window when needed (`back`: the desktop to return to).
async fn find_view(display: &str, back: &mut Option<i64>) -> anyhow::Result<(u32, u32, u32, u32)> {
    let start = Instant::now();
    let mut asked = false;
    loop {
        let d = display.to_string();
        let img = tokio::task::spawn_blocking(move || screen(&d)).await??;
        if let Some(r) = marker_rect(&img) {
            return Ok(r);
        }
        if !asked && start.elapsed() > Duration::from_secs(2) {
            asked = true;
            *back = tokio::task::spawn_blocking(show_studio).await?;
            agents::desktop_notify(
                "RoVibe is about to film",
                "Show Roblox Studio on the screen, with nothing over its view.",
            );
        }
        if start.elapsed() > FIND {
            bail!(
                "Studio's view is not visible on the screen: ask the user to show the Studio window with nothing over \
                 it, then film again{}",
                if std::env::var("XDG_SESSION_TYPE").is_ok_and(|t| t == "wayland") {
                    " (this is a Wayland session: RoVibe can only film in an X11 session)"
                } else {
                    ""
                }
            );
        }
        tokio::time::sleep(Duration::from_millis(700)).await;
    }
}

// ---------------------------------------------------------------------------------------------
// Recording

/// Studio's stream among the sounds being played (`pactl -f json list sink-inputs`): its index.
pub fn studio_stream(v: &Value) -> Option<u64> {
    let text = |i: &Value| {
        let p = &i["properties"];
        [
            "application.process.binary",
            "application.name",
            "node.name",
            "media.name",
            "pipewire.access.portal.app_id",
        ]
        .iter()
        .filter_map(|k| p[k].as_str())
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
    };
    let l = v.as_array()?;
    // Studio by its name first, then the Windows programs' layer it runs in.
    [&["roblox", "tuxblox", "vinegar"][..], &["wine"][..]]
        .iter()
        .find_map(|names| {
            l.iter()
                .rfind(|i| names.iter().any(|n| text(i).contains(n)))
                .and_then(|i| i["index"].as_u64())
        })
}

struct Sound {
    child: Child,
    writer: std::thread::JoinHandle<anyhow::Result<()>>,
    started: mpsc::Receiver<f64>,
    file: PathBuf,
}

fn epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn wav_header(bytes: u32) -> Vec<u8> {
    let mut b = vec![];
    b.extend(b"RIFF");
    b.extend(bytes.saturating_add(36).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(48_000u32.to_le_bytes());
    b.extend(192_000u32.to_le_bytes());
    b.extend(4u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend(bytes.to_le_bytes());
    b
}

/// Records Studio's sound alone. An `Err` says why there will be no sound (the take is filmed anyway).
fn record_sound(file: &Path) -> anyhow::Result<Sound> {
    let pactl = find_program("pactl").context("pactl is not installed")?;
    let parec = find_program("parec").context("parec is not installed")?;
    let out = Command::new(pactl)
        .args(["-f", "json", "list", "sink-inputs"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()?;
    let v: Value = serde_json::from_slice(&out.stdout).context("pactl gave no list")?;
    let i = studio_stream(&v).context("Studio plays no sound")?;
    let mut child = Command::new(parec)
        .args([
            &format!("--monitor-stream={i}"),
            "--format=s16le",
            "--rate=48000",
            "--channels=2",
            "--latency-msec=20",
            "--raw",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut from = child.stdout.take().context("no sound output")?;
    let mut to = std::fs::File::create(file)?;
    let (tx, started) = mpsc::channel();
    let writer = std::thread::spawn(move || -> anyhow::Result<()> {
        use std::io::Seek;
        to.write_all(&wav_header(0))?;
        let mut buf = [0u8; 8192];
        let mut total = 0u32;
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if total == 0 {
                // What just came was played during the time it lasts.
                let _ = tx.send(epoch() - n as f64 / 192_000.0);
            }
            to.write_all(&buf[..n])?;
            total = total.saturating_add(n as u32);
        }
        to.rewind()?;
        to.write_all(&wav_header(total))?;
        Ok(())
    });
    Ok(Sound {
        child,
        writer,
        started,
        file: file.to_path_buf(),
    })
}

impl Sound {
    /// Stops; gives the file and when its first sample was played (`None`: nothing came).
    fn stop(mut self) -> Option<(PathBuf, f64)> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let ok = self.writer.join().is_ok_and(|r| r.is_ok());
        let t = self.started.try_recv().ok()?;
        ok.then_some((self.file, t))
    }
}

/// The screen being recorded; killed if dropped before `stop`.
struct Picture(Child);

impl Drop for Picture {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn record_view(
    display: &str,
    (x, y, w, h): (u32, u32, u32, u32),
    file: &Path,
) -> anyhow::Result<Picture> {
    let child = Command::new(video::ffmpeg()?)
        .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "x11grab"])
        .args([
            "-draw_mouse",
            "0",
            "-thread_queue_size",
            "512",
            "-framerate",
        ])
        .arg(video::FPS.to_string())
        .args(["-video_size", &format!("{w}x{h}"), "-i"])
        .arg(format!("{display}+{x},{y}"))
        // The images keep the time they were taken at: the sound is put in step with them.
        .args([
            "-copyts",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "12",
        ])
        .args(["-pix_fmt", "yuv420p", "-fps_mode", "passthrough"])
        .arg(file)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("starting ffmpeg")?;
    Ok(Picture(child))
}

impl Picture {
    fn stop(mut self) -> anyhow::Result<()> {
        if let Some(mut i) = self.0.stdin.take() {
            let _ = i.write_all(b"q");
        }
        let end = Instant::now() + Duration::from_secs(20);
        while Instant::now() < end {
            if self.0.try_wait()?.is_some() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        bail!("ffmpeg does not stop recording")
    }

    fn check(&mut self) -> anyhow::Result<()> {
        if self.0.try_wait()?.is_some() {
            let mut e = String::new();
            if let Some(mut s) = self.0.stderr.take() {
                let _ = s.read_to_string(&mut e);
            }
            bail!("ffmpeg cannot film the screen: {}", e.trim());
        }
        Ok(())
    }
}

/// When the marker goes away in a recording, in seconds from its first image.
pub fn marker_end(file: &Path) -> anyhow::Result<f64> {
    let a: Vec<String> = [
        "-t".to_string(),
        "40".into(),
        "-i".into(),
        file.to_string_lossy().into_owned(),
        "-an".into(),
        "-vf".into(),
        format!("fps={},scale=16:9:flags=area,format=rgb24", video::FPS),
        "-f".into(),
        "rawvideo".into(),
        "-".into(),
    ]
    .to_vec();
    let raw = video::run_ffmpeg(&a)?;
    let on = |f: &[u8]| {
        f.chunks_exact(3)
            .filter(|p| p[0] > 200 && p[1] < 70 && p[2] > 200)
            .count()
            * 10
            > 16 * 9 * 6
    };
    let last = raw.chunks_exact(16 * 9 * 3).rposition(on).context(
        "the recording does not start on RoVibe's marker: something covered Studio's view",
    )?;
    ensure!(
        (last + 1) * 16 * 9 * 3 < raw.len(),
        "the view stayed covered: the camera or the client's code failed to start"
    );
    // One more image: the first one after the marker may still mix both.
    Ok((last + 2) as f64 / video::FPS as f64)
}

// ---------------------------------------------------------------------------------------------
// The tool

pub struct Shot {
    pub text: String,
    pub sheet: Option<(Vec<u8>, String)>,
}

/// Ids of the game's uploaded musics and sounds, from the asset library.
fn known_sounds(ctx: &Ctx, env: &str) -> (Vec<i64>, Vec<i64>) {
    let ids = |kind: &str| -> Vec<i64> {
        rovibe_core::assets::search(
            &ctx.db,
            &rovibe_core::assets::Query {
                kind: Some(kind.into()),
                environment: Some(env.into()),
                limit: 2000,
                include_rejected: true,
                ..Default::default()
            },
        )
        .unwrap_or_default()
        .into_iter()
        .flat_map(|h| h.asset.uploads.into_iter().map(|u| u.roblox_asset_id))
        .collect()
    };
    (ids("music"), ids("sfx"))
}

fn check_camera(c: &Camera) -> anyhow::Result<()> {
    match c.kind.as_str() {
        "player" => {}
        "path" => ensure!(!c.keys.is_empty(), "camera path: give its keys"),
        "orbit" | "follow" => ensure!(
            c.target.as_deref().is_some_and(|t| !t.trim().is_empty()),
            "camera {}: give its target",
            c.kind
        ),
        k => bail!("unknown camera « {k} » (player, path, orbit, follow)"),
    }
    Ok(())
}

pub async fn video_shoot(ctx: &Mutex<Ctx>, a: ShootArgs) -> anyhow::Result<Shot> {
    let s = own_session(ctx)?;
    let camera = a.camera.clone().unwrap_or(Camera {
        kind: "player".into(),
        ..Default::default()
    });
    check_camera(&camera)?;
    let seconds = a.seconds.unwrap_or(10.0).clamp(1.0, 90.0);
    let you_play = a.you_play.unwrap_or(false);
    video::ffmpeg()?;
    let display = display()?;
    let (project, music, sfx) = {
        let c = ctx
            .lock()
            .map_err(|_| anyhow::anyhow!("internal lock poisoned"))?;
        let p = video::project(&c.config, &s.game, a.video.as_deref())?;
        let (m, x) = known_sounds(&c, &s.game.environment);
        (p, m, x)
    };
    let tmp = project.dir.join("takes/.recording");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;

    let m = StudioMcp::spawn(&s.mcp, Duration::from_secs(30)).await?;
    if a.sync_code.unwrap_or(true) && s.kind != "cloud" {
        if let Some(r) = &s.root {
            let items = playtest::project_scripts(ctx, r).unwrap_or_default();
            if !items.is_empty() {
                playtest::sync_code(&m, &s.studio_id, r, &items).await?;
            }
        }
    }
    let raw = tmp.join("view.mkv");
    let mut back = None;
    let run = async {
        let short = Duration::from_secs(30);
        let opts = |v: Value| format!("local __OPTS = {}\n", long_string(&v.to_string()));
        start_play(&m, &s.studio_id).await?;
        tokio::time::sleep(Duration::from_secs(a.warmup.unwrap_or(2).min(60))).await;
        let point = camera.keys.first().map(|k| k.look_at);
        if point.is_some() || camera.target.is_some() {
            let body = opts(json!({ "point": point, "target": camera.target })) + FIND_FN + FOCUS;
            if eval(&m, &s.studio_id, "Server", &body, short).await? == Value::Bool(true) {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
        let body = opts(json!({
            "music": music, "sfx": sfx, "mute": a.mute, "keep": a.keep,
            "interface": a.interface.unwrap_or(false) || you_play,
        })) + PREPARE;
        eval(&m, &s.studio_id, "Client", &body, short).await?;
        let view = find_view(&display, &mut back).await?;
        if you_play {
            agents::desktop_notify(
                "RoVibe films you in 5 seconds",
                &format!("Click in Studio's view and play for {seconds:.0} s."),
            );
            tokio::time::sleep(Duration::from_secs(4)).await;
        }
        let sound = record_sound(&tmp.join("sound.wav"));
        let mut picture = record_view(&display, view, &raw)?;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        picture.check()?;
        let go = opts(json!({ "camera": camera, "seconds": seconds }))
            + FIND_FN
            + &GO.replace("__CLIENT", a.client_code.as_deref().unwrap_or(""));
        let started = async {
            eval(&m, &s.studio_id, "Client", &go, short).await?;
            if let Some(code) = a.code.as_deref().filter(|c| !c.trim().is_empty()) {
                let body = format!("task.spawn(function()\n{code}\nend)\nreturn true");
                eval(&m, &s.studio_id, "Server", &body, short).await?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        if started.is_ok() {
            tokio::time::sleep(Duration::from_secs_f64(seconds + 0.4)).await;
        }
        // Stopped whatever happened, so nothing goes on recording.
        let no_sound = sound.as_ref().err().map(|e| format!("{e:#}"));
        let sound = sound.ok().and_then(Sound::stop);
        let stopped = tokio::task::spawn_blocking(move || picture.stop()).await?;
        started?;
        stopped?;
        let heard = eval(&m, &s.studio_id, "Client", HEARD, short)
            .await
            .unwrap_or_default();
        Ok::<_, anyhow::Error>((view, sound, no_sound, heard))
    }
    .await;
    let stopped = m.play(&s.studio_id, false).await;
    m.close().await;
    if let Some(d) = back {
        output("wmctrl", &["-s", &d.to_string()]);
    }
    let made = match run {
        Ok(r) => {
            let (project, tmp, raw, a) = (project.clone(), tmp.clone(), raw.clone(), a.clone());
            tokio::task::spawn_blocking(move || {
                let (view, sound, no_sound, heard) = r;
                let start = marker_end(&raw)?;
                let began = video::probe(&raw)?.start;
                let had_sound = sound.is_some();
                let t = video::add_take(
                    &project,
                    &a.name,
                    a.about.as_deref().unwrap_or(""),
                    &video::Source {
                        video: raw,
                        start,
                        seconds,
                        audio: sound.map(|(f, t0)| (f, began + start - t0)),
                    },
                )?;
                let pictures = video::take_sheet(&t)?;
                let _ = tmp;
                Ok::<_, anyhow::Error>((t, pictures, view, no_sound, had_sound, heard))
            })
            .await?
        }
        Err(e) => Err(e),
    };
    let _ = std::fs::remove_dir_all(&tmp);
    if let Err(e) = stopped {
        eprintln!("rovibe: stopping the play test: {e:#}");
    }
    let (t, pictures, view, no_sound, had_sound, heard) = made?;

    let names = |v: &Value| -> Vec<String> {
        v.as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_str().map(String::from))
            .collect()
    };
    let (off, loops) = (names(&heard["off"]), names(&heard["loops"]));
    let mut text = format!(
        "Take « {} »: {:.1} s, {}×{} px, in {}.\n{}",
        t.name,
        t.seconds,
        view.2,
        view.3,
        t.file.display(),
        take_line(&t),
    );
    if view.2 < 1280 {
        text.push_str(
            "\nThe view is small, the video will look soft: ask the user to close Studio's side panels or enlarge its window.",
        );
    }
    text.push_str(&if off.is_empty() {
        "\nNo music found to silence.".to_string()
    } else {
        format!("\nMusic silenced: {}.", off.join(", "))
    });
    if !loops.is_empty() {
        text.push_str(&format!(
            "\nStill heard, long: {}. If that is music, film again with mute.",
            loops.join(", ")
        ));
    }
    match (no_sound, had_sound) {
        (Some(e), _) => text.push_str(&format!("\nNo sound recorded: {e}.")),
        (None, false) => text.push_str("\nNo sound recorded: Studio sent none."),
        _ if !t.sound => text.push_str("\nThe take is silent: nothing made a sound."),
        _ => {}
    }
    if let Ok(c) = ctx.lock() {
        let _ = journal::log(
            &c.db,
            &crate::agent_label(),
            Some(s.game.id),
            "video.take",
            &json!({ "video": video::id(&project), "take": t.name, "seconds": t.seconds }),
        );
    }
    Ok(Shot {
        text,
        sheet: Some((pictures, "image/jpeg".into())),
    })
}

/// A take in one line, for the editor to choose moments from.
pub fn take_line(t: &video::Take) -> String {
    let mut out = String::new();
    if !t.about.is_empty() {
        out.push_str(&format!("{} — ", t.about));
    }
    out.push_str(&if t.hits.is_empty() {
        "no strong sound".to_string()
    } else {
        format!(
            "strongest sounds at {} s",
            t.hits
                .iter()
                .map(|h| format!("{h:.2}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    out.push_str(&format!("; movement per half second {}", t.motion));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    #[test]
    fn shows_the_main_window_of_studio_on_its_desktop() {
        let l = "0x0320000a  0 0    0    1920 1080 pc Notes\n\
                 0x04a00006  4 2020 0    400  130  pc Roblox Studio\n\
                 0x04a00004  4 2020 0    1904 1019 pc C:\\w\\world.rbxl - Roblox Studio\n";
        let w = studio_window(l).unwrap();
        assert_eq!((w.id.as_str(), w.desktop), ("0x04a00004", 4));
        assert_eq!(studio_window("0x1 0 0 0 10 10 pc Notes\n"), None);
        let d = "0  - DG: N/A  VP: N/A  WA: N/A  one\n2  * DG: N/A  VP: 0,0  WA: N/A  three\n";
        assert_eq!(shown_desktop(d), Some(2));
    }

    #[test]
    fn finds_the_view_on_the_screen() {
        let mut img = RgbaImage::from_pixel(1920, 1080, Rgba([30, 30, 30, 255]));
        assert_eq!(marker_rect(&img), None);
        for y in 150..951 {
            for x in 60..1461 {
                img.put_pixel(x, y, Rgba([255, 0, 255, 255]));
            }
        }
        // A menu button and a cursor over it.
        for y in 155..200 {
            for x in 70..300 {
                img.put_pixel(x, y, Rgba([20, 20, 20, 255]));
            }
        }
        assert_eq!(marker_rect(&img), Some((60, 150, 1400, 800)));
        // Mostly covered by another window: not visible.
        for y in 150..951 {
            for x in 400..1300 {
                img.put_pixel(x, y, Rgba([200, 200, 200, 255]));
            }
        }
        assert_eq!(marker_rect(&img), None);
    }

    #[test]
    fn records_studio_and_nothing_else() {
        let v = json!([
            { "index": 7, "properties": { "application.name": "Firefox", "application.process.binary": "firefox" } },
            { "index": 9, "properties": { "application.name": "Music", "application.process.binary": "wine64-preloader" } },
            { "index": 12, "properties": { "application.name": "RobloxStudioBeta.exe", "application.process.binary": "wine64-preloader" } },
        ]);
        assert_eq!(studio_stream(&v), Some(12));
        assert_eq!(studio_stream(&json!([v[0], v[1]])), Some(9));
        assert_eq!(studio_stream(&json!([v[0]])), None);
    }

    #[test]
    fn cameras_say_what_they_miss() {
        let c = |k: &str| Camera {
            kind: k.into(),
            ..Default::default()
        };
        assert!(check_camera(&c("player")).is_ok());
        for k in ["path", "orbit", "follow", "drone"] {
            assert!(check_camera(&c(k)).is_err(), "{k}");
        }
    }

    #[test]
    fn the_scripts_are_luau() {
        for (n, body) in [
            ("prepare", PREPARE.to_string()),
            ("focus", format!("{FIND_FN}{FOCUS}")),
            (
                "go",
                format!("{FIND_FN}{}", GO.replace("__CLIENT", "print('go')")),
            ),
            ("heard", HEARD.to_string()),
        ] {
            let code = format!("local __OPTS = [=[{{}}]=]\n{body}");
            let r =
                full_moon::parse_fallible(&playtest::wrap(&code), full_moon::LuaVersion::luau());
            assert!(r.errors().is_empty(), "{n}: {:?}", r.errors());
        }
    }
}

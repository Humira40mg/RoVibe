//! Presentation videos of a game: takes filmed in Studio (without the game's music, with its sound
//! effects), cut on the beats of a music the user chose.
//!
//! A video is a folder in the game's exports, `<exports>/videos/<slug>/`:
//!
//! ```text
//! project.json          title, format, the chosen music with its rhythm (beats.rs)
//! takes/03-boss.mp4     a take: 60 images/s, the game's sounds without its music
//! takes/03-boss.json    its length, its strongest moments, where it moves
//! montage.json          the shots, counted in beats (the editor may change it by hand)
//! renders/v2.mp4        each version, with the montage that made it (v2.json)
//! ```
//!
//! Everything is cut with `ffmpeg`. A shot lasts a number of beats, so every cut falls on the music: its first
//! image is the one nearest to the beat, counted from the start of the video, and errors never add up.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::beats::{self, Rhythm};
use crate::config::Config;
use crate::games::{self, Game};
use crate::sheet::{self, Cell};
use crate::util::{find_program, now, slugify, write_atomic};

/// Images per second of takes and videos.
pub const FPS: u32 = 60;
/// What Roblox accepts for a game page's video: length, size (docs/VIDEO.md).
pub const ROBLOX_MAX_S: f64 = 60.0;
pub const ROBLOX_MAX_BYTES: u64 = 100_000_000;
/// Loudness (LUFS) of the music and of the game's sounds in the mix, before the editor's own changes.
const MUSIC_LUFS: f64 = -16.0;
const SFX_LUFS: f64 = -20.0;

/// Shapes a video can have, and their size.
pub const FORMATS: [(&str, u32, u32); 3] = [
    ("16:9", 1920, 1080),
    ("9:16", 1080, 1920),
    ("1:1", 1080, 1080),
];

pub fn size_of(format: &str) -> anyhow::Result<(u32, u32)> {
    FORMATS
        .iter()
        .find(|(n, _, _)| *n == format)
        .map(|(_, w, h)| (*w, *h))
        .with_context(|| format!("unknown format « {format} » (16:9, 9:16 or 1:1)"))
}

/// The music of a video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Music {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<i64>,
    pub name: String,
    pub file: PathBuf,
    /// The user's words choosing it.
    pub chosen: String,
    pub rhythm: Rhythm,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub title: String,
    pub game: String,
    pub format: String,
    pub created: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<Music>,
    #[serde(skip)]
    pub dir: PathBuf,
}

/// A filmed moment, ready to be cut.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Take {
    pub name: String,
    pub file: PathBuf,
    pub seconds: f64,
    pub width: u32,
    pub height: u32,
    /// Size on the screen when it was filmed: under 1280 wide, it looks soft in the video.
    pub filmed_width: u32,
    /// It has sounds (not only silence).
    pub sound: bool,
    /// The strongest sounds (hits, explosions, coins…), in seconds, strongest first.
    pub hits: Vec<f64>,
    /// How much the picture moves, one figure (0 to 9) per half second.
    pub motion: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
}

// ---------------------------------------------------------------------------------------------
// ffmpeg

pub fn ffmpeg() -> anyhow::Result<PathBuf> {
    find_program("ffmpeg").context(
        "ffmpeg is not installed: the video editor films and cuts with it (Arch: sudo pacman -S ffmpeg; \
         Debian, Ubuntu: sudo apt install ffmpeg)",
    )
}

/// Runs ffmpeg and returns what it wrote on stdout; an error carries its last lines.
pub fn run_ffmpeg(args: &[String]) -> anyhow::Result<Vec<u8>> {
    let out = Command::new(ffmpeg()?)
        .args(["-hide_banner", "-nostdin", "-loglevel", "error", "-y"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("running ffmpeg")?;
    if !out.status.success() {
        let e = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = e.lines().rev().take(4).collect();
        bail!(
            "ffmpeg: {}",
            tail.into_iter().rev().collect::<Vec<_>>().join(" / ")
        );
    }
    Ok(out.stdout)
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|x| x.to_string()).collect()
}

/// The sound of a file, mono, at the rate `beats` works at. Empty when it has none.
pub fn pcm(file: &Path) -> anyhow::Result<Vec<f32>> {
    let rate = beats::RATE.to_string();
    let mut a = args(&["-i"]);
    a.push(s(file));
    a.extend(args(&[
        "-map", "0:a:0?", "-ac", "1", "-ar", &rate, "-f", "f32le", "-",
    ]));
    let has_audio = probe(file)?.audio;
    if !has_audio {
        return Ok(vec![]);
    }
    Ok(run_ffmpeg(&a)?
        .chunks_exact(4)
        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        .collect())
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Probe {
    pub seconds: f64,
    pub start: f64,
    pub width: u32,
    pub height: u32,
    pub video: bool,
    pub audio: bool,
}

pub fn probe(file: &Path) -> anyhow::Result<Probe> {
    let bin = find_program("ffprobe").context("ffprobe is not installed (it comes with ffmpeg)")?;
    let out = Command::new(bin)
        .args([
            "-v",
            "error",
            "-of",
            "json",
            "-show_format",
            "-show_streams",
        ])
        .arg(file)
        .stdin(Stdio::null())
        .output()
        .context("running ffprobe")?;
    ensure!(
        out.status.success(),
        "{}: {}",
        file.display(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let v: Value = serde_json::from_slice(&out.stdout)?;
    let num = |x: &Value| x.as_str().and_then(|t| t.parse::<f64>().ok());
    let mut p = Probe {
        seconds: num(&v["format"]["duration"]).unwrap_or(0.0),
        start: num(&v["format"]["start_time"]).unwrap_or(0.0),
        ..Default::default()
    };
    for st in v["streams"].as_array().into_iter().flatten() {
        match st["codec_type"].as_str() {
            Some("video") if !p.video => {
                p.video = true;
                p.width = st["width"].as_u64().unwrap_or(0) as u32;
                p.height = st["height"].as_u64().unwrap_or(0) as u32;
            }
            Some("audio") => p.audio = true,
            _ => {}
        }
    }
    Ok(p)
}

/// The picture of a video at `t` seconds, `w` pixels wide.
pub fn frame(file: &Path, t: f64, w: u32) -> anyhow::Result<image::RgbaImage> {
    let mut a = args(&["-ss", &format!("{:.3}", t.max(0.0)), "-i"]);
    a.push(s(file));
    a.extend(args(&[
        "-frames:v",
        "1",
        "-vf",
        &format!("scale={w}:-2"),
        "-c:v",
        "png",
        "-f",
        "image2pipe",
        "-",
    ]));
    sheet::decode(&run_ffmpeg(&a)?).context("no picture there")
}

/// Loudness of a sound file (LUFS), `None` when it is silent.
fn loudness(input: &[String], filter: &str) -> anyhow::Result<Option<f64>> {
    let out = Command::new(ffmpeg()?)
        .args(["-hide_banner", "-nostdin", "-nostats"])
        .args(input)
        .args([
            "-vn",
            "-af",
            &format!("{filter}loudnorm=print_format=json"),
            "-f",
            "null",
            "-",
        ])
        .stdin(Stdio::null())
        .output()?;
    let e = String::from_utf8_lossy(&out.stderr);
    let at = e.rfind('{').context("ffmpeg did not measure the sound")?;
    let v: Value =
        serde_json::from_str(e[at..].trim()).context("ffmpeg did not measure the sound")?;
    Ok(v["input_i"]
        .as_str()
        .and_then(|t| t.parse::<f64>().ok())
        .filter(|x| x.is_finite() && *x > -60.0))
}

// ---------------------------------------------------------------------------------------------
// Projects

/// The folder of a game's videos.
pub fn root(cfg: &Config, g: &Game) -> anyhow::Result<PathBuf> {
    Ok(games::folders(cfg, g)
        .remove("exports")
        .context("this game has no exports folder")?
        .join("videos"))
}

fn read(dir: &Path) -> anyhow::Result<Project> {
    let f = dir.join("project.json");
    let mut p: Project = serde_json::from_str(
        &std::fs::read_to_string(&f).with_context(|| format!("reading {}", f.display()))?,
    )
    .with_context(|| format!("{} is damaged", f.display()))?;
    p.dir = dir.to_path_buf();
    Ok(p)
}

pub fn save(p: &Project) -> anyhow::Result<()> {
    std::fs::create_dir_all(p.dir.join("takes"))?;
    write_atomic(
        &p.dir.join("project.json"),
        serde_json::to_string_pretty(p)?.as_bytes(),
    )?;
    Ok(())
}

/// The game's videos, newest first.
pub fn projects(cfg: &Config, g: &Game) -> anyhow::Result<Vec<Project>> {
    let Ok(rd) = std::fs::read_dir(root(cfg, g)?) else {
        return Ok(vec![]);
    };
    let mut l: Vec<Project> = rd.flatten().filter_map(|e| read(&e.path()).ok()).collect();
    l.sort_by(|a, b| b.created.cmp(&a.created).then(b.dir.cmp(&a.dir)));
    Ok(l)
}

/// Starts a video; its folder is named after its title (`-2` when the name is taken).
pub fn create(cfg: &Config, g: &Game, title: &str, format: &str) -> anyhow::Result<Project> {
    let title = title.trim();
    ensure!(!title.is_empty(), "give the video a title");
    size_of(format)?;
    let base = root(cfg, g)?;
    let slug = slugify(title);
    let slug = if slug.is_empty() {
        "video".into()
    } else {
        slug
    };
    let dir = (1..)
        .map(|i| {
            base.join(if i == 1 {
                slug.clone()
            } else {
                format!("{slug}-{i}")
            })
        })
        .find(|d| !d.exists())
        .context("no free name")?;
    let p = Project {
        title: title.to_string(),
        game: g.slug.clone(),
        format: format.to_string(),
        created: now(),
        music: None,
        dir,
    };
    save(&p)?;
    Ok(p)
}

/// A video of the game by its folder name or title; without one, the newest.
pub fn project(cfg: &Config, g: &Game, name: Option<&str>) -> anyhow::Result<Project> {
    let l = projects(cfg, g)?;
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        None => l
            .into_iter()
            .next()
            .context("this game has no video yet: start one with video_project (title)"),
        Some(n) => {
            let known: Vec<String> = l.iter().map(id).collect();
            l.into_iter()
                .find(|p| id(p) == n || p.title.eq_ignore_ascii_case(n))
                .with_context(|| {
                    format!(
                        "no video « {n} » for this game ({})",
                        if known.is_empty() {
                            "none yet".to_string()
                        } else {
                            known.join(", ")
                        }
                    )
                })
        }
    }
}

/// The folder name of a video.
pub fn id(p: &Project) -> String {
    p.dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Music

/// A music the video could use.
#[derive(Debug, Clone, Serialize)]
pub struct MusicItem {
    pub asset: i64,
    pub name: String,
    pub file: PathBuf,
    pub seconds: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mood: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The game uses it (false: only in the library).
    pub in_game: bool,
}

/// The musics of the game in the asset library; with `all`, those of its environment too, after them.
pub fn musics(conn: &Connection, g: &Game, all: bool) -> anyhow::Result<Vec<MusicItem>> {
    let find = |game: Option<String>| {
        crate::assets::search(
            conn,
            &crate::assets::Query {
                kind: Some("music".into()),
                game,
                environment: Some(g.environment.clone()),
                limit: 200,
                ..Default::default()
            },
        )
    };
    let mut out: Vec<MusicItem> = vec![];
    let mut add = |hits: Vec<crate::assets::Hit>, in_game: bool| {
        for h in hits {
            let a = h.asset;
            let file = crate::util::expand_tilde(&a.file_path);
            if file.is_file() && !out.iter().any(|m| m.asset == a.id) {
                out.push(MusicItem {
                    asset: a.id,
                    name: a.name,
                    file,
                    seconds: a.duration_ms.map(|d| d as f64 / 1000.0),
                    mood: a.mood.or(a.style),
                    description: a.description,
                    in_game,
                });
            }
        }
    };
    add(find(Some(g.slug.clone()))?, true);
    if all {
        add(find(None)?, false);
    }
    Ok(out)
}

/// The rhythm of a music file.
pub fn rhythm(file: &Path) -> anyhow::Result<Rhythm> {
    beats::analyse(&pcm(file)?).with_context(|| {
        format!(
            "no rhythm found in {} (too short, or no beat to cut on)",
            file.display()
        )
    })
}

/// Sets the music of a video.
pub fn set_music(
    p: &mut Project,
    asset: Option<i64>,
    name: &str,
    file: &Path,
    chosen: &str,
) -> anyhow::Result<()> {
    ensure!(file.is_file(), "no file {}", file.display());
    ensure!(
        !chosen.trim().is_empty(),
        "the user chooses the music: propose two or three, wait for their answer, then give it (user_said)"
    );
    p.music = Some(Music {
        asset,
        name: name.to_string(),
        file: file.to_path_buf(),
        chosen: chosen.trim().to_string(),
        rhythm: rhythm(file)?,
    });
    save(p)
}

// ---------------------------------------------------------------------------------------------
// Takes

/// What a take is made from: files recorded (or given), and the part of them to keep.
#[derive(Debug, Clone, Default)]
pub struct Source {
    pub video: PathBuf,
    /// Where the take starts in the video, in seconds.
    pub start: f64,
    pub seconds: f64,
    /// The sound when it is in its own file, and where the take starts in it (may be negative: the sound
    /// started after).
    pub audio: Option<(PathBuf, f64)>,
}

/// The takes of a video, in the order they were filmed.
pub fn takes(p: &Project) -> Vec<Take> {
    let Ok(rd) = std::fs::read_dir(p.dir.join("takes")) else {
        return vec![];
    };
    let mut l: Vec<Take> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok())
        .map(|mut t: Take| {
            // Relative to the video's folder, so a game can move to another disk.
            t.file = p.dir.join(&t.file);
            t
        })
        .collect();
    l.sort_by(|a, b| a.name.cmp(&b.name));
    l
}

/// How much the picture moves, one figure per half second (9: the most in this take).
fn motion(file: &Path) -> anyhow::Result<String> {
    let mut a = args(&["-i"]);
    a.push(s(file));
    a.extend(args(&[
        "-an",
        "-vf",
        "fps=10,scale=64:36,format=gray",
        "-f",
        "rawvideo",
        "-",
    ]));
    let raw = run_ffmpeg(&a)?;
    let f: Vec<&[u8]> = raw.chunks_exact(64 * 36).collect();
    let d: Vec<f64> = f
        .windows(2)
        .map(|w| {
            w[0].iter()
                .zip(w[1])
                .map(|(a, b)| a.abs_diff(*b) as f64)
                .sum::<f64>()
                / (64.0 * 36.0)
        })
        .collect();
    let half: Vec<f64> = d
        .chunks(5)
        .map(|c| c.iter().sum::<f64>() / c.len() as f64)
        .collect();
    // A still take stays at 0: under 4 levels of grey a figure means little.
    let max = half.iter().fold(4f64, |m, v| m.max(*v));
    Ok(half
        .iter()
        .map(|v| char::from_digit((v / max * 9.0).round() as u32, 10).unwrap_or('0'))
        .collect())
}

/// Makes a take from what was recorded: cut, 60 images/s, sound beside the picture, strongest moments noted.
pub fn add_take(p: &Project, name: &str, about: &str, src: &Source) -> anyhow::Result<Take> {
    let probe_v = probe(&src.video)?;
    ensure!(probe_v.video, "{} has no picture", src.video.display());
    let dir = p.dir.join("takes");
    std::fs::create_dir_all(&dir)?;
    let n = takes(p)
        .iter()
        .filter_map(|t| t.name.split('-').next()?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    let slug = slugify(name);
    let name = if slug.is_empty() {
        format!("{n:02}")
    } else {
        format!("{n:02}-{slug}")
    };
    let rel = PathBuf::from("takes").join(format!("{name}.mp4"));
    let out = p.dir.join(&rel);
    let secs = if src.seconds > 0.0 {
        src.seconds.min(probe_v.seconds - src.start)
    } else {
        probe_v.seconds - src.start
    };
    ensure!(
        secs > 0.2,
        "nothing left to keep in {}",
        src.video.display()
    );
    let dur = format!("{secs:.3}");
    let mut a = args(&[
        "-ss",
        &format!("{:.4}", src.start.max(0.0)),
        "-t",
        &dur,
        "-i",
    ]);
    a.push(s(&src.video));
    let mut filter = format!("[0:v]fps={FPS},scale=trunc(iw/2)*2:trunc(ih/2)*2,setsar=1[v]");
    let sound = match &src.audio {
        Some((f, at)) => {
            if *at > 0.0 {
                a.extend(args(&["-ss", &format!("{at:.4}")]));
            }
            a.push("-i".into());
            a.push(s(f));
            let late = ((-at).max(0.0) * 1000.0).round() as u64;
            filter.push_str(&format!(
                ";[1:a]adelay={late}:all=1,aresample=48000,apad,atrim=0:{dur}[a]"
            ));
            true
        }
        None if probe_v.audio => {
            filter.push_str(&format!(";[0:a]aresample=48000,apad,atrim=0:{dur}[a]"));
            true
        }
        None => false,
    };
    a.extend(args(&["-filter_complex", &filter, "-map", "[v]"]));
    if sound {
        a.extend(args(&[
            "-map", "[a]", "-c:a", "aac", "-b:a", "256k", "-ac", "2",
        ]));
    }
    a.extend(args(&[
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-crf",
        "14",
        "-pix_fmt",
        "yuv420p",
        "-t",
        &dur,
        "-movflags",
        "+faststart",
    ]));
    a.push(s(&out));
    run_ffmpeg(&a)?;
    let x = pcm(&out)?;
    let peak = x.iter().fold(0f32, |m, v| m.max(v.abs()));
    let round = |v: f64| (v * 100.0).round() / 100.0;
    let t = Take {
        name: name.clone(),
        file: rel,
        seconds: round(probe(&out)?.seconds.min(secs)),
        width: probe_v.width,
        height: probe_v.height,
        filmed_width: probe_v.width,
        sound: peak > 0.003,
        hits: if peak > 0.003 {
            beats::hits(&x, 6, 0.25).into_iter().map(round).collect()
        } else {
            vec![]
        },
        motion: motion(&out)?,
        about: about.trim().to_string(),
    };
    write_atomic(
        &dir.join(format!("{name}.json")),
        serde_json::to_string_pretty(&t)?.as_bytes(),
    )?;
    Ok(Take { file: out, ..t })
}

/// Pictures of a take, spread over its length, on one sheet.
pub fn take_sheet(t: &Take) -> anyhow::Result<Vec<u8>> {
    let n = ((t.seconds * 1.5).ceil() as usize).clamp(4, 9);
    let mut cells = vec![];
    for i in 0..n {
        let at = t.seconds * (i as f64 + 0.5) / n as f64;
        if let Ok(image) = frame(&t.file, at, 500) {
            cells.push(Cell {
                image,
                badge: String::new(),
                caption: format!("{at:.1} s"),
            });
        }
    }
    ensure!(!cells.is_empty(), "the take has no picture");
    let (cols, w) = if n <= 4 { (2, 500) } else { (3, 400) };
    sheet::jpeg(&sheet::grid(&cells, cols, w, Some(&t.name)), 80)
}

// ---------------------------------------------------------------------------------------------
// Montage

/// One shot. `from` (seconds in the take) or `hit` (a moment of the take that must fall on beat `on` of the
/// shot, 0 being the cut); without either, the take's strongest moment falls on a beat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Shot {
    pub take: String,
    /// How long it lasts, in beats (0.5 and more).
    pub beats: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<f64>,
    /// 0.5: half speed; 2: twice as fast.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// `punch` (a small zoom that falls back, on the cut), `push` (slow zoom in) or `flash`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Loudness of its sounds, in dB more or less than the others (-60: off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfx_db: Option<f64>,
}

/// The game's logo over the end of the video.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Logo {
    pub image: PathBuf,
    /// How long it shows, in beats (the last ones).
    pub beats: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Montage {
    /// Bar of the music (from 1) the video starts on; without it, the loudest stretch that long.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_bar: Option<usize>,
    /// More or less than the usual balance, in dB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music_db: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sfx_db: Option<f64>,
    pub shots: Vec<Shot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo: Option<Logo>,
}

/// A shot placed on the timeline: images `start..end` of the video show the take from `from` seconds.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Placed {
    pub take: String,
    pub start: u32,
    pub end: u32,
    pub from: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Timeline {
    pub start_bar: usize,
    /// Where the video starts in the music, in seconds.
    pub music_at: f64,
    pub shots: Vec<Placed>,
    pub warnings: Vec<String>,
}

impl Timeline {
    pub fn seconds(&self) -> f64 {
        self.shots.last().map(|x| x.end).unwrap_or(0) as f64 / FPS as f64
    }
}

/// Puts the shots on the beats of the music, and checks they fit in their takes.
pub fn timeline(m: &Montage, r: &Rhythm, takes: &[Take]) -> anyhow::Result<Timeline> {
    ensure!(!m.shots.is_empty(), "no shots");
    let total: f64 = m.shots.iter().map(|x| x.beats).sum();
    let start_bar = m
        .start_bar
        .unwrap_or_else(|| r.best_start(total * 60.0 / r.bpm))
        .max(1);
    ensure!(
        start_bar <= r.bars().max(1),
        "the music has {} bars: it cannot start on bar {start_bar}",
        r.bars()
    );
    let first = r.bar_beat(start_bar) as f64;
    let zero = r.time(first);
    let at = |beat: f64| r.time(first + beat) - zero;
    let image = |t: f64| (t * FPS as f64).round() as u32;
    let mut warnings = vec![];
    let end = zero + at(total);
    ensure!(
        end <= r.seconds + 0.25,
        "the montage lasts {total} beats from bar {start_bar}: the music ends {:.1} s before (start earlier, or fewer beats)",
        end - r.seconds
    );
    let mut placed: Vec<Placed> = vec![];
    let mut beat = 0f64;
    for (i, x) in m.shots.iter().enumerate() {
        let n = i + 1;
        let t = takes
            .iter()
            .find(|t| t.name == x.take)
            .or_else(|| {
                takes
                    .iter()
                    .find(|t| t.name.split_once('-').is_some_and(|(_, s)| s == x.take))
            })
            .with_context(|| {
                format!(
                    "shot {n}: no take « {} » ({})",
                    x.take,
                    takes
                        .iter()
                        .map(|t| t.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
        ensure!(
            x.beats >= 0.25 && x.beats <= 64.0,
            "shot {n}: beats goes from 0.25 to 64"
        );
        let speed = x.speed.unwrap_or(1.0);
        ensure!(
            (0.25..=4.0).contains(&speed),
            "shot {n}: speed goes from 0.25 to 4"
        );
        if let Some(e) = x.effect.as_deref() {
            ensure!(
                ["punch", "push", "flash"].contains(&e),
                "shot {n}: unknown effect « {e} » (punch, push, flash)"
            );
        }
        let (a, z) = (at(beat), at(beat + x.beats));
        let need = (z - a) * speed;
        ensure!(
            need <= t.seconds + 0.05,
            "shot {n}: {} beats at speed {speed} need {need:.2} s, « {} » lasts {:.2} s",
            x.beats,
            t.name,
            t.seconds
        );
        let last = (t.seconds - need).max(0.0);
        // The moment `h` of the take on beat `on` of the shot.
        let put = |h: f64, on: f64| h - (at(beat + on) - a) * speed;
        let from = match (x.from, x.hit) {
            (Some(f), None) => {
                ensure!(
                    f >= 0.0 && f <= last + 0.05,
                    "shot {n}: from {f} + {need:.2} s goes past the end of « {} » ({:.2} s; from can be at most {last:.2})",
                    t.name,
                    t.seconds
                );
                f.min(last)
            }
            (None, Some(h)) => {
                let on = x.on.unwrap_or(0.0);
                ensure!(
                    on >= 0.0 && on < x.beats,
                    "shot {n}: on is a beat of the shot (0 to {})",
                    x.beats
                );
                let f = put(h, on);
                ensure!(
                    f >= -0.02 && f <= last + 0.05,
                    "shot {n}: with its moment {h} s on beat {on}, the shot would start at {f:.2} s of « {} » (0 to {last:.2} s possible): choose another beat (on) or fewer beats",
                    t.name
                );
                f.clamp(0.0, last)
            }
            (Some(_), Some(_)) => bail!("shot {n}: give from or hit, not both"),
            (None, None) => {
                // The strongest moment that can fall on a beat of the shot, the cut last.
                let whole = x.beats.ceil() as usize;
                let mut order: Vec<usize> = (1..whole).collect();
                order.push(0);
                t.hits
                    .iter()
                    .find_map(|h| {
                        order
                            .iter()
                            .map(|on| put(*h, *on as f64))
                            .find(|f| (0.0..=last).contains(f))
                    })
                    .unwrap_or(last / 2.0)
            }
        };
        let (start, stop) = (image(a), image(z));
        ensure!(stop > start, "shot {n} is too short to show");
        for (j, p) in placed.iter().enumerate() {
            if p.take == t.name && (p.from - from).abs() < need * 0.5 {
                warnings.push(format!(
                    "shots {} and {n} show the same moment of « {} »",
                    j + 1,
                    t.name
                ));
            }
        }
        if z - a > 4.5 {
            warnings.push(format!("shot {n} lasts {:.1} s: long for a trailer", z - a));
        }
        placed.push(Placed {
            take: t.name.clone(),
            start,
            end: stop,
            from,
        });
        beat += x.beats;
    }
    for t in takes {
        if t.filmed_width < 1280 && placed.iter().any(|p| p.take == t.name) {
            warnings.push(format!(
                "« {} » was filmed {} px wide: it will look soft (bigger Studio view: close its side panels)",
                t.name, t.filmed_width
            ));
        }
    }
    Ok(Timeline {
        start_bar,
        music_at: zero,
        shots: placed,
        warnings,
    })
}

/// Words on a transparent picture the size of the video, near the bottom, white with a dark edge.
fn words(text: &str, w: u32, h: u32) -> image::RgbaImage {
    let mut img = image::RgbaImage::new(w, h);
    let mut size = h.min(w) as f32 / 11.0;
    let room = w as f32 * 0.86;
    let tw = sheet::heavy_width(text, size);
    if tw > room {
        size *= room / tw;
    }
    let tw = sheet::heavy_width(text, size);
    let (x, y) = ((w as f32 - tw) / 2.0, h as f32 * 0.78);
    let e = (size / 13.0).max(2.0);
    for i in 0..16 {
        let a = i as f32 / 16.0 * std::f32::consts::TAU;
        sheet::heavy(
            &mut img,
            x + a.cos() * e,
            y + a.sin() * e,
            size,
            image::Rgba([20, 16, 24, 255]),
            text,
        );
    }
    sheet::heavy(
        &mut img,
        x,
        y,
        size,
        image::Rgba([255, 255, 255, 255]),
        text,
    );
    img
}

/// A finished version.
#[derive(Debug, Clone, Serialize)]
pub struct Render {
    pub file: PathBuf,
    pub version: u32,
    pub seconds: f64,
    pub bytes: u64,
    pub width: u32,
    pub height: u32,
    pub timeline: Timeline,
    pub sheet: PathBuf,
}

/// The versions already made, oldest first.
pub fn renders(p: &Project) -> Vec<(u32, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(p.dir.join("renders")) else {
        return vec![];
    };
    let mut l: Vec<(u32, PathBuf)> = rd
        .flatten()
        .filter_map(|e| {
            let f = e.path();
            let v = f
                .file_name()?
                .to_str()?
                .strip_prefix('v')?
                .strip_suffix(".mp4")?;
            Some((v.parse().ok()?, f))
        })
        .collect();
    l.sort();
    l
}

fn atempo(speed: f64) -> String {
    // One atempo goes from 0.5 to 2 without artefacts.
    let mut out = String::new();
    let mut left = speed;
    while left > 2.0 {
        out.push_str("atempo=2,");
        left /= 2.0;
    }
    while left < 0.5 {
        out.push_str("atempo=0.5,");
        left *= 2.0;
    }
    if (left - 1.0).abs() > 1e-6 {
        out.push_str(&format!("atempo={left:.5},"));
    }
    out
}

/// Cuts the video. The montage is kept beside it.
pub fn render(p: &Project, m: &Montage) -> anyhow::Result<Render> {
    let music = p
        .music
        .as_ref()
        .context("the video has no music yet: the user chooses it (video_music)")?;
    ensure!(
        music.file.is_file(),
        "the music file is gone: {}",
        music.file.display()
    );
    let takes = takes(p);
    let mut tl = timeline(m, &music.rhythm, &takes)?;
    let (w, h) = size_of(&p.format)?;
    let dir = p.dir.join("renders");
    std::fs::create_dir_all(&dir)?;
    write_atomic(
        &p.dir.join("montage.json"),
        serde_json::to_string_pretty(m)?.as_bytes(),
    )?;
    let version = renders(p).last().map(|(v, _)| *v).unwrap_or(0) + 1;
    let tmp = dir.join(format!(".v{version}"));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    let r = render_in(p, m, music, &takes, &mut tl, (w, h), version, &tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

#[allow(clippy::too_many_arguments)]
fn render_in(
    p: &Project,
    m: &Montage,
    music: &Music,
    takes: &[Take],
    tl: &mut Timeline,
    (w, h): (u32, u32),
    version: u32,
    tmp: &Path,
) -> anyhow::Result<Render> {
    let take = |n: &str| {
        takes
            .iter()
            .find(|t| t.name == n)
            .context("the take is gone")
    };
    let total = tl.seconds();
    let secs = |images: u32| images as f64 / FPS as f64;

    // The game's sounds, shot after shot, exactly as long as their pictures.
    let mut a: Vec<String> = vec![];
    let mut f = String::new();
    let mut inputs = 0;
    for (i, (x, pl)) in m.shots.iter().zip(&tl.shots).enumerate() {
        let t = take(&pl.take)?;
        let len = secs(pl.end - pl.start);
        let db = x.sfx_db.unwrap_or(0.0);
        if t.sound && db > -59.0 {
            let speed = x.speed.unwrap_or(1.0);
            a.extend(args(&["-i", &s(&t.file)]));
            f.push_str(&format!(
                "[{inputs}:a]atrim=start={:.4}:duration={:.4},asetpts=PTS-STARTPTS,{}aresample=48000,\
                 aformat=channel_layouts=stereo,apad,atrim=0:{len:.6},afade=t=in:d=0.008,afade=t=out:st={:.4}:d=0.02,\
                 volume={db:.1}dB[s{i}];",
                pl.from,
                len * speed,
                atempo(speed),
                (len - 0.02).max(0.0),
            ));
            inputs += 1;
        } else {
            f.push_str(&format!(
                "anullsrc=r=48000:cl=stereo,atrim=0:{len:.6}[s{i}];"
            ));
        }
    }
    for i in 0..tl.shots.len() {
        f.push_str(&format!("[s{i}]"));
    }
    f.push_str(&format!("concat=n={}:v=0:a=1[a]", tl.shots.len()));
    let sfx = tmp.join("sfx.wav");
    a.extend(args(&[
        "-filter_complex",
        &f,
        "-map",
        "[a]",
        "-c:a",
        "pcm_s16le",
    ]));
    a.push(s(&sfx));
    run_ffmpeg(&a).context("cutting the sounds")?;

    // Both at their usual loudness, the music a little lower under a loud sound.
    let part = format!(
        "atrim=start={:.4}:duration={total:.4},asetpts=PTS-STARTPTS,",
        tl.music_at
    );
    let music_in = args(&["-i", &s(&music.file)]);
    let gain = |lufs: Option<f64>, target: f64, more: Option<f64>| {
        lufs.map(|l| (target - l).clamp(-30.0, 24.0)).unwrap_or(0.0) + more.unwrap_or(0.0)
    };
    let mg = gain(loudness(&music_in, &part)?, MUSIC_LUFS, m.music_db);
    let sfx_level = loudness(&args(&["-i", &s(&sfx)]), "")?;
    if sfx_level.is_none() {
        tl.warnings
            .push("no sound effects are heard: the takes are silent".into());
    }
    let sg = gain(sfx_level, SFX_LUFS, m.sfx_db);
    let fade = (60.0 / music.rhythm.bpm * 2.0).min(total / 3.0);
    let mix = tmp.join("mix.wav");
    let mut a = music_in;
    a.extend(args(&["-i", &s(&sfx), "-filter_complex"]));
    a.push(format!(
        "[0:a:0]{part}aresample=48000,aformat=channel_layouts=stereo,volume={mg:.2}dB,afade=t=in:d=0.01,\
         afade=t=out:st={:.4}:d={fade:.4}[m];[1:a]volume={sg:.2}dB,asplit[k][x];\
         [m][k]sidechaincompress=threshold=0.08:ratio=2.5:attack=6:release=200[d];\
         [d][x]amix=inputs=2:normalize=0:duration=longest,alimiter=limit=0.89:level=0,atrim=0:{total:.6}[a]",
        total - fade
    ));
    a.extend(args(&["-map", "[a]", "-ar", "48000", "-c:a", "pcm_s16le"]));
    a.push(s(&mix));
    run_ffmpeg(&a).context("mixing the music and the sounds")?;

    // The pictures.
    let mut a: Vec<String> = vec![];
    let mut f = String::new();
    let mut extra: Vec<PathBuf> = vec![];
    let shots = tl.shots.len();
    for (i, (x, pl)) in m.shots.iter().zip(&tl.shots).enumerate() {
        let t = take(&pl.take)?;
        let n = pl.end - pl.start;
        let speed = x.speed.unwrap_or(1.0);
        a.extend(args(&[
            "-ss",
            &format!("{:.4}", pl.from),
            "-t",
            &format!("{:.4}", secs(n) * speed + 0.1),
            "-i",
            &s(&t.file),
        ]));
        let zoom = match x.effect.as_deref() {
            Some("punch") => Some("1+0.07*exp(-7*t)".to_string()),
            Some("push") => Some(format!("1+0.08*t/{:.4}", secs(n))),
            _ => None,
        };
        f.push_str(&format!(
            "[{i}:v]setpts=(PTS-STARTPTS)/{speed},fps={FPS},scale={w}:{h}:force_original_aspect_ratio=increase:flags=lanczos,\
             crop={w}:{h},setsar=1,tpad=stop_mode=clone:stop_duration=1,trim=end_frame={n},setpts=PTS-STARTPTS"
        ));
        if let Some(z) = zoom {
            f.push_str(&format!(
                ",scale=w='2*trunc({w}*({z})/2)':h='2*trunc({h}*({z})/2)':eval=frame:flags=bicubic,crop={w}:{h}"
            ));
        }
        if x.effect.as_deref() == Some("flash") {
            f.push_str(",fade=t=in:st=0:d=0.14:color=white");
        }
        f.push_str(",setsar=1,format=yuv420p");
        match x.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
            Some(text) => {
                let png = tmp.join(format!("text-{i}.png"));
                std::fs::write(&png, sheet::png(&words(text, w, h))?)?;
                f.push_str(&format!(
                    "[c{i}];[c{i}][{}:v]overlay=0:0,setsar=1,format=yuv420p[v{i}];",
                    shots + extra.len()
                ));
                extra.push(png);
            }
            None => f.push_str(&format!("[v{i}];")),
        }
    }
    for i in 0..shots {
        f.push_str(&format!("[v{i}]"));
    }
    f.push_str(&format!("concat=n={shots}:v=1:a=0[cut]"));
    let mut last = "cut";
    if let Some(l) = &m.logo {
        ensure!(l.image.is_file(), "no logo {}", l.image.display());
        let beat = 60.0 / music.rhythm.bpm;
        let at = (total - l.beats.max(1.0) * beat).max(0.0);
        // The picture darkens and the logo appears in half a beat, in the middle.
        let d = beat / 2.0;
        f.push_str(&format!(
            ";color=black:s={w}x{h}:r={FPS}:d={total:.4},format=yuva420p,colorchannelmixer=aa=0.55,\
             fade=t=in:st={at:.4}:d={d:.4}:alpha=1[dark];[cut][dark]overlay=0:0:shortest=1[under];\
             [{}:v]format=rgba,scale={}:{}:force_original_aspect_ratio=decrease,fade=t=in:st={at:.4}:d={d:.4}:alpha=1[logo];\
             [under][logo]overlay=(W-w)/2:(H-h)/2:shortest=1[end]",
            shots + extra.len(),
            w * 6 / 10,
            h * 6 / 10,
        ));
        last = "end";
    }
    f.push_str(&format!(
        ";[{last}]fade=t=out:st={:.4}:d=0.25,format=yuv420p[out]",
        (total - 0.25).max(0.0)
    ));
    for png in &extra {
        a.extend(args(&["-i", &s(png)]));
    }
    let mut next = shots + extra.len();
    if let Some(l) = &m.logo {
        // Looped: a single picture has no time to fade in.
        let r = FPS.to_string();
        a.extend(args(&["-loop", "1", "-framerate", &r, "-i", &s(&l.image)]));
        next += 1;
    }
    a.extend(args(&["-i", &s(&mix)]));
    let out = p.dir.join("renders").join(format!("v{version}.mp4"));
    let part_file = tmp.join("video.mp4");
    // A minute stays under Roblox's 100 MB.
    a.extend(args(&[
        "-filter_complex",
        &f,
        "-map",
        "[out]",
        "-map",
        &format!("{next}:a"),
        "-c:v",
        "libx264",
        "-preset",
        if cfg!(test) { "ultrafast" } else { "medium" },
        "-crf",
        "18",
        "-maxrate",
        "12M",
        "-bufsize",
        "24M",
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        "192k",
        "-t",
        &format!("{total:.6}"),
        "-movflags",
        "+faststart",
    ]));
    a.push(s(&part_file));
    run_ffmpeg(&a).context("cutting the pictures")?;
    std::fs::rename(&part_file, &out)?;
    std::fs::write(out.with_extension("json"), serde_json::to_string_pretty(m)?)?;

    let bytes = std::fs::metadata(&out)?.len();
    if total > ROBLOX_MAX_S {
        tl.warnings.push(format!(
            "{total:.0} s: Roblox takes 60 s at most for a game page"
        ));
    }
    if bytes > ROBLOX_MAX_BYTES {
        tl.warnings.push("over 100 MB: Roblox refuses it".into());
    }
    if p.format != "16:9" {
        tl.warnings
            .push("not 16:9: for social networks, not for the Roblox page".into());
    }
    let sheet_file = out.with_extension("jpg");
    std::fs::write(&sheet_file, montage_sheet(p, tl, &out)?)?;
    Ok(Render {
        file: out,
        version,
        seconds: total,
        bytes,
        width: w,
        height: h,
        timeline: tl.clone(),
        sheet: sheet_file,
    })
}

/// One picture per shot, in order, from the finished video (at most 24, spread).
fn montage_sheet(p: &Project, tl: &Timeline, file: &Path) -> anyhow::Result<Vec<u8>> {
    let n = tl.shots.len();
    let pick: Vec<usize> = if n <= 24 {
        (0..n).collect()
    } else {
        (0..24).map(|i| i * n / 24).collect()
    };
    let mut cells = vec![];
    for i in pick {
        let x = &tl.shots[i];
        let mid = (x.start + x.end) as f64 / 2.0 / FPS as f64;
        if let Ok(image) = frame(file, mid, 380) {
            cells.push(Cell {
                image,
                badge: (i + 1).to_string(),
                caption: format!("{:.1} s  {}", x.start as f64 / FPS as f64, x.take),
            });
        }
    }
    ensure!(!cells.is_empty(), "the video has no picture");
    let cols = if p.format == "16:9" { 4 } else { 6 };
    let w = if p.format == "16:9" { 380 } else { 250 };
    sheet::jpeg(&sheet::grid(&cells, cols, w, Some(&p.title)), 80)
}

/// The montage as last written (`montage.json`), for a render after a change by hand.
pub fn montage(p: &Project) -> anyhow::Result<Montage> {
    let f = p.dir.join("montage.json");
    let t = std::fs::read_to_string(&f).context("this video has no montage yet: give its shots")?;
    serde_json::from_str(&t).with_context(|| format!("{} cannot be read", f.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::beats::testmusic;

    fn have_ffmpeg() -> bool {
        find_program("ffmpeg").is_some() && find_program("ffprobe").is_some()
    }

    fn wav(path: &Path, x: &[f32]) {
        let mut b: Vec<u8> = vec![];
        let n = (x.len() * 2) as u32;
        b.extend(b"RIFF");
        b.extend((36 + n).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(beats::RATE.to_le_bytes());
        b.extend((beats::RATE * 2).to_le_bytes());
        b.extend(2u16.to_le_bytes());
        b.extend(16u16.to_le_bytes());
        b.extend(b"data");
        b.extend(n.to_le_bytes());
        for v in x {
            b.extend(((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
        }
        std::fs::write(path, b).unwrap();
    }

    fn take(name: &str, seconds: f64, hits: &[f64]) -> Take {
        Take {
            name: name.into(),
            file: PathBuf::from(format!("takes/{name}.mp4")),
            seconds,
            width: 1920,
            height: 1080,
            filmed_width: 1920,
            sound: true,
            hits: hits.to_vec(),
            motion: String::new(),
            about: String::new(),
        }
    }

    fn shot(take: &str, beats: f64) -> Shot {
        Shot {
            take: take.into(),
            beats,
            from: None,
            hit: None,
            on: None,
            speed: None,
            effect: None,
            text: None,
            sfx_db: None,
        }
    }

    fn even(bpm: f64, seconds: f64) -> Rhythm {
        let step = 60.0 / bpm;
        let beats: Vec<f64> = (0..)
            .map(|i| i as f64 * step)
            .take_while(|t| *t < seconds)
            .collect();
        let bars = beats.len() / 4;
        Rhythm {
            bpm,
            seconds,
            beats,
            first_bar: 0,
            energy: vec![5; bars],
            drops: vec![],
            steady: true,
        }
    }

    #[test]
    fn cuts_fall_on_beats_and_never_drift() {
        // 97 beats a minute: a beat is not a whole number of images.
        let r = even(97.0, 120.0);
        let takes = [take("01-run", 30.0, &[]), take("02-boss", 30.0, &[12.0])];
        let shots = (0..60)
            .map(|i| shot(if i % 2 == 0 { "run" } else { "02-boss" }, 1.0))
            .collect();
        let m = Montage {
            start_bar: Some(3),
            shots,
            ..Default::default()
        };
        let t = timeline(&m, &r, &takes).unwrap();
        for (i, p) in t.shots.iter().enumerate() {
            let want = i as f64 * 60.0 / 97.0;
            assert!((p.start as f64 / 60.0 - want).abs() <= 0.0084, "cut {i}");
        }
        assert!(t.shots.windows(2).all(|w| w[0].end == w[1].start));
        assert!((t.music_at - 8.0 * 60.0 / 97.0).abs() < 1e-9);
    }

    #[test]
    fn the_strong_moment_falls_on_a_beat() {
        let r = even(120.0, 60.0);
        let takes = [take("01-boss", 8.0, &[3.2])];
        let mut x = shot("01-boss", 4.0);
        // Alone, the strongest moment goes on the second beat of the shot.
        let m = |x: &Shot| Montage {
            shots: vec![x.clone()],
            ..Default::default()
        };
        assert!((timeline(&m(&x), &r, &takes).unwrap().shots[0].from - 2.7).abs() < 1e-6);
        x.hit = Some(3.2);
        x.on = Some(2.0);
        x.speed = Some(0.5);
        assert!((timeline(&m(&x), &r, &takes).unwrap().shots[0].from - 2.7).abs() < 1e-6);
        // Too early in the take for that beat, both ways at once, past the end.
        x.hit = Some(0.1);
        assert!(
            timeline(&m(&x), &r, &takes)
                .unwrap_err()
                .to_string()
                .contains("another beat")
        );
        x.from = Some(1.0);
        assert!(timeline(&m(&x), &r, &takes).is_err());
        x.hit = None;
        x.from = Some(7.9);
        assert!(
            timeline(&m(&x), &r, &takes)
                .unwrap_err()
                .to_string()
                .contains("goes past the end")
        );
        let e = timeline(&m(&shot("nope", 4.0)), &r, &takes)
            .unwrap_err()
            .to_string();
        assert!(e.contains("01-boss"), "{e}");
    }

    /// A whole video: two takes with a flash and a beep, cut on drums, then read back.
    #[test]
    fn renders_on_the_music() {
        if !have_ffmpeg() {
            eprintln!("skipped: no ffmpeg");
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let song = d.path().join("song.wav");
        wav(&song, &testmusic::drums(120.0, 30.0, 0.0, 0));
        let mut p = Project {
            title: "Boat Race trailer".into(),
            game: "boat-race".into(),
            format: "16:9".into(),
            created: 1,
            music: None,
            dir: d.path().join("boat-race-trailer"),
        };
        save(&p).unwrap();
        assert!(set_music(&mut p, None, "Song", &song, " ").is_err());
        set_music(&mut p, None, "Song", &song, "la première").unwrap();
        // Red (then blue) for 4 s with a white image and a beep at 2.0 s.
        for (name, color) in [("run", "red"), ("boss", "blue")] {
            let f = d.path().join(format!("{name}.mp4"));
            let mut a = args(&[
                "-f",
                "lavfi",
                "-i",
                &format!(
                    "color={color}:s=640x360:r=60:d=4,drawbox=c=white:t=fill:enable='between(t,2,2.1)'"
                ),
                "-f",
                "lavfi",
                "-i",
                "aevalsrc='if(between(t,2,2.15),0.8*sin(2*PI*900*t)*exp(-30*(t-2)),0)':s=48000:d=4",
                "-c:v",
                "libx264",
                "-preset",
                "ultrafast",
                "-c:a",
                "aac",
            ]);
            a.push(s(&f));
            run_ffmpeg(&a).unwrap();
            let t = add_take(
                &p,
                name,
                "",
                &Source {
                    video: f,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(t.sound && (t.hits[0] - 2.0).abs() < 0.04, "{t:?}");
            assert!((t.seconds - 4.0).abs() < 0.05);
            assert_eq!(t.motion.len(), 8);
        }
        let l = takes(&p);
        assert_eq!(
            l.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
            ["01-run", "02-boss"]
        );
        assert!(!take_sheet(&l[0]).unwrap().is_empty());
        let logo = d.path().join("logo.png");
        std::fs::write(
            &logo,
            sheet::png(&image::RgbaImage::from_pixel(
                64,
                64,
                image::Rgba([0, 255, 0, 255]),
            ))
            .unwrap(),
        )
        .unwrap();
        let mut shots = vec![
            shot("run", 2.0),
            shot("boss", 1.0),
            shot("run", 1.0),
            shot("boss", 4.0),
        ];
        shots[1].effect = Some("punch".into());
        shots[2].text = Some("Race".into());
        shots[2].from = Some(0.2);
        shots[3].speed = Some(0.5);
        let m = Montage {
            start_bar: Some(2),
            shots,
            logo: Some(Logo {
                image: logo,
                beats: 2.0,
            }),
            ..Default::default()
        };
        let r = render(&p, &m).unwrap();
        assert_eq!((r.version, r.width, r.height), (1, 1920, 1080));
        let pr = probe(&r.file).unwrap();
        assert!((pr.seconds - 4.0).abs() < 0.05 && pr.audio, "{pr:?}");
        // The colour changes at 1.0, 1.5 and 2.0 s: the image before the cut and the one after.
        let red = |t: f64| {
            let i = frame(&r.file, t, 64).unwrap();
            let c = i.get_pixel(5, 5);
            c[0] > 150 && c[2] < 100
        };
        for (cut, after) in [(1.0, false), (1.5, true), (2.0, false)] {
            assert_eq!(red(cut - 0.025), !after, "before {cut}");
            assert_eq!(red(cut + 0.009), after, "after {cut}");
        }
        // The first take's flash falls on beat 1 of its shot (0.5 s).
        let white = |t: f64| {
            frame(&r.file, t, 64).unwrap().get_pixel(32, 18).0[..3]
                .iter()
                .all(|c| *c > 200)
        };
        assert!(white(0.53) && !white(0.45));
        // The logo is there at the end, and the montage kept for the next change.
        assert!(frame(&r.file, 3.6, 64).unwrap().get_pixel(32, 18)[1] > 150);
        assert_eq!(montage(&p).unwrap(), m);
        assert!(r.sheet.is_file() && !p.dir.join("renders/.v1").exists());
        assert_eq!(render(&p, &m).unwrap().version, 2);
    }
}

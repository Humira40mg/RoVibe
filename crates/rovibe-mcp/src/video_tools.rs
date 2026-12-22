//! `video_project`, `video_music` and `video_montage`: the video editor's tools around the filming
//! (filming.rs). The work is in rovibe_core::video; this turns it into short texts an agent reads.


use anyhow::Context;
use rmcp::schemars::{self, JsonSchema};
use rovibe_core::beats::{BAR, Rhythm};
use rovibe_core::games::Game;
use rovibe_core::util::expand_tilde;
use rovibe_core::{Ctx, assets, journal, video};
use serde::{Deserialize, Serialize};

use crate::filming::take_line;

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ProjectArgs {
    /// Game slug; defaults to yours.
    pub game: Option<String>,
    /// Start a new video with this title. Without it: what exists.
    pub title: Option<String>,
    /// `16:9` (default, the Roblox page), `9:16` or `1:1` (social networks). With `title`.
    pub format: Option<String>,
    /// Which video (its folder name); default: the newest.
    pub video: Option<String>,
    /// Add this video file as a take (something the user recorded), named `name`.
    pub import: Option<String>,
    pub name: Option<String>,
    pub about: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct MusicArgs {
    /// Game slug; defaults to yours.
    pub game: Option<String>,
    pub video: Option<String>,
    /// List the library's other musics too.
    pub all: Option<bool>,
    /// The music the user chose: its asset id…
    pub choose: Option<i64>,
    /// …or an audio file they gave.
    pub file: Option<String>,
    /// The user's words choosing it. Needed to set the music.
    pub user_said: Option<String>,
}

/// One shot. Give `from` or `hit`, not both; with neither, the take's strongest sound falls on a beat.
#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct ShotArg {
    /// The take's name (`03-boss`).
    pub take: String,
    /// How long it lasts, in beats.
    pub beats: f64,
    /// Second of the take it starts at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<f64>,
    /// Second of the take that must fall on beat `on` of the shot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hit: Option<f64>,
    /// 0 is the cut (default).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on: Option<f64>,
    /// 0.5: slow motion; 2: twice as fast.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed: Option<f64>,
    /// `punch` (small zoom on the cut), `push` (slow zoom in), `flash`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effect: Option<String>,
    /// A few words at the bottom that describe the gameplay.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Its sounds louder or quieter, in dB (-60: off).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sfx_db: Option<f64>,
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
pub struct LogoArg {
    /// PNG file of the game's logo.
    pub image: String,
    /// How many of the last beats it shows.
    pub beats: f64,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct MontageArgs {
    /// Game slug; defaults to yours.
    pub game: Option<String>,
    pub video: Option<String>,
    /// The shots in order. Without them: montage.json of the video's folder, as you changed it.
    pub shots: Option<Vec<ShotArg>>,
    /// Bar of the music the video starts on; default: the loudest stretch of that length.
    pub start_bar: Option<usize>,
    /// Music louder or quieter than the usual balance, in dB.
    pub music_db: Option<f64>,
    /// The game's sounds louder or quieter than the usual balance, in dB.
    pub sfx_db: Option<f64>,
    pub logo: Option<LogoArg>,
}

fn mmss(t: f64) -> String {
    format!("{}:{:04.1}", (t / 60.0) as u64, t % 60.0)
}

/// What an editor needs to know of a music to cut on it.
pub fn rhythm_text(r: &Rhythm) -> String {
    let energy: Vec<String> = r
        .energy
        .chunks(4)
        .map(|c| c.iter().map(|e| e.to_string()).collect())
        .collect();
    let mut out = format!(
        "{:.1} BPM: a beat lasts {:.3} s, a bar {:.2} s; {} bars, {}.\nLoudness per bar (0 to 9), by groups of 4 bars: {}\n",
        r.bpm,
        60.0 / r.bpm,
        60.0 / r.bpm * BAR as f64,
        r.bars(),
        mmss(r.seconds),
        energy.join(" "),
    );
    out.push_str(&if r.drops.is_empty() {
        "No sudden rise.".to_string()
    } else {
        format!(
            "Rises at bar {}.",
            r.drops
                .iter()
                .map(|b| format!("{b} ({})", mmss(r.time(r.bar_beat(*b) as f64))))
                .collect::<Vec<_>>()
                .join(", ")
        )
    });
    for s in [15.0, 30.0] {
        if r.seconds > s + 5.0 {
            out.push_str(&format!(" Best {s:.0} s: from bar {}.", r.best_start(s)));
        }
    }
    if !r.steady {
        out.push_str(" The tempo moves: check the cuts by ear with the user.");
    }
    out
}

fn status(p: &video::Project) -> String {
    let mut out = format!(
        "« {} » ({}, {}), in {}\n",
        p.title,
        video::id(p),
        p.format,
        p.dir.display()
    );
    match &p.music {
        Some(m) => out.push_str(&format!(
            "Music: {} (chosen by the user: « {} »)\n{}\n",
            m.name,
            m.chosen,
            rhythm_text(&m.rhythm)
        )),
        None => out.push_str("Music: not chosen yet (video_music).\n"),
    }
    let takes = video::takes(p);
    if takes.is_empty() {
        out.push_str("No take yet (video_shoot).\n");
    }
    for t in takes {
        out.push_str(&format!(
            "- {} ({:.1} s): {}\n",
            t.name,
            t.seconds,
            take_line(&t)
        ));
    }
    if let Some((v, f)) = video::renders(p).last() {
        out.push_str(&format!("Latest version: v{v}, {}\n", f.display()));
    }
    out
}

/// Text, and a picture when there is one.
pub type Answer = (String, Option<(Vec<u8>, String)>);

fn jpeg(b: Vec<u8>) -> Option<(Vec<u8>, String)> {
    Some((b, "image/jpeg".into()))
}

pub fn project(ctx: &Ctx, g: &Game, a: &ProjectArgs) -> anyhow::Result<Answer> {
    if let Some(t) = a.title.as_deref().filter(|t| !t.trim().is_empty()) {
        let p = video::create(&ctx.config, g, t, a.format.as_deref().unwrap_or("16:9"))?;
        let _ = journal::log(
            &ctx.db,
            &crate::agent_label(),
            Some(g.id),
            "video.create",
            &serde_json::json!({ "video": video::id(&p), "title": p.title }),
        );
        return Ok((status(&p), None));
    }
    if let Some(f) = &a.import {
        let p = video::project(&ctx.config, g, a.video.as_deref())?;
        let f = expand_tilde(f);
        let stem = f
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let t = video::add_take(
            &p,
            a.name.as_deref().unwrap_or(&stem),
            a.about.as_deref().unwrap_or(""),
            &video::Source {
                video: f,
                ..Default::default()
            },
        )?;
        return Ok((
            format!(
                "Take « {} »: {:.1} s, {}×{} px.\n{}",
                t.name,
                t.seconds,
                t.width,
                t.height,
                take_line(&t)
            ),
            jpeg(video::take_sheet(&t)?),
        ));
    }
    let all = video::projects(&ctx.config, g)?;
    if all.is_empty() {
        return Ok((
            format!("« {} » has no video yet: start one with title.", g.name),
            None,
        ));
    }
    let p = video::project(&ctx.config, g, a.video.as_deref())?;
    let mut out = status(&p);
    let others: Vec<String> = all
        .iter()
        .filter(|o| o.dir != p.dir)
        .map(|o| format!("{} (« {} »)", video::id(o), o.title))
        .collect();
    if !others.is_empty() {
        out.push_str(&format!(
            "Other videos of this game: {}\n",
            others.join(", ")
        ));
    }
    Ok((out, None))
}

pub fn music(ctx: &Ctx, g: &Game, a: &MusicArgs) -> anyhow::Result<String> {
    if a.choose.is_some() || a.file.is_some() {
        let mut p = video::project(&ctx.config, g, a.video.as_deref())?;
        let (asset, name, file) = match (a.choose, &a.file) {
            (Some(id), _) => {
                let x = assets::get(&ctx.db, id)?;
                anyhow::ensure!(
                    matches!(x.kind.as_str(), "music" | "sfx" | "voice"),
                    "asset {id} is not a music"
                );
                (Some(id), x.name, expand_tilde(&x.file_path))
            }
            (None, Some(f)) => {
                let f = expand_tilde(f);
                let n = f
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                (None, n, f)
            }
            _ => unreachable!("one of them is given"),
        };
        video::set_music(
            &mut p,
            asset,
            &name,
            &file,
            a.user_said.as_deref().unwrap_or(""),
        )?;
        let m = p.music.as_ref().context("no music")?;
        return Ok(format!("Music: {}.\n{}", m.name, rhythm_text(&m.rhythm)));
    }
    let l = video::musics(&ctx.db, g, a.all.unwrap_or(false))?;
    if l.is_empty() {
        return Ok(format!(
            "The asset library has no music for « {} ». Ask the user for a file, or list the whole library (all: true).",
            g.name
        ));
    }
    let mut out = String::new();
    for m in &l {
        out.push_str(&format!(
            "- {} « {} »{}{}{}{}\n",
            m.asset,
            m.name,
            m.seconds
                .map(|s| format!(", {}", mmss(s)))
                .unwrap_or_default(),
            m.mood
                .as_ref()
                .map(|x| format!(", {x}"))
                .unwrap_or_default(),
            if m.in_game { "" } else { " (not in this game)" },
            m.description
                .as_ref()
                .map(|d| format!(": {}", d.chars().take(140).collect::<String>()))
                .unwrap_or_default(),
        ));
    }
    out.push_str(
        "The user chooses: propose two or three by name, say which you would take and why, and wait. Musics with sung words are \
         refused by Roblox on a game page.",
    );
    Ok(out)
}

pub fn montage(p: &video::Project, a: MontageArgs) -> anyhow::Result<Answer> {
    let m = match a.shots {
        Some(shots) => video::Montage {
            start_bar: a.start_bar,
            music_db: a.music_db,
            sfx_db: a.sfx_db,
            shots: serde_json::from_value(serde_json::to_value(shots)?)?,
            logo: a.logo.map(|l| video::Logo {
                image: expand_tilde(&l.image),
                beats: l.beats,
            }),
        },
        None => {
            let mut m = video::montage(p)?;
            m.start_bar = a.start_bar.or(m.start_bar);
            m.music_db = a.music_db.or(m.music_db);
            m.sfx_db = a.sfx_db.or(m.sfx_db);
            m
        }
    };
    let r = video::render(p, &m)?;
    let mut out = format!(
        "v{}: {}\n{:.1} s, {}×{}, {:.0} MB; starts on bar {} of the music. Every cut is on its beat.\nCuts (s): {}",
        r.version,
        r.file.display(),
        r.seconds,
        r.width,
        r.height,
        r.bytes as f64 / 1e6,
        r.timeline.start_bar,
        r.timeline
            .shots
            .iter()
            .map(|s| format!("{:.2}", s.start as f64 / video::FPS as f64))
            .collect::<Vec<_>>()
            .join(" "),
    );
    for w in &r.timeline.warnings {
        out.push_str(&format!("\n! {w}"));
    }
    out.push_str(&format!(
        "\nLook at the sheet (one picture per shot), fix what is empty, dark or unclear, then give the user the link: \
         [{}](<{}>)",
        p.title,
        r.file.display()
    ));
    Ok((out, jpeg(std::fs::read(&r.sheet)?)))
}

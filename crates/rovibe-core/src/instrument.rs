//! Instrumentation template (plan §7.1): the same small server module in every game, through which
//! the game logs its own analytics events (onboarding funnel, custom events, economy, progression).
//!
//! RoVibe writes the module once and never rewrites it (each game's agents fill its tables); the
//! `rovibe-stats` skill tells agents how to use it.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use rusqlite::Connection;
use serde::Serialize;
use serde_json::Value;

use crate::config::Config;
use crate::games::Game;

const LUAU_STATS: &str = include_str!("../templates/stats/luau/Stats.luau");
const LUAU_AUTO: &str = include_str!("../templates/stats/luau/StatsAuto.server.luau");
const TS_STATS: &str = include_str!("../templates/stats/ts/stats.ts");
const TS_AUTO: &str = include_str!("../templates/stats/ts/stats-auto.server.ts");
const LUAU_LIVE: &str = include_str!("../templates/stats/luau/Live.luau");
const LUAU_LIVE_AUTO: &str = include_str!("../templates/stats/luau/LiveAuto.server.luau");
const TS_LIVE: &str = include_str!("../templates/stats/ts/live.ts");
const TS_LIVE_AUTO: &str = include_str!("../templates/stats/ts/live-auto.server.ts");

type Files = [(&'static str, &'static str); 4];

const LUAU_FILES: Files = [
    ("Stats.luau", LUAU_STATS),
    ("StatsAuto.server.luau", LUAU_AUTO),
    ("Live.luau", LUAU_LIVE),
    ("LiveAuto.server.luau", LUAU_LIVE_AUTO),
];
const TS_FILES: Files = [
    ("stats.ts", TS_STATS),
    ("stats-auto.server.ts", TS_AUTO),
    ("live.ts", TS_LIVE),
    ("live-auto.server.ts", TS_LIVE_AUTO),
];
pub const SKILL: &str = include_str!("../templates/skills/rovibe-stats/SKILL.md");
pub const NOTE_TITLE: &str = "Stats instrumentation";

#[derive(Debug, Clone, Serialize)]
pub struct Installed {
    pub language: String,
    /// Folder the module files are in.
    pub folder: PathBuf,
    /// Where the module is in the game tree, for `require`.
    pub module: String,
    pub written: Vec<PathBuf>,
    /// Files already there, left untouched.
    pub kept: Vec<PathBuf>,
    /// Memory note created to describe it, if there was none.
    pub note: Option<String>,
}

/// The language of a code folder: the game's, or guessed from its files.
fn language(game: &Game, code: &Path) -> anyhow::Result<String> {
    if let Some(l) = &game.language {
        return Ok(l.clone());
    }
    let pkg = std::fs::read_to_string(code.join("package.json")).unwrap_or_default();
    if pkg.contains("@rbxts/") || code.join("tsconfig.json").exists() {
        return Ok("roblox-ts".into());
    }
    if code.join("default.project.json").exists() {
        return Ok("luau".into());
    }
    bail!(
        "cannot tell the language of « {} »: rovibe game set-language {} luau|roblox-ts",
        game.name,
        game.slug
    )
}

/// The folder ServerScriptService is synced from, and its instance path, from a Rojo project tree:
/// `"ServerScriptService": {"$path": "src/server"}` or a child with a `$path`
/// (`"ServerScriptService": {"Server": {"$path": "src/server"}}`).
pub fn server_folder(project: &Value) -> Option<(String, String)> {
    let sss = &project["tree"]["ServerScriptService"];
    if let Some(p) = sss["$path"].as_str() {
        return Some((p.to_string(), "ServerScriptService".into()));
    }
    let obj = sss.as_object()?;
    obj.iter()
        .filter(|(k, _)| !k.starts_with('$'))
        .find_map(|(k, v)| {
            v["$path"]
                .as_str()
                .map(|p| (p.to_string(), format!("ServerScriptService.{k}")))
        })
}

fn write_new(path: &Path, contents: &str, out: &mut Installed) -> anyhow::Result<()> {
    if path.exists() {
        out.kept.push(path.to_path_buf());
        return Ok(());
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    crate::util::write_atomic(path, contents.as_bytes())?;
    out.written.push(path.to_path_buf());
    Ok(())
}

type Target = (PathBuf, String, PathBuf, String, Files);

/// Where the module goes: (code folder, language, module folder, module instance path, files).
fn target(cfg: &Config, game: &Game) -> anyhow::Result<Target> {
    let code = crate::games::folders(cfg, game)
        .get("code")
        .cloned()
        .filter(|p| p.is_dir())
        .with_context(|| format!("« {} » has no code folder on disk", game.slug))?;
    let lang = language(game, &code)?;
    let project: Value = std::fs::read_to_string(code.join("default.project.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    let (folder, module, files): (PathBuf, String, Files) = if lang == "roblox-ts" {
        // roblox-ts compiles src/server to the folder the project maps into ServerScriptService.
        let (_, inst) = server_folder(&project)
            .unwrap_or_else(|| ("out/server".into(), "ServerScriptService.TS".into()));
        (
            code.join("src/server/rovibe"),
            format!("{inst}.rovibe.stats"),
            TS_FILES,
        )
    } else {
        let (path, inst) = server_folder(&project).with_context(|| {
            format!(
                "{} maps no folder into ServerScriptService: add the module by hand (rovibe stats instrument --print)",
                code.join("default.project.json").display()
            )
        })?;
        (
            code.join(path).join("RoVibe"),
            format!("{inst}.RoVibe.Stats"),
            LUAU_FILES,
        )
    };
    Ok((code, lang, folder, module, files))
}

/// The module's folder when the game already has it.
pub fn installed(cfg: &Config, game: &Game) -> Option<PathBuf> {
    let (_, _, folder, _, files) = target(cfg, game).ok()?;
    folder.join(files[0].0).is_file().then_some(folder)
}

/// Adds the module to a game's code (only the files that are missing), the agents' skill, and a
/// memory note describing it.
pub fn install(conn: &Connection, cfg: &Config, game: &Game) -> anyhow::Result<Installed> {
    let (code, lang, folder, module, files) = target(cfg, game)?;
    let mut out = Installed {
        language: lang.clone(),
        folder: folder.clone(),
        module: module.clone(),
        written: vec![],
        kept: vec![],
        note: None,
    };
    for (name, text) in files {
        write_new(&folder.join(name), text, &mut out)?;
    }
    // The skill is RoVibe's: refreshed like the language skills.
    let skill = code.join(".claude/skills/rovibe-stats/SKILL.md");
    if std::fs::read_to_string(&skill).ok().as_deref() != Some(SKILL) {
        std::fs::create_dir_all(skill.parent().unwrap_or(&code))?;
        crate::util::write_atomic(&skill, SKILL.as_bytes())?;
        out.written.push(skill);
    } else {
        out.kept.push(skill);
    }
    // A memory note agents find when they search for stats or analytics.
    if let Some(env) = cfg.environment(&game.environment) {
        let path = format!("{}/{NOTE_TITLE}", game.slug);
        crate::memory::sync(conn, env)?;
        if crate::memory::find(conn, &env.name, &path)?.is_none() {
            let rel = folder
                .strip_prefix(&code)
                .unwrap_or(&folder)
                .display()
                .to_string();
            let body = format!(
                "The game logs its analytics events through the RoVibe Stats module: `{module}` \
                 (`{rel}/`). Use the `rovibe-stats` skill.\n\n\
                 Sessions and players online are recorded by `Live` (next to it) for RoVibe's live stats.\n\n\
                 ## Onboarding funnel\n\n1. Joined (logged on join)\n\n\
                 ## Custom events\n\nNone yet.\n\n\
                 ## Economy and progression\n\nNone yet.\n\n\
                 Keep this note up to date when you add steps, events or currencies: what, and where it is logged.\n"
            );
            let w = crate::memory::write(
                conn,
                cfg,
                env,
                &crate::memory::WriteNote {
                    note: path,
                    game: Some(game.slug.clone()),
                    kind: Some("system".into()),
                    body,
                    tags: Some(vec!["stats".into(), "analytics".into()]),
                    files: Some(files.iter().map(|f| format!("{rel}/{}", f.0)).collect()),
                    author: "rovibe".into(),
                    ..Default::default()
                },
            )?;
            out.note = Some(w.path);
        }
    }
    Ok(out)
}

/// The template files, for adding by hand.
pub fn template(language: &str) -> Files {
    if language == "roblox-ts" {
        TS_FILES
    } else {
        LUAU_FILES
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_the_server_folder() {
        assert_eq!(
            server_folder(
                &json!({"tree": {"ServerScriptService": {"$path": "src/ServerScriptService"}}})
            ),
            Some((
                "src/ServerScriptService".into(),
                "ServerScriptService".into()
            ))
        );
        assert_eq!(
            server_folder(
                &json!({"tree": {"ServerScriptService": {"$className": "ServerScriptService", "Server": {"$path": "src/server"}}}})
            ),
            Some(("src/server".into(), "ServerScriptService.Server".into()))
        );
        assert_eq!(server_folder(&json!({"tree": {}})), None);
    }

    #[test]
    fn installs_once_and_keeps_edits() {
        let (conn, cfg, d) = crate::memory::tests::setup();
        let code = d.path().join("Boat Race/code");
        std::fs::create_dir_all(&code).unwrap();
        std::fs::write(
            code.join("default.project.json"),
            r#"{"name":"x","tree":{"$className":"DataModel","ServerScriptService":{"$path":"src/ServerScriptService"}}}"#,
        )
        .unwrap();
        let g = crate::games::get(&conn, "boat-race").unwrap();
        assert_eq!(installed(&cfg, &g), None);
        let r = install(&conn, &cfg, &g).unwrap();
        assert_eq!(r.language, "luau");
        assert_eq!(r.module, "ServerScriptService.RoVibe.Stats");
        let stats = code.join("src/ServerScriptService/RoVibe/Stats.luau");
        assert!(stats.is_file());
        assert!(
            code.join("src/ServerScriptService/RoVibe/StatsAuto.server.luau")
                .is_file()
        );
        assert!(code.join(".claude/skills/rovibe-stats/SKILL.md").is_file());
        assert!(
            code.join("src/ServerScriptService/RoVibe/Live.luau")
                .is_file()
        );
        assert_eq!(r.note.as_deref(), Some("boat-race/Stats instrumentation"));
        // The agent's edits are never overwritten; the note is not written twice.
        std::fs::write(&stats, "-- edited").unwrap();
        let r = install(&conn, &cfg, &g).unwrap();
        assert!(r.written.is_empty(), "{:?}", r.written);
        assert_eq!(r.kept.len(), 5, "{:?}", r.kept); // the four files and the skill
        assert!(r.note.is_none());
        assert_eq!(
            installed(&cfg, &g),
            Some(code.join("src/ServerScriptService/RoVibe"))
        );
        assert_eq!(std::fs::read_to_string(&stats).unwrap(), "-- edited");
    }
}

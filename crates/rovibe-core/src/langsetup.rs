//! Per-game language setup (plan §6.5, step 4): which Claude Code skill and instructions agents get in
//! a game's code folder. A `roblox-ts` game gets the `roblox-ts` skill; a `luau` game gets `luau-rojo`
//! and has every TypeScript skill or plugin named in the config switched off, *for that project only*.
//!
//! RoVibe only rewrites what it wrote: skill files carry a marker, `CLAUDE.md` has a delimited block,
//! and `.claude/settings.json` is merged key by key.

use std::path::{Path, PathBuf};

use anyhow::Context;
use serde_json::{Map, Value, json};

use crate::config::Config;
use crate::games::Game;

const ROBLOX_TS_SKILL: &str = include_str!("../templates/skills/roblox-ts/SKILL.md");
const LUAU_ROJO_SKILL: &str = include_str!("../templates/skills/luau-rojo/SKILL.md");
const MARKER: &str = "<!-- Installed by RoVibe";
const BEGIN: &str =
    "<!-- rovibe:begin (written by RoVibe, edits inside this block are replaced) -->";
const END: &str = "<!-- rovibe:end -->";

fn claude_block(language: &str) -> String {
    let body = match language {
        "roblox-ts" => {
            "This game is written in TypeScript with roblox-ts. Edit `src/**/*.ts` only, compile with \
             `npx rbxtsc`, never edit `out/` or write Luau by hand. Use the `roblox-ts` skill. Examples \
             in Luau in other skills show the method: write them in TypeScript."
        }
        _ => {
            "This game is written in Luau and managed with Rojo. Never use roblox-ts, TypeScript, npm, \
             `package.json` or `tsconfig.json` here. Use the `luau-rojo` skill."
        }
    };
    format!("{BEGIN}\n## Language\n\n{body}\n{END}\n")
}

fn write_if_changed(path: &Path, contents: &str, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    if std::fs::read_to_string(path).ok().as_deref() != Some(contents) {
        if let Some(p) = path.parent() {
            std::fs::create_dir_all(p)?;
        }
        crate::util::write_atomic(path, contents.as_bytes())?;
        out.push(path.to_path_buf());
    }
    Ok(())
}

/// Removes a skill folder only if RoVibe wrote it.
fn remove_ours(skill_dir: &Path, out: &mut Vec<PathBuf>) {
    let f = skill_dir.join("SKILL.md");
    if std::fs::read_to_string(&f).is_ok_and(|s| s.contains(MARKER)) {
        let _ = std::fs::remove_file(&f);
        let _ = std::fs::remove_dir(skill_dir);
        out.push(f);
    }
}

fn update_claude_md(code: &Path, language: &str, out: &mut Vec<PathBuf>) -> anyhow::Result<()> {
    let path = code.join("CLAUDE.md");
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let block = claude_block(language);
    let new = match (old.find(BEGIN), old.find(END)) {
        (Some(a), Some(b)) if b > a => {
            let end = b + END.len();
            let end = if old[end..].starts_with('\n') {
                end + 1
            } else {
                end
            };
            format!("{}{block}{}", &old[..a], &old[end..])
        }
        _ if old.trim().is_empty() => format!("# Agent notes\n\n{block}"),
        _ => format!("{}\n\n{block}", old.trim_end()),
    };
    write_if_changed(&path, &new, out)
}

/// Merges the switches of TypeScript skills and plugins into `.claude/settings.json`.
fn update_settings(
    code: &Path,
    cfg: &Config,
    luau: bool,
    out: &mut Vec<PathBuf>,
) -> anyhow::Result<()> {
    let skills = &cfg.agents.typescript_skills;
    let plugins = &cfg.agents.typescript_plugins;
    let path = code.join(".claude/settings.json");
    if skills.is_empty() && plugins.is_empty() && !path.exists() {
        return Ok(());
    }
    let mut root: Value = match std::fs::read_to_string(&path) {
        Ok(s) => serde_json::from_str(&s)
            .with_context(|| format!("{} is not valid JSON; fix it first", path.display()))?,
        Err(_) => json!({}),
    };
    let obj = root
        .as_object_mut()
        .context("settings.json is not an object")?;

    let overrides = obj
        .entry("skillOverrides")
        .or_insert_with(|| Value::Object(Map::new()));
    if let Some(o) = overrides.as_object_mut() {
        for s in skills {
            if luau {
                o.insert(s.clone(), "off".into());
            } else {
                o.remove(s);
            }
        }
    }
    let deny = obj
        .entry("permissions")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .context("permissions is not an object")?
        .entry("deny")
        .or_insert_with(|| json!([]));
    if let Some(d) = deny.as_array_mut() {
        for s in skills {
            let rule = Value::String(format!("Skill({s})"));
            d.retain(|x| x != &rule);
            if luau {
                d.push(rule);
            }
        }
    }
    let enabled = obj.entry("enabledPlugins").or_insert_with(|| json!({}));
    if let Some(e) = enabled.as_object_mut() {
        for p in plugins {
            if luau {
                e.insert(p.clone(), false.into());
            } else {
                e.remove(p);
            }
        }
    }
    // Drop the empty containers this function may have created.
    for k in ["skillOverrides", "enabledPlugins"] {
        if obj
            .get(k)
            .and_then(|v| v.as_object())
            .is_some_and(|m| m.is_empty())
        {
            obj.remove(k);
        }
    }
    if let Some(p) = obj.get_mut("permissions").and_then(|v| v.as_object_mut()) {
        if p.get("deny")
            .and_then(|v| v.as_array())
            .is_some_and(|a| a.is_empty())
        {
            p.remove("deny");
        }
    }
    if obj
        .get("permissions")
        .and_then(|v| v.as_object())
        .is_some_and(|m| m.is_empty())
    {
        obj.remove("permissions");
    }
    if obj.is_empty() && !path.exists() {
        return Ok(());
    }
    write_if_changed(&path, &(serde_json::to_string_pretty(&root)? + "\n"), out)
}

/// The language of a game made from nothing, unless the user picks the other one.
pub const DEFAULT_LANGUAGE: &str = "roblox-ts";

/// Gives `g` its language: recorded, its skill and notes in the code folder and, for TypeScript in a
/// folder without code, the starting project. Code already there is never changed. Returns the game and
/// the files written.
pub fn choose(
    conn: &rusqlite::Connection,
    cfg: &Config,
    g: &Game,
    language: &str,
) -> anyhow::Result<(Game, Vec<PathBuf>)> {
    let g = crate::games::set_language(conn, &g.slug, language)?;
    let code = crate::games::folders(cfg, &g)
        .remove("code")
        .context("the game has no code folder")?;
    let mut out = apply(cfg, &code, language)?;
    if language == "roblox-ts" {
        out.extend(crate::robloxts::scaffold(&code, &g.slug)?);
    }
    Ok((g, out))
}

/// Writes the skill, `CLAUDE.md` block and settings for `language` into `code`. Returns changed files.
pub fn apply(cfg: &Config, code: &Path, language: &str) -> anyhow::Result<Vec<PathBuf>> {
    anyhow::ensure!(
        crate::games::LANGUAGES.contains(&language),
        "unknown language « {language} » (luau or roblox-ts)"
    );
    std::fs::create_dir_all(code)?;
    let mut out = Vec::new();
    let luau = language == "luau";
    // Claude Code and OpenCode read `.claude/skills`; Codex, Antigravity and OpenCode `.agents/skills`.
    for skills in [code.join(".claude/skills"), code.join(".agents/skills")] {
        if luau {
            remove_ours(&skills.join("roblox-ts"), &mut out);
            write_if_changed(
                &skills.join("luau-rojo/SKILL.md"),
                LUAU_ROJO_SKILL,
                &mut out,
            )?;
        } else {
            remove_ours(&skills.join("luau-rojo"), &mut out);
            write_if_changed(
                &skills.join("roblox-ts/SKILL.md"),
                ROBLOX_TS_SKILL,
                &mut out,
            )?;
        }
    }
    update_claude_md(code, language, &mut out)?;
    update_settings(code, cfg, luau, &mut out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn luau_then_typescript_then_luau() {
        let d = tempfile::tempdir().unwrap();
        let code = d.path();
        let mut cfg = Config::default();
        cfg.agents.typescript_skills = vec!["ts-helper".into()];
        cfg.agents.typescript_plugins = vec!["ts-kit@market".into()];
        std::fs::write(
            code.join("CLAUDE.md"),
            "# My notes\n\nKeep the shop simple.\n",
        )
        .unwrap();
        std::fs::create_dir_all(code.join(".claude")).unwrap();
        std::fs::write(
            code.join(".claude/settings.json"),
            r#"{"permissions": {"allow": ["Bash(rojo *)"]}}"#,
        )
        .unwrap();

        apply(&cfg, code, "luau").unwrap();
        assert!(code.join(".claude/skills/luau-rojo/SKILL.md").exists());
        assert!(code.join(".agents/skills/luau-rojo/SKILL.md").exists());
        assert!(!code.join(".claude/skills/roblox-ts").exists());
        let md = std::fs::read_to_string(code.join("CLAUDE.md")).unwrap();
        assert!(md.starts_with("# My notes") && md.contains("Never use roblox-ts"));
        let s: Value = serde_json::from_str(
            &std::fs::read_to_string(code.join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(s["skillOverrides"]["ts-helper"], "off");
        assert_eq!(s["permissions"]["deny"][0], "Skill(ts-helper)");
        assert_eq!(s["permissions"]["allow"][0], "Bash(rojo *)");
        assert_eq!(s["enabledPlugins"]["ts-kit@market"], false);
        // Idempotent.
        assert!(apply(&cfg, code, "luau").unwrap().is_empty());

        apply(&cfg, code, "roblox-ts").unwrap();
        assert!(code.join(".claude/skills/roblox-ts/SKILL.md").exists());
        assert!(!code.join(".claude/skills/luau-rojo").exists());
        let md = std::fs::read_to_string(code.join("CLAUDE.md")).unwrap();
        assert!(md.contains("roblox-ts") && !md.contains("Never use roblox-ts"));
        assert_eq!(md.matches(BEGIN).count(), 1);
        assert!(md.contains("Keep the shop simple."));
        let s: Value = serde_json::from_str(
            &std::fs::read_to_string(code.join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        assert!(s.get("skillOverrides").is_none() && s.get("enabledPlugins").is_none());
        assert!(s["permissions"].get("deny").is_none());
        assert_eq!(s["permissions"]["allow"][0], "Bash(rojo *)");

        // A skill the user wrote under the same name is never removed.
        std::fs::write(code.join(".claude/skills/roblox-ts/SKILL.md"), "mine").unwrap();
        apply(&cfg, code, "luau").unwrap();
        assert_eq!(
            std::fs::read_to_string(code.join(".claude/skills/roblox-ts/SKILL.md")).unwrap(),
            "mine"
        );
    }

    #[test]
    fn a_chosen_language_is_recorded_and_set_up() {
        let d = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.add_environment(crate::config::Environment::new(
            "main",
            &d.path().to_string_lossy(),
        ))
        .unwrap();
        let conn = crate::db::open_in_memory().unwrap();
        let game = |name: &str| {
            let new = crate::games::NewGame {
                name: name.into(),
                ..Default::default()
            };
            crate::games::add(&conn, &cfg, new).unwrap()
        };
        let g = game("Boat Race");
        let code = crate::games::folders(&cfg, &g)["code"].clone();
        let (g, files) = choose(&conn, &cfg, &g, DEFAULT_LANGUAGE).unwrap();
        assert_eq!(g.language.as_deref(), Some("roblox-ts"));
        assert!(files.contains(&code.join("tsconfig.json")));
        assert!(crate::robloxts::is_project(&code));
        assert!(code.join(".claude/skills/roblox-ts/SKILL.md").exists());
        // Its first agent starts in the code folder.
        assert_eq!(crate::agents::start_folder(&cfg, &g).unwrap(), code);

        let l = game("Old Obby");
        let code = crate::games::folders(&cfg, &l)["code"].clone();
        let (l, _) = choose(&conn, &cfg, &l, "luau").unwrap();
        assert_eq!(l.language.as_deref(), Some("luau"));
        assert!(!code.join("package.json").exists());
        assert!(code.join(".claude/skills/luau-rojo/SKILL.md").exists());
    }

    #[test]
    fn no_settings_file_when_nothing_to_switch_off() {
        let d = tempfile::tempdir().unwrap();
        apply(&Config::default(), d.path(), "luau").unwrap();
        assert!(!d.path().join(".claude/settings.json").exists());
        assert!(apply(&Config::default(), d.path(), "kotlin").is_err());
    }
}

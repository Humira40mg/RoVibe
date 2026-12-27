//! RoVibe's bundled agent skills: a Claude Code plugin (`rovibe-skills`) built into the binary from
//! `templates/plugin`, written once under the data folder and loaded into every Claude Code agent with
//! `--plugin-dir`. One copy serves every game; nothing is written into the games' code folders.
//!
//! The skills come from other projects (MIT): see `templates/plugin/THIRD_PARTY.md`.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::paths::Paths;

include!(concat!(env!("OUT_DIR"), "/skillpack_files.rs"));

/// The plugin's name: its skills are `rovibe-skills:<skill>` in Claude Code.
pub const PLUGIN_NAME: &str = "rovibe-skills";
/// File in the written folder that holds the digest of the files it was written from.
const STAMP: &str = ".rovibe-digest";

/// Where the plugin is written.
pub fn dir(paths: &Paths) -> PathBuf {
    paths.data_dir.join("plugins").join(PLUGIN_NAME)
}

/// Digest of the bundled files (paths and contents): changes with every RoVibe build that changes them.
pub fn digest() -> String {
    let mut h = Sha256::new();
    for (p, c) in FILES {
        h.update(p.as_bytes());
        h.update([0]);
        h.update((c.len() as u64).to_le_bytes());
        h.update(c);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Names of the bundled skills (`skills/<name>/SKILL.md`).
pub fn skills() -> Vec<&'static str> {
    FILES
        .iter()
        .filter_map(|(p, _)| p.strip_prefix("skills/")?.strip_suffix("/SKILL.md"))
        .collect()
}

fn up_to_date(dir: &Path, digest: &str) -> bool {
    std::fs::read_to_string(dir.join(STAMP)).is_ok_and(|s| s.trim() == digest)
        && dir.join(".claude-plugin/plugin.json").is_file()
}

fn write_all(dir: &Path, digest: &str) -> std::io::Result<()> {
    for (p, c) in FILES {
        let f = dir.join(p);
        if let Some(parent) = f.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&f, c)?;
    }
    std::fs::write(dir.join(STAMP), format!("{digest}\n"))
}

/// Writes the plugin if it is missing or was written by another RoVibe build, and returns its folder.
/// The folder is RoVibe's: it is replaced as a whole, so edits made in it do not survive an update.
pub fn ensure(paths: &Paths) -> anyhow::Result<PathBuf> {
    let dir = dir(paths);
    let digest = digest();
    if up_to_date(&dir, &digest) {
        return Ok(dir);
    }
    let parent = dir.parent().expect("plugin folder has a parent");
    std::fs::create_dir_all(parent)?;
    // Written next to it, then swapped in, so an agent never loads half a plugin.
    let pid = std::process::id();
    let tmp = parent.join(format!(".{PLUGIN_NAME}.new-{pid}"));
    let old = parent.join(format!(".{PLUGIN_NAME}.old-{pid}"));
    let _ = std::fs::remove_dir_all(&tmp);
    write_all(&tmp, &digest)?;
    if dir.exists() {
        let _ = std::fs::remove_dir_all(&old);
        std::fs::rename(&dir, &old)?;
    }
    let swapped = std::fs::rename(&tmp, &dir);
    let _ = std::fs::remove_dir_all(&old);
    if let Err(e) = swapped {
        let _ = std::fs::remove_dir_all(&tmp);
        // Another RoVibe process wrote it at the same time: fine if it is this version.
        anyhow::ensure!(
            up_to_date(&dir, &digest),
            "could not write {}: {e}",
            dir.display()
        );
    }
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(root: &Path) -> Paths {
        Paths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            state_dir: root.join("state"),
        }
    }

    #[test]
    fn bundles_the_skills_with_their_licenses() {
        let s = skills();
        for name in [
            "roblox-vfx-animation",
            "building-maps",
            "roblox-method",
            "roblox-retention",
            "roblox-video",
            "roblox-ui-ux",
            "roblox-libraries",
            "roblox-cloud",
            "blender-core",
            "blender-asset-qa",
            "blender-export-pipelines",
            "blender-game-optimization",
        ] {
            assert!(s.contains(&name), "{name} missing from {s:?}");
        }
        let has = |p: &str| FILES.iter().any(|(f, _)| *f == p);
        assert!(has(".claude-plugin/plugin.json"));
        assert!(has("THIRD_PARTY.md"));
        assert!(has("skills/roblox-vfx-animation/LICENSE"));
        assert!(has("licenses/blender-skills-LICENSE"));
        assert!(has("licenses/roblox-dev-skills-LICENSE"));
        // 3D models are made in Blender: no book builds them from parts in Studio.
        assert!(!s.contains(&"building-3d-objects"));
        // roblox-retention reads its topic files and lists its sources.
        assert!(has("skills/roblox-retention/references/first-minute.md"));
        assert!(has(
            "skills/roblox-retention/references/diagnose-and-measure.md"
        ));
        assert!(has("skills/roblox-retention/references/playtime.md"));
        assert!(has("skills/roblox-retention/references/coming-back.md"));
        assert!(has("skills/roblox-retention/references/what-to-believe.md"));
        assert!(has("skills/roblox-retention/SOURCES.md"));
        assert!(has("skills/roblox-cloud/references/page.md"));
        assert!(has("skills/roblox-ui-ux/references/scaling.md"));
        assert!(has("skills/roblox-ui-ux/references/style.md"));
        assert!(has("skills/roblox-ui-ux/references/ux.md"));
        assert!(has("skills/roblox-ui-ux/assets/ScreenScale.luau"));
        // Skills name the Studio MCP tool agents really have.
        for (p, c) in FILES {
            let text = String::from_utf8_lossy(c);
            assert!(
                *p == "THIRD_PARTY.md" || !text.contains("mcp__roblox__run_code"),
                "{p}"
            );
        }
    }

    #[test]
    fn writes_once_and_rewrites_when_changed() {
        let d = tempfile::tempdir().unwrap();
        let p = paths(d.path());
        let dir = ensure(&p).unwrap();
        assert_eq!(dir, p.data_dir.join("plugins/rovibe-skills"));
        assert!(dir.join("skills/building-maps/SKILL.md").is_file());
        assert!(
            dir.join("skills/roblox-vfx-animation/scripts/animate.mjs")
                .is_file()
        );

        // Up to date: left alone (a file added by hand stays).
        std::fs::write(dir.join("mine.txt"), "x").unwrap();
        ensure(&p).unwrap();
        assert!(dir.join("mine.txt").exists());

        // Another build's folder: replaced as a whole.
        std::fs::write(dir.join(STAMP), "other\n").unwrap();
        std::fs::write(dir.join("skills/building-maps/SKILL.md"), "edited").unwrap();
        ensure(&p).unwrap();
        assert!(!dir.join("mine.txt").exists());
        assert_ne!(
            std::fs::read_to_string(dir.join("skills/building-maps/SKILL.md")).unwrap(),
            "edited"
        );
        // No temporary folders left behind.
        let left: Vec<_> = std::fs::read_dir(p.data_dir.join("plugins"))
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }
}

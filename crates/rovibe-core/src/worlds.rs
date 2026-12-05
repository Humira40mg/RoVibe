//! World files: timestamped backups (keep N) and the size check done before any upload (plan §6.2).

use std::path::{Path, PathBuf};

use anyhow::Context;
use rusqlite::{Connection, params};
use serde::Serialize;

use crate::config::Config;
use crate::games::{self, Game};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Backup {
    pub path: PathBuf,
    pub size_bytes: u64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SizeVerdict {
    Ok,
    /// Above `world_warn_mb`: upload still allowed, the user is warned.
    Warn,
    /// Above `world_max_mb`: uploads are refused.
    TooBig,
}

pub fn size_verdict(cfg: &Config, bytes: u64) -> SizeVerdict {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb > cfg.studio.world_max_mb as f64 {
        SizeVerdict::TooBig
    } else if mb >= cfg.studio.world_warn_mb as f64 {
        SizeVerdict::Warn
    } else {
        SizeVerdict::Ok
    }
}

/// Copies the game's world file to `<backups>/<slug>-<stamp>.<ext>` and keeps the newest
/// `backups_keep` RoVibe backups of this game (other files in the folder are never touched).
pub fn backup(conn: &Connection, cfg: &Config, g: &Game, now: i64) -> anyhow::Result<Backup> {
    let world = games::world_file(cfg, g).context("the game has no world file")?;
    anyhow::ensure!(world.is_file(), "no world file at {}", world.display());
    let folders = games::folders(cfg, g);
    let dir = folders
        .get("backups")
        .cloned()
        .unwrap_or_else(|| world.with_file_name("backups"));
    std::fs::create_dir_all(&dir)?;
    let ext = world.extension().and_then(|e| e.to_str()).unwrap_or("rbxl");
    let mut dest = dir.join(format!("{}-{}.{ext}", g.slug, crate::util::stamp(now)));
    let mut n = 1;
    while dest.exists() {
        dest = dir.join(format!("{}-{}-{n}.{ext}", g.slug, crate::util::stamp(now)));
        n += 1;
    }
    let size = std::fs::copy(&world, &dest)
        .with_context(|| format!("copying {} to {}", world.display(), dest.display()))?;
    conn.execute(
        "INSERT INTO world_backup (game_id, path, size_bytes, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![g.id, dest.to_string_lossy(), size as i64, now],
    )?;
    prune(conn, g.id, cfg.studio.backups_keep)?;
    crate::journal::log(
        conn,
        "system",
        Some(g.id),
        "world.backup",
        &serde_json::json!({ "path": dest, "size_bytes": size }),
    )?;
    Ok(Backup {
        path: dest,
        size_bytes: size,
        created_at: now,
    })
}

fn prune(conn: &Connection, game_id: i64, keep: usize) -> anyhow::Result<()> {
    let mut st = conn.prepare(
        "SELECT id, path FROM world_backup WHERE game_id = ?1 ORDER BY created_at DESC, id DESC",
    )?;
    let rows: Vec<(i64, String)> = st
        .query_map([game_id], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, path) in rows.into_iter().skip(keep.max(1)) {
        let _ = std::fs::remove_file(Path::new(&path));
        conn.execute("DELETE FROM world_backup WHERE id = ?1", [id])?;
    }
    Ok(())
}

pub fn list_backups(conn: &Connection, game_id: i64) -> anyhow::Result<Vec<Backup>> {
    let mut st = conn.prepare(
        "SELECT path, size_bytes, created_at FROM world_backup WHERE game_id = ?1 ORDER BY created_at DESC, id DESC",
    )?;
    let rows = st.query_map([game_id], |r| {
        Ok(Backup {
            path: PathBuf::from(r.get::<_, String>(0)?),
            size_bytes: r.get::<_, Option<i64>>(1)?.unwrap_or(0) as u64,
            created_at: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Copy of the world for throwaway tests: `<worlds>/scratch/<slug>-<stamp>.<ext>`.
pub fn make_scratch(cfg: &Config, g: &Game, now: i64) -> anyhow::Result<PathBuf> {
    let world = games::world_file(cfg, g).context("the game has no world file")?;
    anyhow::ensure!(world.is_file(), "no world file at {}", world.display());
    let dir = world.with_file_name("scratch");
    std::fs::create_dir_all(&dir)?;
    let ext = world.extension().and_then(|e| e.to_str()).unwrap_or("rbxl");
    let dest = dir.join(format!("{}-{}.{ext}", g.slug, crate::util::stamp(now)));
    std::fs::copy(&world, &dest)?;
    Ok(dest)
}

/// Deletes scratch copies of this game older than `max_age_s` (they are throwaway by design).
pub fn clean_scratch(cfg: &Config, g: &Game, now: i64, max_age_s: i64) -> usize {
    let Some(world) = games::world_file(cfg, g) else {
        return 0;
    };
    let dir = world.with_file_name("scratch");
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return 0;
    };
    let prefix = format!("{}-", g.slug);
    // The document portal leaves Studio's lock files next to the copies: `.xdp-<copy>.lock-…`.
    let portal_prefix = format!(".xdp-{}-", g.slug);
    let mut n = 0;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| now - d.as_secs() as i64 > max_age_s)
            .unwrap_or(false);
        let ours = name.starts_with(&prefix) || name.starts_with(&portal_prefix);
        if ours && old && name.starts_with(&prefix) {
            unexport_from_portal(&e.path());
        }
        if ours && old && std::fs::remove_file(e.path()).is_ok() {
            n += 1;
        }
    }
    n
}

/// A file opened through flatpak's `--file-forwarding` stays exported in the document portal; drop the
/// export before deleting the file so exports of deleted scratch copies do not pile up. No-op without
/// flatpak or when the file was never exported.
fn unexport_from_portal(path: &Path) {
    let has_flatpak = std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("flatpak").is_file()));
    if has_flatpak {
        let _ = std::process::Command::new("flatpak")
            .arg("document-unexport")
            .arg(path)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Environment;

    #[test]
    fn backups_rotate_and_sizes_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.add_environment(Environment::new("roblox", dir.path().to_str().unwrap()))
            .unwrap();
        cfg.studio.backups_keep = 3;
        let c = crate::db::open_in_memory().unwrap();
        let g = games::add(
            &c,
            &cfg,
            games::NewGame {
                name: "Boat Game".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(backup(&c, &cfg, &g, 0).is_err(), "no world yet");
        let world = games::world_file(&cfg, &g).unwrap();
        std::fs::create_dir_all(world.parent().unwrap()).unwrap();
        std::fs::write(&world, b"world").unwrap();
        let mut paths = vec![];
        for t in 0..5 {
            paths.push(backup(&c, &cfg, &g, 1_796_475_600 + t).unwrap().path);
        }
        let kept = list_backups(&c, g.id).unwrap();
        assert_eq!(kept.len(), 3);
        assert_eq!(kept[0].path, paths[4]);
        assert!(!paths[0].exists() && !paths[1].exists() && paths[2].exists());
        assert!(paths[4].ends_with("worlds/backups/boat-game-20261205-130004.rbxl"));

        let s = make_scratch(&cfg, &g, 0).unwrap();
        assert!(s.exists());
        assert_eq!(clean_scratch(&cfg, &g, crate::util::now() + 10, 5), 1);
        assert!(!s.exists());

        assert_eq!(size_verdict(&cfg, 10 << 20), SizeVerdict::Ok);
        assert_eq!(size_verdict(&cfg, 80 << 20), SizeVerdict::Warn);
        assert_eq!(size_verdict(&cfg, 101 << 20), SizeVerdict::TooBig);
    }
}

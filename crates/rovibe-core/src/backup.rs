//! `rovibe assets backup|restore` (plan §6.3): a `.tar.zst` with a database snapshot (`VACUUM INTO`)
//! and the library folder of every environment. Files indexed in place (in game folders) are not
//! included: they stay where they are.

use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use crate::assets::library_root;
use crate::config::Config;
use crate::util::{display_path, stamp};

const TOP: &str = "rovibe-backup";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub format: u32,
    pub created_at: i64,
    pub schema_version: usize,
    /// Environment name → its library folder when the backup was made.
    pub libraries: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupReport {
    pub archive: String,
    pub bytes: u64,
    pub libraries: Vec<(String, String)>,
    pub assets: i64,
    pub in_place_not_included: i64,
}

pub fn backup(
    conn: &Connection,
    cfg: &Config,
    out: &Path,
    now: i64,
) -> anyhow::Result<BackupReport> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(parent)?;
    let snap = parent.join(format!(".rovibe-snapshot-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&snap);
    conn.execute("VACUUM INTO ?1", [snap.to_string_lossy()])
        .context("database snapshot (VACUUM INTO)")?;
    let res = (|| -> anyhow::Result<BackupReport> {
        let libraries: Vec<(String, PathBuf)> = cfg
            .environments
            .iter()
            .map(|e| (e.name.clone(), library_root(e)))
            .filter(|(_, p)| p.is_dir())
            .collect();
        let manifest = Manifest {
            format: 1,
            created_at: now,
            schema_version: crate::db::schema_version(conn)?,
            libraries: libraries
                .iter()
                .map(|(n, p)| (n.clone(), display_path(p)))
                .collect(),
        };
        let tmp = out.with_extension("partial");
        let file =
            std::fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        let enc = zstd::Encoder::new(file, 9)?;
        let mut tar = tar::Builder::new(enc);
        tar.follow_symlinks(false);
        let mjson = serde_json::to_vec_pretty(&manifest)?;
        let mut h = tar::Header::new_gnu();
        h.set_size(mjson.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(now.max(0) as u64);
        h.set_cksum();
        tar.append_data(&mut h, format!("{TOP}/manifest.json"), mjson.as_slice())?;
        tar.append_path_with_name(&snap, format!("{TOP}/rovibe.db"))?;
        for (name, root) in &libraries {
            tar.append_dir_all(
                format!("{TOP}/libraries/{}", crate::util::slugify(name)),
                root,
            )
            .with_context(|| format!("adding {}", root.display()))?;
        }
        tar.into_inner()?.finish()?;
        std::fs::rename(&tmp, out)?;
        let assets = crate::assets::count(conn)?;
        let in_place: i64 =
            conn.query_row("SELECT count(*) FROM asset WHERE stored = 0", [], |r| {
                r.get(0)
            })?;
        Ok(BackupReport {
            archive: display_path(out),
            bytes: std::fs::metadata(out)?.len(),
            libraries: manifest.libraries,
            assets,
            in_place_not_included: in_place,
        })
    })();
    let _ = std::fs::remove_file(&snap);
    res
}

#[derive(Debug, Clone, Serialize)]
pub struct RestoreReport {
    pub database: String,
    /// Previous database, kept next to it.
    pub previous_database: Option<String>,
    pub libraries: Vec<(String, String)>,
    /// Environments of the archive that do not exist in the current config.
    pub skipped: Vec<String>,
}

/// Restores an archive. The database is replaced (the old one is kept as `rovibe.db.before-restore-…`),
/// library files are written back into the libraries of the environments of the same name.
/// Nothing else may have the database open: close the window first.
pub fn restore(
    db_file: &Path,
    cfg: &Config,
    archive: &Path,
    now: i64,
) -> anyhow::Result<RestoreReport> {
    let parent = db_file.parent().context("database path has no folder")?;
    std::fs::create_dir_all(parent)?;
    let staging = parent.join(format!(".restore-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    let res = (|| -> anyhow::Result<RestoreReport> {
        let f = std::fs::File::open(archive)
            .with_context(|| format!("opening {}", archive.display()))?;
        let mut ar = tar::Archive::new(zstd::Decoder::new(f)?);
        ar.set_preserve_permissions(false);
        ar.unpack(&staging).context("reading the archive")?;
        let top = staging.join(TOP);
        let manifest: Manifest = serde_json::from_slice(
            &std::fs::read(top.join("manifest.json"))
                .context("not a RoVibe backup (no manifest.json)")?,
        )?;
        if manifest.format != 1 {
            bail!("unsupported backup format {}", manifest.format);
        }
        let snap = top.join("rovibe.db");
        // Check the snapshot opens and migrates before touching anything.
        drop(crate::db::open(&snap).context("the database in the archive is unreadable")?);
        for ext in ["-wal", "-shm"] {
            let _ = std::fs::remove_file(PathBuf::from(format!("{}{ext}", snap.display())));
        }
        let mut previous = None;
        if db_file.exists() {
            let keep = PathBuf::from(format!(
                "{}.before-restore-{}",
                db_file.display(),
                stamp(now)
            ));
            {
                let c = Connection::open(db_file)?;
                let _ = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
            }
            std::fs::rename(db_file, &keep)?;
            for ext in ["-wal", "-shm"] {
                let _ = std::fs::remove_file(PathBuf::from(format!("{}{ext}", db_file.display())));
            }
            previous = Some(display_path(&keep));
        }
        std::fs::copy(&snap, db_file)?;
        let mut libraries = vec![];
        let mut skipped = vec![];
        for (name, _) in &manifest.libraries {
            let src = top.join("libraries").join(crate::util::slugify(name));
            match cfg.environment(name) {
                Some(env) if src.is_dir() => {
                    let dest = library_root(env);
                    copy_tree(&src, &dest)?;
                    libraries.push((name.clone(), display_path(&dest)));
                }
                Some(_) => {}
                None => skipped.push(name.clone()),
            }
        }
        Ok(RestoreReport {
            database: display_path(db_file),
            previous_database: previous,
            libraries,
            skipped,
        })
    })();
    let _ = std::fs::remove_dir_all(&staging);
    res
}

fn copy_tree(src: &Path, dest: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dest)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dest.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_tree(&e.path(), &to)?;
        } else {
            std::fs::copy(e.path(), &to).with_context(|| format!("writing {}", to.display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::{self, NewAsset};
    use crate::config::Environment;

    #[test]
    fn backup_then_restore() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.add_environment(Environment::new(
            "main",
            &dir.path().join("env").to_string_lossy(),
        ))
        .unwrap();
        let db = dir.path().join("data/rovibe.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = crate::db::open(&db).unwrap();
        let src = dir.path().join("boom.wav");
        crate::previews::testdata::wav(&src, 200);
        let a = assets::import(&conn, &cfg, &src, &NewAsset::default(), 5).unwrap();
        let stored = a.asset().file_path.clone();
        let out = dir.path().join("b/backup.tar.zst");
        let rep = backup(&conn, &cfg, &out, 10).unwrap();
        assert_eq!(rep.assets, 1);
        assert!(rep.bytes > 0);

        assets::remove(&conn, &cfg, a.asset().id, true).unwrap();
        assert!(!Path::new(&stored).exists());
        drop(conn);

        let r = restore(&db, &cfg, &out, 20).unwrap();
        assert!(r.previous_database.is_some());
        assert!(Path::new(&stored).exists(), "library file restored");
        let conn = crate::db::open(&db).unwrap();
        assert_eq!(assets::count(&conn).unwrap(), 1);
    }
}

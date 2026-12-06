//! Backups (plan §6.3, phase 7): a `.tar.zst` with a database snapshot (`VACUUM INTO`), `config.toml`, the
//! game memory vault of every environment and, optionally, the asset library of every environment.
//! Files indexed in place (in game folders) are not included: they stay where they are. World files have
//! their own backups (`rovibe world backup`).
//!
//! `rovibe assets backup|restore` writes the same archive with the libraries and without config and vaults.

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
    /// Environment name → its memory vault (format 2).
    #[serde(default)]
    pub vaults: Vec<(String, String)>,
    /// `config.toml` is in the archive (format 2).
    #[serde(default)]
    pub config: bool,
}

/// What goes in an archive.
#[derive(Debug, Clone, Default)]
pub struct Contents {
    pub libraries: bool,
    pub vaults: bool,
    /// `config.toml` to include.
    pub config_file: Option<PathBuf>,
}

impl Contents {
    /// Everything RoVibe owns except, unless asked, the libraries.
    pub fn full(config_file: &Path, libraries: bool) -> Contents {
        Contents {
            libraries,
            vaults: true,
            config_file: Some(config_file.to_path_buf()),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BackupReport {
    pub archive: String,
    pub bytes: u64,
    pub libraries: Vec<(String, String)>,
    pub vaults: Vec<(String, String)>,
    pub config: bool,
    pub assets: i64,
    pub in_place_not_included: i64,
}

/// The asset backup: database and libraries.
pub fn backup(
    conn: &Connection,
    cfg: &Config,
    out: &Path,
    now: i64,
) -> anyhow::Result<BackupReport> {
    backup_with(
        conn,
        cfg,
        out,
        now,
        &Contents {
            libraries: true,
            ..Default::default()
        },
    )
}

pub fn backup_with(
    conn: &Connection,
    cfg: &Config,
    out: &Path,
    now: i64,
    what: &Contents,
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
        let folders = |on: bool, f: &dyn Fn(&crate::config::Environment) -> PathBuf| {
            let mut v: Vec<(String, PathBuf)> = if on {
                cfg.environments
                    .iter()
                    .map(|e| (e.name.clone(), f(e)))
                    .filter(|(_, p)| p.is_dir())
                    .collect()
            } else {
                vec![]
            };
            v.dedup_by(|a, b| a.1 == b.1);
            v
        };
        let libraries = folders(what.libraries, &library_root);
        let vaults = folders(what.vaults, &crate::config::Environment::memory_root);
        let config = what.config_file.as_ref().filter(|f| f.is_file());
        let manifest = Manifest {
            format: 2,
            created_at: now,
            schema_version: crate::db::schema_version(conn)?,
            libraries: libraries
                .iter()
                .map(|(n, p)| (n.clone(), display_path(p)))
                .collect(),
            vaults: vaults
                .iter()
                .map(|(n, p)| (n.clone(), display_path(p)))
                .collect(),
            config: config.is_some(),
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
        if let Some(c) = config {
            tar.append_path_with_name(c, format!("{TOP}/config.toml"))?;
        }
        for (dir, list) in [("libraries", &libraries), ("vaults", &vaults)] {
            for (name, root) in list {
                tar.append_dir_all(format!("{TOP}/{dir}/{}", crate::util::slugify(name)), root)
                    .with_context(|| format!("adding {}", root.display()))?;
            }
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
            vaults: manifest.vaults,
            config: manifest.config,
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
    pub vaults: Vec<(String, String)>,
    /// Previous config.toml, kept next to it, when the archive had one.
    pub previous_config: Option<String>,
    /// Environments of the archive that do not exist in the current config.
    pub skipped: Vec<String>,
}

/// Restores an archive. The database (and `config.toml`, when the archive has one) is replaced, the old
/// one kept as `….before-restore-<time>`; library and vault files are written back into the folders of the
/// environments of the same name (files the archive does not have are left alone).
/// Nothing else may have the database open: close the window first.
pub fn restore(
    db_file: &Path,
    cfg: &Config,
    archive: &Path,
    now: i64,
) -> anyhow::Result<RestoreReport> {
    restore_with(db_file, None, cfg, archive, now)
}

pub fn restore_with(
    db_file: &Path,
    config_file: Option<&Path>,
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
        if !(1..=2).contains(&manifest.format) {
            bail!("unsupported backup format {}", manifest.format);
        }
        // The config first: the folders below are those of the restored environments.
        let mut previous_config = None;
        let mut cfg = cfg.clone();
        if let Some(cf) = config_file
            && manifest.config
        {
            let archived = top.join("config.toml");
            let restored = Config::load_or_default(&archived)
                .context("the config.toml in the archive is unreadable")?;
            if cf.exists() {
                let keep = PathBuf::from(format!("{}.before-restore-{}", cf.display(), stamp(now)));
                std::fs::copy(cf, &keep)?;
                previous_config = Some(display_path(&keep));
            }
            if let Some(d) = cf.parent() {
                std::fs::create_dir_all(d)?;
            }
            std::fs::copy(&archived, cf)?;
            cfg = restored;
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
        let mut skipped = vec![];
        let mut put_back = |dir: &str,
                            list: &[(String, String)],
                            dest_of: &dyn Fn(&crate::config::Environment) -> PathBuf|
         -> anyhow::Result<Vec<(String, String)>> {
            let mut done = vec![];
            for (name, _) in list {
                let src = top.join(dir).join(crate::util::slugify(name));
                match cfg.environment(name) {
                    Some(env) if src.is_dir() => {
                        let dest = dest_of(env);
                        copy_tree(&src, &dest)?;
                        done.push((name.clone(), display_path(&dest)));
                    }
                    Some(_) => {}
                    None => {
                        if !skipped.contains(name) {
                            skipped.push(name.clone());
                        }
                    }
                }
            }
            Ok(done)
        };
        let libraries = put_back("libraries", &manifest.libraries, &library_root)?;
        let vaults = put_back(
            "vaults",
            &manifest.vaults,
            &crate::config::Environment::memory_root,
        )?;
        Ok(RestoreReport {
            database: display_path(db_file),
            previous_database: previous,
            libraries,
            vaults,
            previous_config,
            skipped,
        })
    })();
    let _ = std::fs::remove_dir_all(&staging);
    res
}

/// Archives in a backup folder, newest first: (path, bytes, modified unix time).
pub fn list(dir: &Path) -> Vec<(PathBuf, u64, i64)> {
    let mut v: Vec<(PathBuf, u64, i64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.starts_with("rovibe-") && n.ends_with(".tar.zst")
        })
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            let t = m
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_secs() as i64;
            Some((e.path(), m.len(), t))
        })
        .collect();
    v.sort_by(|a, b| b.2.cmp(&a.2).then(b.0.cmp(&a.0)));
    v
}

/// Where `rovibe backup now` writes: `[backup] dir`, or `<data dir>/backups`.
pub fn default_dir(paths: &crate::Paths, cfg: &Config) -> PathBuf {
    if cfg.backup.dir.trim().is_empty() {
        paths.data_dir.join("backups")
    } else {
        crate::util::expand_tilde(cfg.backup.dir.trim())
    }
}

/// Name of an automatic archive.
pub fn auto_name(now: i64) -> String {
    format!("rovibe-{}.tar.zst", stamp(now))
}

/// Deletes the oldest automatic archives (`rovibe-<time>.tar.zst`) beyond `keep`. Archives named
/// otherwise (`rovibe-before-restore-…`, your own) are never deleted.
pub fn prune(dir: &Path, keep: usize) -> Vec<PathBuf> {
    let auto: Vec<PathBuf> = list(dir)
        .into_iter()
        .map(|(p, _, _)| p)
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix("rovibe-"))
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
        })
        .collect();
    let mut removed = vec![];
    for p in auto.into_iter().skip(keep.max(1)) {
        if std::fs::remove_file(&p).is_ok() {
            removed.push(p);
        }
    }
    removed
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

#[cfg(test)]
mod prune_tests {
    use super::*;

    #[test]
    fn prune_keeps_the_newest_automatic_archives_only() {
        let d = tempfile::tempdir().unwrap();
        for (i, n) in [
            "rovibe-20261201-010000.tar.zst",
            "rovibe-20261202-010000.tar.zst",
            "rovibe-20261203-010000.tar.zst",
            "rovibe-before-restore-20261201-000000.tar.zst",
            "mine.tar.zst",
        ]
        .iter()
        .enumerate()
        {
            let f = d.path().join(n);
            std::fs::write(&f, b"x").unwrap();
            let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000 + i as u64);
            std::fs::File::options()
                .write(true)
                .open(&f)
                .unwrap()
                .set_modified(t)
                .unwrap();
        }
        let removed = prune(d.path(), 2);
        assert_eq!(removed.len(), 1);
        assert!(removed[0].ends_with("rovibe-20261201-010000.tar.zst"));
        assert!(
            d.path()
                .join("rovibe-before-restore-20261201-000000.tar.zst")
                .exists()
        );
        assert!(d.path().join("mine.tar.zst").exists());
        assert_eq!(list(d.path()).len(), 3, "mine.tar.zst is not RoVibe's");
    }
}

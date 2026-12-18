//! Folders on a disk that may not be mounted (a second disk or a USB drive under `/run/media/<user>/<label>`).
//!
//! An environment whose root is on such a disk looks empty when the disk is not mounted, for example
//! after a restart: the team page showed no employee at all, and the memory index was emptied as if
//! every note had been deleted. So before RoVibe reads or indexes an environment it asks udisks to
//! mount the disk (as a file manager does on a click), and when the folder is still missing it says
//! so instead of acting on an empty folder.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::bail;

/// Folders whose disk RoVibe already tried to mount in this process (tried once, unless asked again).
static TRIED: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

/// The disk `path` is on, when it sits in a folder named after the disk's label: its label and its
/// mount folder (`/run/media/<user>/<label>`, `/media/<user>/<label>`, `/media/<label>`, `/mnt/<label>`).
pub fn mount_point(path: &Path) -> Option<(String, PathBuf)> {
    if !path.is_absolute() {
        return None;
    }
    let parts: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let p: Vec<&str> = parts.iter().map(String::as_str).collect();
    let depth = match p.as_slice() {
        ["run", "media", _user, _label, ..] => 4,
        ["media", user, _label, ..] if is_user_dir(user) => 3,
        ["media", _label, ..] | ["mnt", _label, ..] => 2,
        _ => return None,
    };
    let dir: PathBuf = std::iter::once("/")
        .chain(p[..depth].iter().copied())
        .collect();
    Some((p[depth - 1].to_string(), dir))
}

/// The label of the disk `path` is on (see [`mount_point`]).
pub fn label(path: &Path) -> Option<String> {
    mount_point(path).map(|(l, _)| l)
}

/// Whether a disk is mounted at `dir`: it is there and is not just an empty folder of the disk above.
fn mounted(dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let (Ok(m), Some(Ok(up))) = (std::fs::metadata(dir), dir.parent().map(std::fs::metadata))
    else {
        return false;
    };
    m.dev() != up.dev()
}

/// Whether `/media/<name>` is a per-user folder (Debian and Ubuntu mount at `/media/<user>/<label>`).
fn is_user_dir(name: &str) -> bool {
    std::env::var("USER").is_ok_and(|u| u == name)
}

/// The device udev names after a disk label (`/dev/disk/by-label`, spaces written `\x20`).
fn device(label: &str) -> PathBuf {
    let mut s = String::new();
    for ch in label.chars() {
        match ch {
            ' ' => s.push_str("\\x20"),
            '/' => s.push_str("\\x2f"),
            c => s.push(c),
        }
    }
    Path::new("/dev/disk/by-label").join(s)
}

/// Asks udisks to mount the disk called `label`. Returns what udisks said when it failed.
fn mount(label: &str) -> Result<(), String> {
    let dev = device(label);
    if !dev.exists() {
        return Err(format!("no disk labelled « {label} » is plugged in"));
    }
    let mut c = Command::new("udisksctl");
    c.args(["mount", "--no-user-interaction", "-b"]).arg(&dev);
    match crate::agents::run_with_timeout(c, Duration::from_secs(30)) {
        Ok((true, _)) => Ok(()),
        Ok((false, out)) if out.contains("AlreadyMounted") => Ok(()),
        Ok((false, out)) => Err(out.trim().to_string()),
        Err(e) => Err(format!("{e:#}")),
    }
}

/// Makes sure the disk `path` is on is mounted, when `path` is on a disk known by its label (see
/// [`mount_point`]) and is not there: asks udisks to mount it (once per process, or again with
/// `retry`). Fails, saying which disk is missing, when it is still not mounted: the caller must then
/// leave everything as it is. A path on no such disk is fine (its folders may simply not exist yet).
pub fn ensure(path: &Path, retry: bool) -> anyhow::Result<()> {
    if path.as_os_str().is_empty() || path.exists() {
        return Ok(());
    }
    let Some((label, dir)) = mount_point(path) else {
        return Ok(());
    };
    if mounted(&dir) {
        return Ok(());
    }
    let first = {
        let mut g = TRIED.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashSet::new).insert(dir.clone()) || retry
    };
    let why = if first { mount(&label).err() } else { None };
    if mounted(&dir) {
        return Ok(());
    }
    match why {
        Some(w) => bail!(
            "{} cannot be found: the disk « {label} » is not mounted ({w})",
            path.display()
        ),
        None => bail!(
            "{} cannot be found: is the disk « {label} » plugged in and mounted?",
            path.display()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_of_mount_folders() {
        assert_eq!(
            label(Path::new("/run/media/jo/BlueBerry/ROBLOX/Game")).as_deref(),
            Some("BlueBerry")
        );
        assert_eq!(label(Path::new("/mnt/Data/x")).as_deref(), Some("Data"));
        assert_eq!(label(Path::new("/home/jo/games")), None);
        assert_eq!(label(Path::new("relative/path")), None);
    }

    #[test]
    fn device_names_escape_spaces() {
        assert_eq!(
            device("My Disk"),
            PathBuf::from("/dev/disk/by-label/My\\x20Disk")
        );
    }

    #[test]
    fn a_folder_that_is_there_is_fine() {
        let d = tempfile::tempdir().unwrap();
        ensure(d.path(), false).unwrap();
    }

    #[test]
    fn a_folder_not_made_yet_off_any_disk_is_fine() {
        let d = tempfile::tempdir().unwrap();
        ensure(&d.path().join("new"), false).unwrap();
    }

    #[test]
    fn mount_points() {
        assert_eq!(
            mount_point(Path::new("/run/media/jo/BlueBerry/ROBLOX")),
            Some(("BlueBerry".into(), PathBuf::from("/run/media/jo/BlueBerry")))
        );
        assert_eq!(
            mount_point(Path::new("/mnt/Data")),
            Some(("Data".into(), PathBuf::from("/mnt/Data")))
        );
    }

    #[test]
    fn a_disk_that_is_not_plugged_in_is_reported() {
        let e = ensure(
            Path::new("/run/media/nobody/NoSuchDisk-rovibe-test/game/_memory"),
            false,
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("NoSuchDisk-rovibe-test"));
    }
}

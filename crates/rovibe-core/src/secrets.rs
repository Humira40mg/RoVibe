//! API keys (plan §7): never in the repository, the config or the database.
//!
//! Lookup order: the `ROVIBE_KEY_<NAME>` environment variable; the desktop's Secret Service through
//! `secret-tool` (libsecret), attributes `service=rovibe key=<name>`; a `0600` file in RoVibe's data
//! folder (`keys/<name>`) when no Secret Service is available. With `ROVIBE_HOME` set (tests, demos)
//! the Secret Service is never touched: keys stay in that home.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

use crate::paths::Paths;

/// Purposes a key can serve (one key per purpose, with only the permissions it needs).
pub const KEYS: [(&str, &str); 6] = [
    (
        "analytics",
        "universe.analytics:read — read the games' analytics",
    ),
    (
        "live",
        "memory-store (queue dequeue + discard, sorted map write), universe-datastores (list, read, delete) — \
         real-time stats; without it the analytics key is used, with these permissions added",
    ),
    (
        "datastore",
        "universe-datastores.objects:read — read values a game saves itself (optional)",
    ),
    (
        "agent-save",
        "universe-places:write — upload Saved versions; the Publish dialog uses it too",
    ),
    (
        "agent-cloud",
        "created with `rovibe cloud key` — agents see and change the games' Roblox pages (thumbnails, events, \
         shop, texts) and run Luau tests in the cloud (optional)",
    ),
    (
        "discord-bot",
        "Discord bot token — talk to RoVibe's orchestrator from Discord (optional, docs/DISCORD.md)",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Store {
    Env,
    SecretService,
    File,
}

fn check_name(name: &str) -> anyhow::Result<()> {
    if !KEYS.iter().any(|k| k.0 == name) {
        bail!(
            "unknown key « {name} »: one of {}",
            KEYS.iter().map(|k| k.0).collect::<Vec<_>>().join(", ")
        );
    }
    Ok(())
}

fn env_var(name: &str) -> String {
    format!("ROVIBE_KEY_{}", name.to_uppercase().replace('-', "_"))
}

fn keyring_allowed() -> bool {
    std::env::var_os("ROVIBE_HOME").is_none_or(|v| v.is_empty())
        && crate::util::find_program("secret-tool").is_some()
}

fn file(paths: &Paths, name: &str) -> PathBuf {
    paths.data_dir.join("keys").join(name)
}

/// The key and where it came from, if there is one.
pub fn get(paths: &Paths, name: &str) -> anyhow::Result<Option<(String, Store)>> {
    get_in(paths, name, keyring_allowed())
}

fn get_in(paths: &Paths, name: &str, keyring: bool) -> anyhow::Result<Option<(String, Store)>> {
    check_name(name)?;
    if let Ok(v) = std::env::var(env_var(name)) {
        if !v.trim().is_empty() {
            return Ok(Some((v.trim().to_string(), Store::Env)));
        }
    }
    if keyring {
        if let Ok(out) = Command::new("secret-tool")
            .args(["lookup", "service", "rovibe", "key", name])
            .stderr(Stdio::null())
            .output()
        {
            let v = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if out.status.success() && !v.is_empty() {
                return Ok(Some((v, Store::SecretService)));
            }
        }
    }
    match std::fs::read_to_string(file(paths, name)) {
        Ok(v) if !v.trim().is_empty() => Ok(Some((v.trim().to_string(), Store::File))),
        _ => Ok(None),
    }
}

/// Saves a key: in the Secret Service when there is one, otherwise in a `0600` file.
pub fn set(paths: &Paths, name: &str, value: &str) -> anyhow::Result<Store> {
    set_in(paths, name, value, keyring_allowed())
}

fn set_in(paths: &Paths, name: &str, value: &str, keyring: bool) -> anyhow::Result<Store> {
    check_name(name)?;
    let value = value.trim();
    anyhow::ensure!(!value.is_empty(), "the key is empty");
    anyhow::ensure!(
        !value.contains(char::is_whitespace),
        "the key contains spaces or line breaks: paste it again"
    );
    if keyring {
        let child = Command::new("secret-tool")
            .args([
                "store",
                "--label",
                &format!("RoVibe {name} key"),
                "service",
                "rovibe",
                "key",
                name,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        if let Ok(mut c) = child {
            if let Some(mut i) = c.stdin.take() {
                let _ = i.write_all(value.as_bytes());
            }
            if c.wait().is_ok_and(|s| s.success()) {
                // A file left from before would shadow nothing (the keyring wins) but is a copy too many.
                let _ = std::fs::remove_file(file(paths, name));
                return Ok(Store::SecretService);
            }
        }
    }
    let f = file(paths, name);
    let dir = f.parent().context("no keys folder")?;
    std::fs::create_dir_all(dir)?;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    let mut fh = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&f)?;
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600))?;
    fh.write_all(value.as_bytes())?;
    Ok(Store::File)
}

/// Forgets a key everywhere RoVibe may have put it. True when something was removed.
pub fn remove(paths: &Paths, name: &str) -> anyhow::Result<bool> {
    remove_in(paths, name, keyring_allowed())
}

fn remove_in(paths: &Paths, name: &str, keyring: bool) -> anyhow::Result<bool> {
    check_name(name)?;
    let mut removed = std::fs::remove_file(file(paths, name)).is_ok();
    if keyring {
        removed |= Command::new("secret-tool")
            .args(["clear", "service", "rovibe", "key", name])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
    }
    Ok(removed)
}

/// `abcd…wxyz`: enough to tell keys apart, never the key.
pub fn masked(key: &str) -> String {
    let n = key.chars().count();
    if n <= 10 {
        return "…".into();
    }
    let head: String = key.chars().take(4).collect();
    let tail: String = key.chars().skip(n - 4).collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_store_is_private() {
        let d = tempfile::tempdir().unwrap();
        let p = Paths::under(d.path());
        // The test's own key name never reaches the user's keyring.
        assert!(get_in(&p, "analytics", false).unwrap().is_none());
        assert!(set_in(&p, "nope", "x", false).is_err());
        assert!(set_in(&p, "analytics", "two words", false).is_err());
        assert_eq!(
            set_in(&p, "analytics", " secret-key-123456 \n", false).unwrap(),
            Store::File
        );
        let (k, s) = get_in(&p, "analytics", false).unwrap().unwrap();
        assert_eq!((k.as_str(), s), ("secret-key-123456", Store::File));
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(file(&p, "analytics"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        assert_eq!(masked(&k), "secr…3456");
        assert!(remove_in(&p, "analytics", false).unwrap());
        assert!(get_in(&p, "analytics", false).unwrap().is_none());
    }
}

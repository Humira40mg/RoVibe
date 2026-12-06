//! The live-publish key (plan §8): an Open Cloud key with the `universe:publish` permission, stored only
//! encrypted with a passphrase you type in the publish dialog. Nothing running unattended as your user can
//! use it, and this code is not part of the `rovibe` binary agents reach.
//!
//! File `<data dir>/keys/live-publish.enc`: `RVLK1`, 16 bytes of salt, 12 bytes of nonce, then the key
//! encrypted with ChaCha20-Poly1305 under a key derived from the passphrase with Argon2id.

use std::path::PathBuf;

use anyhow::{Context, bail};
use argon2::Argon2;
use chacha20poly1305::aead::rand_core::RngCore;
use chacha20poly1305::aead::{Aead, AeadCore, KeyInit, OsRng};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};
use rovibe_core::Paths;

const MAGIC: &[u8] = b"RVLK1";
/// Shorter passphrases are refused.
pub const MIN_PASSPHRASE: usize = 8;

pub fn file(paths: &Paths) -> PathBuf {
    paths.data_dir.join("keys").join("live-publish.enc")
}

pub fn exists(paths: &Paths) -> bool {
    file(paths).is_file()
}

fn derive(passphrase: &str, salt: &[u8]) -> anyhow::Result<Key> {
    let mut k = [0u8; 32];
    Argon2::default()
        .hash_password_into(passphrase.as_bytes(), salt, &mut k)
        .map_err(|e| anyhow::anyhow!("key derivation: {e}"))?;
    Ok(Key::from(k))
}

pub fn seal(key: &str, passphrase: &str) -> anyhow::Result<Vec<u8>> {
    let key = key.trim();
    if key.is_empty() || key.contains(char::is_whitespace) {
        bail!("the key is empty or contains spaces: paste it again");
    }
    if passphrase.chars().count() < MIN_PASSPHRASE {
        bail!("the passphrase must have at least {MIN_PASSPHRASE} characters");
    }
    let mut salt = [0u8; 16];
    OsRng.fill_bytes(&mut salt);
    let cipher = ChaCha20Poly1305::new(&derive(passphrase, &salt)?);
    let nonce = ChaCha20Poly1305::generate_nonce(&mut OsRng);
    let ct = cipher
        .encrypt(&nonce, key.as_bytes())
        .map_err(|_| anyhow::anyhow!("encryption failed"))?;
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn open(data: &[u8], passphrase: &str) -> anyhow::Result<String> {
    let rest = data
        .strip_prefix(MAGIC)
        .context("not a RoVibe live-publish key file")?;
    anyhow::ensure!(rest.len() > 28, "the live-publish key file is damaged");
    let (salt, rest) = rest.split_at(16);
    let (nonce, ct) = rest.split_at(12);
    let cipher = ChaCha20Poly1305::new(&derive(passphrase, salt)?);
    let pt = cipher
        .decrypt(Nonce::from_slice(nonce), ct)
        .map_err(|_| anyhow::anyhow!("wrong passphrase"))?;
    String::from_utf8(pt).context("the live-publish key file is damaged")
}

pub fn save(paths: &Paths, key: &str, passphrase: &str) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let sealed = seal(key, passphrase)?;
    let f = file(paths);
    let dir = f.parent().context("no keys folder")?;
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    rovibe_core::util::write_atomic(&f, &sealed)?;
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

pub fn unlock(paths: &Paths, passphrase: &str) -> anyhow::Result<String> {
    let data = std::fs::read(file(paths)).context("no live-publish key yet")?;
    open(&data, passphrase)
}

pub fn remove(paths: &Paths) -> anyhow::Result<bool> {
    match std::fs::remove_file(file(paths)) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_wrong_passphrase() {
        let sealed = seal("live-key-123", "correct horse").unwrap();
        assert!(!sealed.windows(12).any(|w| w == b"live-key-123"));
        assert_eq!(open(&sealed, "correct horse").unwrap(), "live-key-123");
        assert!(open(&sealed, "wrong horse!").is_err());
        assert!(seal("k", "short").is_err());
        let mut bad = sealed.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(open(&bad, "correct horse").is_err());
    }
}

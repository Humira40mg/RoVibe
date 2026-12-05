//! Where RoVibe keeps its files (XDG base directories).
//!
//! `ROVIBE_HOME=<dir>` puts config, data and state under one directory; tests and demos use it.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub state_dir: PathBuf,
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(var) {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => crate::util::home_dir().join(fallback),
    }
}

impl Paths {
    pub fn from_env() -> Paths {
        if let Some(root) = std::env::var_os("ROVIBE_HOME").filter(|v| !v.is_empty()) {
            return Paths::under(Path::new(&root));
        }
        Paths {
            config_dir: xdg("XDG_CONFIG_HOME", ".config").join("rovibe"),
            data_dir: xdg("XDG_DATA_HOME", ".local/share").join("rovibe"),
            state_dir: xdg("XDG_STATE_HOME", ".local/state").join("rovibe"),
        }
    }

    pub fn under(root: &Path) -> Paths {
        Paths {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            state_dir: root.join("state"),
        }
    }

    pub fn ensure(&self) -> std::io::Result<()> {
        for d in [&self.config_dir, &self.data_dir, &self.state_dir] {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }

    pub fn config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    pub fn db_file(&self) -> PathBuf {
        self.data_dir.join("rovibe.db")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.state_dir.join("logs")
    }
}

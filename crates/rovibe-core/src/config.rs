//! `~/.config/rovibe/config.toml`. Never holds secrets (API keys live in the keyring).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::util::{expand_tilde, write_atomic};

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Config {
    /// Environment shown by default in the window and used when `--env` is omitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_environment: Option<String>,

    #[serde(default, rename = "environment", skip_serializing_if = "Vec::is_empty")]
    pub environments: Vec<Environment>,

    #[serde(default)]
    pub agents: AgentSettings,

    #[serde(default)]
    pub studio: StudioSettings,

    #[serde(default, rename = "mcp_server", skip_serializing_if = "Vec::is_empty")]
    pub mcp_servers: Vec<McpServerEntry>,
}

/// Where RoVibe saves work: a root folder and the subfolders for code, worlds, assets… (plan §3.3).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Environment {
    pub name: String,
    pub root: String,
    #[serde(default)]
    pub folders: Folders,
    #[serde(default = "default_library_kinds")]
    pub library_kinds: BTreeMap<String, String>,
}

/// Folder templates, relative to the environment root (or absolute). `{game}` is the game's folder name.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Folders {
    pub game: String,
    pub code: String,
    pub worlds: String,
    pub backups: String,
    pub captures: String,
    pub exports: String,
    pub library: String,
}

impl Default for Folders {
    fn default() -> Self {
        Folders {
            game: "{game}".into(),
            code: "{game}/code".into(),
            worlds: "{game}/worlds".into(),
            backups: "{game}/worlds/backups".into(),
            captures: "{game}/captures".into(),
            exports: "{game}/exports".into(),
            library: "_library".into(),
        }
    }
}

/// The folder kinds a game has. Order is the display order.
pub const FOLDER_KEYS: [&str; 7] = [
    "game", "code", "worlds", "backups", "captures", "exports", "library",
];

/// Asset kinds of the library (plan §6.3) and their default subfolder.
pub const ASSET_KINDS: [(&str, &str); 8] = [
    ("model", "models"),
    ("sfx", "sfx"),
    ("music", "music"),
    ("voice", "voices"),
    ("texture", "textures"),
    ("image", "images"),
    ("vfx", "vfx"),
    ("animation", "animations"),
];

fn default_library_kinds() -> BTreeMap<String, String> {
    ASSET_KINDS
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

impl Folders {
    pub fn get(&self, key: &str) -> Option<&str> {
        Some(match key {
            "game" => &self.game,
            "code" => &self.code,
            "worlds" => &self.worlds,
            "backups" => &self.backups,
            "captures" => &self.captures,
            "exports" => &self.exports,
            "library" => &self.library,
            _ => return None,
        })
    }

    pub fn set(&mut self, key: &str, value: String) -> anyhow::Result<()> {
        let slot = match key {
            "game" => &mut self.game,
            "code" => &mut self.code,
            "worlds" => &mut self.worlds,
            "backups" => &mut self.backups,
            "captures" => &mut self.captures,
            "exports" => &mut self.exports,
            "library" => &mut self.library,
            _ => bail!(
                "unknown folder « {key} » (expected one of: {})",
                FOLDER_KEYS.join(", ")
            ),
        };
        *slot = value;
        Ok(())
    }
}

impl Environment {
    pub fn new(name: &str, root: &str) -> Environment {
        Environment {
            name: name.to_string(),
            root: root.to_string(),
            folders: Folders::default(),
            library_kinds: default_library_kinds(),
        }
    }

    pub fn root_path(&self) -> PathBuf {
        expand_tilde(&self.root)
    }

    /// Resolves a folder template for a game folder name. Absolute templates ignore the root.
    pub fn resolve(&self, template: &str, game_dir: &str) -> PathBuf {
        let t = template.replace("{game}", game_dir);
        let p = expand_tilde(&t);
        if p.is_absolute() {
            p
        } else {
            self.root_path().join(p)
        }
    }

    pub fn folder(&self, key: &str, game_dir: &str) -> Option<PathBuf> {
        self.folders.get(key).map(|t| self.resolve(t, game_dir))
    }

    /// Library subfolder for one asset kind, e.g. `<root>/_library/sfx`.
    pub fn library_folder(&self, kind: &str) -> Option<PathBuf> {
        let sub = self.library_kinds.get(kind)?;
        Some(self.resolve(&self.folders.library, "").join(sub))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AgentSettings {
    /// `claude-bg` (Claude Code background sessions) or `tmux` (fallback).
    pub backend: String,
    pub claude_args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
}

impl Default for AgentSettings {
    fn default() -> Self {
        AgentSettings {
            backend: "claude-bg".into(),
            claude_args: vec![],
            model: None,
            env: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StudioSettings {
    /// Command that starts the TuxBlox launcher; `--open-file <path>` or a link is appended.
    pub launcher: Vec<String>,
    /// Path of TuxBlox's `studio-mcp` gateway (to be confirmed in phase 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub studio_mcp: Option<String>,
}

impl Default for StudioSettings {
    fn default() -> Self {
        StudioSettings {
            launcher: vec!["flatpak".into(), "run".into(), "net.tuxblox.TuxBlox".into()],
            studio_mcp: None,
        }
    }
}

/// An MCP server folder registered in RoVibe's gateway (plan §3.5, §6.4).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct McpServerEntry {
    pub folder: String,
    /// `dispo` (started on demand), `auto` (tools exposed upfront) or `direct`.
    #[serde(default = "default_mode")]
    pub mode: String,
}

fn default_mode() -> String {
    "dispo".into()
}

const HEADER: &str =
    "# RoVibe configuration. Secrets never go here (API keys are kept in the system keyring).\n\n";

impl Config {
    pub fn load_or_default(path: &Path) -> anyhow::Result<Config> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::parse(&text).with_context(|| format!("reading {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    pub fn parse(text: &str) -> anyhow::Result<Config> {
        let cfg: Config = toml::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn validate(&self) -> anyhow::Result<()> {
        let mut seen = std::collections::HashSet::new();
        for e in &self.environments {
            if e.name.trim().is_empty() {
                bail!("an environment has an empty name");
            }
            if !seen.insert(e.name.as_str()) {
                bail!("environment « {} » is defined twice", e.name);
            }
            if e.root.trim().is_empty() {
                bail!("environment « {} » has no root folder", e.name);
            }
        }
        if let Some(a) = &self.active_environment {
            if !self.environments.iter().any(|e| &e.name == a) {
                bail!("active_environment « {a} » does not exist");
            }
        }
        Ok(())
    }

    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        self.validate()?;
        let text = format!("{HEADER}{}", toml::to_string_pretty(self)?);
        write_atomic(path, text.as_bytes()).with_context(|| format!("writing {}", path.display()))
    }

    pub fn environment(&self, name: &str) -> Option<&Environment> {
        self.environments.iter().find(|e| e.name == name)
    }

    pub fn environment_mut(&mut self, name: &str) -> Option<&mut Environment> {
        self.environments.iter_mut().find(|e| e.name == name)
    }

    /// The environment to use when none is given: the active one, else the only one.
    pub fn default_environment(&self) -> Option<&Environment> {
        match &self.active_environment {
            Some(a) => self.environment(a),
            None if self.environments.len() == 1 => self.environments.first(),
            None => None,
        }
    }

    pub fn add_environment(&mut self, env: Environment) -> anyhow::Result<()> {
        if self.environment(&env.name).is_some() {
            bail!("environment « {} » already exists", env.name);
        }
        let first = self.environments.is_empty();
        let name = env.name.clone();
        self.environments.push(env);
        if first {
            self.active_environment = Some(name);
        }
        self.validate()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_resolution() {
        let mut cfg = Config::default();
        cfg.add_environment(Environment::new("roblox", "/data/Roblox"))
            .unwrap();
        assert_eq!(cfg.active_environment.as_deref(), Some("roblox"));
        let env = cfg.environment("roblox").unwrap();
        assert_eq!(
            env.folder("worlds", "boat-game").unwrap(),
            PathBuf::from("/data/Roblox/boat-game/worlds")
        );
        assert_eq!(
            env.library_folder("sfx").unwrap(),
            PathBuf::from("/data/Roblox/_library/sfx")
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        cfg.save(&path).unwrap();
        let back = Config::load_or_default(&path).unwrap();
        assert_eq!(back, cfg);
    }

    #[test]
    fn absolute_folder_overrides_root() {
        let mut env = Environment::new("e", "/root");
        env.folders.set("code", "/src/{game}".into()).unwrap();
        assert_eq!(env.folder("code", "g").unwrap(), PathBuf::from("/src/g"));
        assert!(env.folders.set("nope", "x".into()).is_err());
    }

    #[test]
    fn rejects_duplicates_and_unknown_active() {
        assert!(
            Config::parse(
                "[[environment]]\nname='a'\nroot='/x'\n[[environment]]\nname='a'\nroot='/y'\n"
            )
            .is_err()
        );
        assert!(
            Config::parse("active_environment='b'\n[[environment]]\nname='a'\nroot='/x'\n")
                .is_err()
        );
        let ok = Config::parse("[[environment]]\nname='a'\nroot='~/R'\n").unwrap();
        assert_eq!(ok.environments[0].folders, Folders::default());
        assert_eq!(ok.studio.launcher[2], "net.tuxblox.TuxBlox");
    }
}

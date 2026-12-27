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

    #[serde(default)]
    pub locks: LockSettings,

    #[serde(default)]
    pub sync: SyncSettings,

    #[serde(default)]
    pub checks: CheckSettings,

    #[serde(default)]
    pub assets: AssetSettings,

    #[serde(default)]
    pub gateway: GatewaySettings,

    #[serde(default)]
    pub memory: MemorySettings,

    #[serde(default)]
    pub stats: StatsSettings,

    #[serde(default)]
    pub live: LiveSettings,

    #[serde(default)]
    pub backup: BackupSettings,

    #[serde(default)]
    pub voice: VoiceSettings,

    #[serde(default, skip_serializing_if = "SpeechSettings::is_default")]
    pub speech: SpeechSettings,

    #[serde(default)]
    pub blender: BlenderSettings,

    #[serde(default, skip_serializing_if = "RobloxSettings::is_default")]
    pub roblox: RobloxSettings,

    #[serde(default)]
    pub discord: DiscordSettings,

    #[serde(default, skip_serializing_if = "GddSettings::is_default")]
    pub gdd: GddSettings,

    #[serde(default, skip_serializing_if = "UiSettings::is_default")]
    pub ui: UiSettings,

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
    /// The environment's memory vault (Markdown notes, Obsidian-compatible; plan §6.6).
    #[serde(default = "default_memory_folder")]
    pub memory: String,
    /// The game's context documents (game design, story, art direction…) given to its agents.
    #[serde(default = "default_docs_folder")]
    pub docs: String,
}

fn default_memory_folder() -> String {
    "_memory".into()
}

fn default_docs_folder() -> String {
    "{game}/docs".into()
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
            memory: default_memory_folder(),
            docs: default_docs_folder(),
        }
    }
}

/// The folder kinds a game has. Order is the display order.
pub const FOLDER_KEYS: [&str; 9] = [
    "game", "code", "docs", "worlds", "backups", "captures", "exports", "library", "memory",
];

/// Folder keys that belong to the environment, not to one game.
pub const SHARED_FOLDER_KEYS: [&str; 2] = ["library", "memory"];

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
            "memory" => &self.memory,
            "docs" => &self.docs,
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
            "memory" => &mut self.memory,
            "docs" => &mut self.docs,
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

    /// The memory vault of this environment.
    pub fn memory_root(&self) -> PathBuf {
        self.resolve(&self.folders.memory, "")
    }

    /// Makes sure the vault can be read: mounts its disk when it is not mounted (disk.rs). Fails,
    /// naming the missing disk, when it still cannot be found; the caller must then change nothing.
    pub fn ensure_vault(&self) -> anyhow::Result<PathBuf> {
        let v = self.memory_root();
        crate::disk::ensure(&v, false)
            .map_err(|e| anyhow::anyhow!("environment « {} »: {e:#}", self.name))?;
        Ok(v)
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

/// How agents run: Claude Code background sessions, or plain `claude` inside tmux (fallback).
pub const AGENT_BACKENDS: [&str; 2] = ["claude-bg", "tmux"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AgentSettings {
    /// `claude-bg` (Claude Code background sessions) or `tmux` (fallback).
    pub backend: String,
    pub claude_args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Claude Code effort of agents started without an employee (`low`, `medium`, `high`, `xhigh`);
    /// Claude's default when unset. Employees have their own (team.rs `work_of`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Model (and effort, `sonnet:high`) of RoVibe's sub-agents, by name (`rovibe-checker`…), instead of
    /// the ones they come with.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub subagent_models: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Claude Code skills that only make sense in roblox-ts games: switched off in the code folder of
    /// every Luau game (plan §6.5).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub typescript_skills: Vec<String>,
    /// Same for plugins (`name@marketplace`), which `skillOverrides` does not reach.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub typescript_plugins: Vec<String>,
    /// Claude Code permission mode for new agents (`manual`, `acceptEdits`, `auto`, `plan`…); Claude's
    /// own default when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// Give agents RoVibe's MCP servers on the command line (`--mcp-config`): `auto` (only those not
    /// already registered in Claude Code), `always` or `never`.
    pub mcp: String,
    /// Desktop notification (`notify-send`) when an agent waits for you, finishes or fails.
    pub notify: bool,
    /// Add a short RoVibe brief (game, agent name, locks, asset library) to each agent's system prompt.
    pub brief: bool,
    /// Offer RoVibe's sub-agents (checker, playtester, 3D artist, audio) to each agent (`--agents`).
    pub subagents: bool,
    /// Load RoVibe's bundled skills (VFX and animation, maps and objects in Studio, Blender) into each
    /// Claude Code agent (`--plugin-dir`, plugin `rovibe-skills`).
    pub skills: bool,
    /// "+ Agent" in the window starts an agent on the selected game at once, with these settings and
    /// no task (`start_prompt`); off: it opens the New agent form.
    pub quick_start: bool,
    /// First prompt of an agent started without a task; the default when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_prompt: Option<String>,
    /// Which agent CLI new agents run: `claude` (Claude Code, the default and the most integrated), `codex`,
    /// `opencode`, or a profile of `clis`. Other CLIs run in tmux (docs/AGENT_CLIS.md).
    pub cli: String,
    /// Extra arguments for `cli` when it is not Claude Code (Claude's are `claude_args`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cli_args: Vec<String>,
    /// Your own agent CLI profiles (or changes to the built-in `codex` and `opencode` ones).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub clis: BTreeMap<String, CliProfile>,
    /// How "Side by side" lays sessions out: `grid` (balanced: 2 columns, then the left one splits, then
    /// 4 corners…), `columns` or `rows`. Tiles can then be resized by dragging between them.
    pub tile_layout: String,
    /// Agents with nothing new for this many hours (finished, stopped or failed, and their session not
    /// open in the window) move to the "Archived" fold under their game; 0: never. Writing to one
    /// brings it back.
    pub archive_after_h: u32,
    /// How many messages an employee may write to their colleagues in an hour (teamtalk.rs): each one may
    /// wake a session. 0: employees do not write to each other.
    pub team_messages_per_hour: u32,
}

/// How RoVibe starts an agent CLI other than Claude Code.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CliProfile {
    /// The program, e.g. `codex`.
    pub command: String,
    /// Arguments always given to it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// How the first message is passed: `arg` (last argument), `flag:<flag>` (e.g. `flag:--prompt`) or
    /// `none`.
    pub prompt: String,
    /// How RoVibe's MCP servers are given to it: `codex` (`-c mcp_servers.…` overrides), `opencode`
    /// (`OPENCODE_CONFIG_CONTENT`) or `none` (configure them in the CLI yourself).
    pub mcp: String,
    /// Flag that picks the model, e.g. `--model` (none: the model field is ignored).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_flag: Option<String>,
}

impl Default for CliProfile {
    fn default() -> Self {
        CliProfile {
            command: String::new(),
            args: vec![],
            prompt: "arg".into(),
            mcp: "none".into(),
            model_flag: None,
        }
    }
}

/// The agent CLIs RoVibe knows without configuration (besides `claude`).
pub fn builtin_cli(name: &str) -> Option<CliProfile> {
    let p = |command: &str, prompt: &str, mcp: &str| CliProfile {
        command: command.into(),
        args: vec![],
        prompt: prompt.into(),
        mcp: mcp.into(),
        model_flag: Some("--model".into()),
    };
    match name {
        "codex" => Some(p("codex", "arg", "codex")),
        "opencode" => Some(p("opencode", "flag:--prompt", "opencode")),
        // Antigravity CLI: `-i` runs the first prompt and stays interactive. It has no flag for MCP
        // servers: add RoVibe's with `agy mcp add` (docs/AGENT_CLIS.md).
        "agy" => Some(p("agy", "flag:-i", "none")),
        _ => None,
    }
}

/// First prompt of an agent started without a task (`[agents] start_prompt` overrides it).
pub const DEFAULT_START_PROMPT: &str = "You were started from RoVibe without a task yet. Do not change anything: \
    say in one short sentence that you are ready, then wait for the user's instructions.";

impl AgentSettings {
    /// The profile of an agent CLI other than Claude Code: yours first, then the built-in one.
    pub fn profile(&self, cli: &str) -> Option<CliProfile> {
        self.clis.get(cli).cloned().or_else(|| builtin_cli(cli))
    }

    /// Every CLI name agents can run.
    pub fn cli_names(&self) -> Vec<String> {
        let mut v: Vec<String> = ["claude", "codex", "opencode", "agy"]
            .map(String::from)
            .to_vec();
        for k in self.clis.keys() {
            if !v.contains(k) {
                v.push(k.clone());
            }
        }
        v
    }

    /// The first prompt of an agent started without a task.
    pub fn start_prompt(&self) -> &str {
        self.start_prompt
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or(DEFAULT_START_PROMPT)
    }
}

impl Default for AgentSettings {
    fn default() -> Self {
        AgentSettings {
            backend: "claude-bg".into(),
            claude_args: vec![],
            model: None,
            effort: None,
            subagent_models: BTreeMap::new(),
            env: BTreeMap::new(),
            typescript_skills: vec![],
            typescript_plugins: vec![],
            permission_mode: None,
            mcp: "auto".into(),
            notify: true,
            brief: true,
            subagents: true,
            skills: true,
            quick_start: true,
            start_prompt: None,
            cli: "claude".into(),
            cli_args: vec![],
            clis: BTreeMap::new(),
            tile_layout: "grid".into(),
            archive_after_h: 24,
            team_messages_per_hour: 20,
        }
    }
}

/// Layouts of "Side by side" (`agents.tile_layout`).
pub const TILE_LAYOUTS: [&str; 3] = ["grid", "columns", "rows"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StudioSettings {
    /// Command that starts the Studio launcher; `--open-file <path>` or a `roblox-studio:` link is appended.
    /// With flatpak's `--file-forwarding`, the path is wrapped in `@@ … @@` (`@@u … @@` for a link) so the
    /// sandbox can open files outside the home folder through the document portal.
    pub launcher: Vec<String>,
    /// Command of the Studio MCP server (TuxBlox: Settings > Advanced > Copy MCP Gateway Location).
    /// When unset, RoVibe tries `~/.tuxblox/studio-mcp`, then `roblox-studio-mcp` on the PATH.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub studio_mcp: Option<String>,
    /// Rojo, which builds the game's code (its `default.project.json`) into the place before an upload.
    pub rojo: String,
    /// Program name of Studio's processes (matched against whole arguments, by file name); used to close
    /// Studio when a lock expires.
    pub process_match: String,
    /// Seconds to wait for Studio to show the expected place after opening it.
    pub open_timeout_s: u64,
    /// World backups kept per game.
    pub backups_keep: usize,
    /// Warn above this size (MB) before uploading a world; refuse above `world_max_mb`.
    pub world_warn_mb: u64,
    pub world_max_mb: u64,
    /// Port on localhost where RoVibe's Studio plugin reaches RoVibe (studiobridge.rs); 0: off.
    pub bridge_port: u16,
    /// Minutes an agent waits for your answer before a multiplayer test (asks.rs); no answer: no test.
    pub ask_wait_min: u64,
    /// Studio's local plugins folder, when `rovibe studio plugin install` cannot find it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugins_dir: Option<String>,
}

impl Default for StudioSettings {
    fn default() -> Self {
        StudioSettings {
            // As in TuxBlox's own .desktop files.
            launcher: [
                "flatpak",
                "run",
                "--branch=stable",
                "--arch=x86_64",
                "--command=tuxblox",
                "--file-forwarding",
                "net.tuxblox.TuxBlox",
            ]
            .map(String::from)
            .to_vec(),
            studio_mcp: None,
            rojo: "rojo".into(),
            process_match: "RobloxStudioBeta.exe".into(),
            open_timeout_s: 120,
            backups_keep: 10,
            world_warn_mb: 80,
            world_max_mb: 100,
            bridge_port: 34879,
            ask_wait_min: 15,
            plugins_dir: None,
        }
    }
}

impl StudioSettings {
    pub fn studio_mcp_command(&self) -> std::path::PathBuf {
        if let Some(p) = &self.studio_mcp {
            return crate::util::expand_tilde(p);
        }
        let home = crate::util::home_dir();
        let tuxblox = home.join(".tuxblox/studio-mcp");
        if tuxblox.exists() {
            return tuxblox;
        }
        // PATH, plus ~/.local/bin in case PATH is minimal (systemd user timers).
        std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
            .unwrap_or_default()
            .into_iter()
            .chain([home.join(".local/bin")])
            .map(|d| d.join("roblox-studio-mcp"))
            .find(|f| f.is_file())
            .unwrap_or(tuxblox)
    }

    /// Arguments that open `target` (a file path, or a `roblox-studio:` link) with the launcher.
    pub fn open_args(&self, target: &str, is_link: bool) -> Vec<String> {
        let forwarding = self.launcher.iter().any(|a| a == "--file-forwarding");
        let mut v = self.launcher.clone();
        match (is_link, forwarding) {
            (false, true) => v.extend(["--open-file", "@@", target, "@@"].map(String::from)),
            (false, false) => v.extend(["--open-file", target].map(String::from)),
            (true, true) => v.extend(["@@u", target, "@@"].map(String::from)),
            (true, false) => v.push(target.into()),
        }
        v
    }
}

/// Studio/GPU locks (plan §6.1).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LockSettings {
    /// Lifetime of a lock when the caller gives none, in minutes.
    pub default_ttl_min: i64,
    /// Hard cap from acquisition, renewals included, in minutes.
    pub max_hold_min: i64,
    /// Seconds between SIGTERM and SIGKILL when Studio is closed on expiry.
    pub studio_grace_s: u64,
    /// An agent's studio lock is released after this many minutes without a Studio tool call (0: off),
    /// so a forgotten lock does not block the other agents. Studio stays open; the work is saved.
    pub studio_idle_min: i64,
    /// Refuse Studio tool calls (Claude Code agents started by RoVibe) from an agent that does not hold
    /// the studio lock.
    pub studio_enforce: bool,
    /// How many may hold the studio lock at once, each with its own Studio (1: Studio is shared in turn).
    pub studio_holders: u32,
    /// How many may hold the gpu lock at once (1: one GPU-heavy job at a time).
    pub gpu_holders: u32,
}

/// The most holders a lock can be set to (the window's spin buttons stop there too).
pub const MAX_LOCK_HOLDERS: u32 = 8;

impl LockSettings {
    /// How many may hold `res` at once (1 to [`MAX_LOCK_HOLDERS`], whatever the file says).
    pub fn holders(&self, res: crate::locks::Resource) -> usize {
        let n = match res {
            crate::locks::Resource::Studio => self.studio_holders,
            crate::locks::Resource::Gpu => self.gpu_holders,
        };
        n.clamp(1, MAX_LOCK_HOLDERS) as usize
    }

    pub fn set_holders(&mut self, res: crate::locks::Resource, n: u32) {
        let n = n.clamp(1, MAX_LOCK_HOLDERS);
        match res {
            crate::locks::Resource::Studio => self.studio_holders = n,
            crate::locks::Resource::Gpu => self.gpu_holders = n,
        }
    }
}

impl Default for LockSettings {
    fn default() -> Self {
        LockSettings {
            default_ttl_min: 15,
            max_hold_min: 60,
            studio_grace_s: 15,
            studio_idle_min: 5,
            studio_enforce: true,
            studio_holders: 1,
            gpu_holders: 1,
        }
    }
}

/// The world file is the game's only source (drift.rs, place_build.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SyncSettings {
    /// Before each upload, look for work saved in the place on Roblox that the world does not have, and
    /// refuse the upload when it would be erased.
    pub check: bool,
    /// The key used to read the place's versions (asset, read) and download them (legacy-asset, manage).
    pub key: String,
    /// When RoVibe opens a game's world in Studio, put the scripts of its code folder into it first, so a
    /// test in the world runs the current code (the world is backed up before).
    pub inject_code: bool,
    /// Bring work found only in the place on Roblox into the world (and code folder) instead of only
    /// refusing uploads: when RoVibe opens the world in Studio, and in the Publish window
    /// ([`crate::cloud_merge`]). Needs the same key permissions as the check.
    pub merge: bool,
}

impl Default for SyncSettings {
    fn default() -> Self {
        SyncSettings {
            check: true,
            key: "agent-save".into(),
            inject_code: true,
            merge: true,
        }
    }
}

/// The checks an agent's work must pass before it may say it is done (checks.rs).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CheckSettings {
    /// Claude Code agents get the check hooks (after each edit, and before they stop).
    pub enabled: bool,
    /// Check each Luau file right after an agent changes it, and tell it at once about new errors.
    pub after_edit: bool,
    /// Refuse "finished" while the work has new errors (the agent goes on fixing them).
    pub gate: bool,
    /// After this many refusals in a row, let the agent stop anyway (its report says what fails).
    pub max_refusals: u32,
    /// Claude Code agents of Luau games get luau-lsp as a language server: they jump to a definition,
    /// find the uses of a function and see type errors without reading whole files.
    pub code_intelligence: bool,
    /// Checks of a mission that names none: types, lint, format, build, playtest, views.
    pub default: Vec<String>,
    /// Programs (a name on the PATH or a full path).
    pub luau_lsp: String,
    pub selene: String,
    pub stylua: String,
    pub luauperf: String,
    pub lune: String,
    pub blink: String,
}

impl Default for CheckSettings {
    fn default() -> Self {
        CheckSettings {
            enabled: true,
            after_edit: true,
            gate: true,
            max_refusals: 3,
            code_intelligence: true,
            default: vec![
                "types".into(),
                "lint".into(),
                "build".into(),
                "perf".into(),
                "unit".into(),
            ],
            luau_lsp: "luau-lsp".into(),
            selene: "selene".into(),
            stylua: "stylua".into(),
            luauperf: "luauperf".into(),
            lune: "lune".into(),
            blink: "blink".into(),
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
    /// Exposed name; defaults to the manifest's `name`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Tools of this server that generate assets: they go through the anti-regeneration barrier and
    /// their output files are registered in the library (plan §6.3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub generators: Vec<String>,
    /// Asset kind of what the generators produce (`sfx`, `music`, `voice`, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// Takes the `gpu` lock while running. Defaults to `vram_mb >= gateway.gpu_min_vram_mb` in the manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu: Option<bool>,
}

impl McpServerEntry {
    pub fn new(folder: &str, mode: &str) -> McpServerEntry {
        McpServerEntry {
            folder: folder.into(),
            mode: mode.into(),
            name: None,
            generators: vec![],
            kind: None,
            gpu: None,
        }
    }
}

/// Server modes of the gateway.
pub const SERVER_MODES: [&str; 3] = ["dispo", "auto", "direct"];

/// Asset library and anti-regeneration barrier (plan §6.3).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AssetSettings {
    /// Share of the request's words an existing asset must match to be offered instead of generating.
    pub min_coverage: f64,
    /// Candidates returned by the barrier.
    pub candidates: usize,
    /// Lifetime of an `assets_override` ticket, in minutes (one call).
    pub override_min: i64,
    /// Blender, for 3D previews (Workbench engine, CPU). Empty disables 3D previews.
    pub blender: String,
    /// Direct MCP tools (not behind the gateway) checked by the `PreToolUse` hook `rovibe assets guard`,
    /// matched on the end of the tool name.
    pub guarded_tools: Vec<GuardedTool>,
    /// Closeness in meaning (cosine, 0 to 1) from which an existing asset is offered instead of generating,
    /// when search by meaning is on (`[memory] semantic`). Words alone use `min_coverage`.
    pub min_similarity: f64,
    /// Files an agent's MCP tools make (a path in the call or its answer, written in the last minutes)
    /// are added to the library where they are, with the tool and the prompt (`rovibe assets capture`).
    pub capture: bool,
    /// The guard also watches the tools seen making assets (voices excepted: each line is new).
    pub learn_tools: bool,
    /// After agents' sessions, the games' folders are searched for asset files the library does not have.
    pub scan: bool,
    /// Assets nobody described get a description, tags, style and mood from a background Claude run.
    pub auto_describe: bool,
    /// Model of that run.
    pub describe_model: String,
}

/// A direct generation tool watched by `rovibe assets guard`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GuardedTool {
    /// Suffix of the Claude tool name, e.g. `generate_3d` matches `mcp__<server>__generate_3d`.
    pub tool: String,
    pub kind: String,
    /// Arguments holding the description of what is generated.
    pub query_args: Vec<String>,
    /// The call is let through when one of these arguments is set (resuming a job, image input…).
    #[serde(default)]
    pub pass_if: Vec<String>,
}

impl Default for AssetSettings {
    fn default() -> Self {
        let g = |tool: &str, kind: &str, q: &[&str], pass: &[&str]| GuardedTool {
            tool: tool.into(),
            kind: kind.into(),
            query_args: q.iter().map(|s| s.to_string()).collect(),
            pass_if: pass.iter().map(|s| s.to_string()).collect(),
        };
        AssetSettings {
            min_coverage: 0.6,
            candidates: 5,
            override_min: 10,
            blender: "blender".into(),
            min_similarity: 0.62,
            capture: true,
            learn_tools: true,
            scan: true,
            auto_describe: true,
            describe_model: "haiku".into(),
            guarded_tools: vec![
                g("generate_3d", "model", &["prompt"], &["job", "image"]),
                g("generate_mesh", "model", &["textPrompt"], &[]),
                g(
                    "generate_material",
                    "texture",
                    &["materialDescription"],
                    &[],
                ),
            ],
        }
    }
}

/// `rovibe gateway` (plan §6.4).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GatewaySettings {
    /// Servers are stopped after this many idle minutes (0 = never).
    pub idle_min: u64,
    /// Servers whose manifest declares at least this much VRAM take the `gpu` lock.
    pub gpu_min_vram_mb: u64,
    /// How long a generator call may run before the gateway gives up waiting, in minutes.
    pub call_timeout_min: u64,
    /// Log files are rotated above this size.
    pub log_max_mb: u64,
    /// How long starting a GPU-heavy server waits for the `gpu` lock, in seconds.
    pub gpu_wait_s: u64,
}

impl Default for GatewaySettings {
    fn default() -> Self {
        GatewaySettings {
            idle_min: 10,
            gpu_min_vram_mb: 1000,
            call_timeout_min: 30,
            log_max_mb: 5,
            gpu_wait_s: 120,
        }
    }
}

/// The game memory vault (plan §6.6).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct MemorySettings {
    /// Give each agent a short briefing from the game's memory when its session starts.
    pub briefing: bool,
    /// Longest briefing, in characters.
    pub briefing_chars: usize,
    /// Map the game's script modules into the vault after `game import-place`.
    pub scan_on_import: bool,
    /// Version the vault with git (one commit per change, so every change can be undone). Needs `git`.
    pub git: bool,
    /// Add the notes that match each message sent to an agent (Claude Code's `UserPromptSubmit`).
    pub recall: bool,
    /// Most notes added to one message.
    pub recall_max: usize,
    /// Keep each agent session word for word in the vault (`archives/`), searchable with `memory recall`.
    pub archives: bool,
    /// Coffee break: a small model reads an employee's latest sessions in the background and updates
    /// their playbook (CARNET.md) and the game notes.
    pub coffee: bool,
    /// Model of the coffee break (`claude --model`).
    pub coffee_model: String,
    /// A coffee break is due after this many new sessions…
    pub coffee_after_sessions: usize,
    /// …and at least this many hours after the last one.
    pub coffee_min_hours: u64,
    /// One report per employee and day of work, written from the conversations by the coffee break's model
    /// (seance.rs).
    pub reports: bool,
    /// It is written once they have been quiet for this many minutes (or as soon as their session ends).
    pub report_after_min: u64,
    /// Bullets a playbook should hold at most; the weekly tidy condenses it below.
    pub carnet_max: usize,
    /// Search by meaning too (embeddings from a local server), mixed with the word search. Searches
    /// fall back to words alone when the server does not answer.
    pub semantic: bool,
    /// The embedding server: Ollama by default.
    pub embed_url: String,
    /// `ollama` (`/api/embed`) or `openai` (`/v1/embeddings`: llama.cpp's server, LM Studio…).
    pub embed_api: String,
    pub embed_model: String,
    /// Numbers kept per vector (EmbeddingGemma: 768, 512, 256 or 128). Changing it embeds everything again.
    pub embed_dims: usize,
    /// How close in meaning a note must be to come up with a message without sharing its words
    /// (cosine similarity, 0 to 1).
    pub semantic_min: f32,
    /// Let a small model pick the emoji of each note on the map of the Memory page.
    pub icons: bool,
    /// Its model (`claude --model`).
    pub icons_model: String,
}

impl Default for MemorySettings {
    fn default() -> Self {
        MemorySettings {
            briefing: true,
            briefing_chars: 3000,
            scan_on_import: true,
            git: true,
            recall: true,
            recall_max: 5,
            archives: true,
            coffee: true,
            coffee_model: "haiku".into(),
            coffee_after_sessions: 3,
            coffee_min_hours: 12,
            reports: true,
            report_after_min: 30,
            carnet_max: 60,
            semantic: true,
            embed_url: "http://127.0.0.1:11434".into(),
            embed_api: "ollama".into(),
            embed_model: "embeddinggemma".into(),
            embed_dims: 256,
            semantic_min: 0.5,
            icons: true,
            icons_model: "haiku".into(),
        }
    }
}

/// Game stats (plan §7): the Stats module in each game.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StatsSettings {
    /// Add the RoVibe Stats module to a game's code after `game import-place`.
    pub instrument_on_import: bool,
    /// When RoVibe ships a newer Live module, replace the older one in every game's code folder (the
    /// game runs it from its next upload or publish).
    pub update_live_module: bool,
    /// Agents' replies to players' feedback: `send` (they go to the player at once) or `draft` (they
    /// wait in the Feedback view for the developer's yes).
    pub feedback_agent_replies: String,
    /// The Feedback view shows agents' summaries in place of what players wrote (the text stays one
    /// click away).
    pub feedback_hide_text: bool,
}

impl Default for StatsSettings {
    fn default() -> Self {
        StatsSettings {
            instrument_on_import: true,
            update_live_module: true,
            feedback_agent_replies: "send".into(),
            feedback_hide_text: true,
        }
    }
}

/// Live stats (live.rs): what the games send in real time.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LiveSettings {
    /// The window reads the games' live stats while it is open.
    pub enabled: bool,
    /// Seconds between two reads of the queue.
    pub poll_seconds: u32,
    /// Seconds between two reads of the record the games keep in their data store (the queue already
    /// brings the batches while RoVibe is open; the first read after opening catches up the day).
    pub record_seconds: u32,
    /// Minute counts and events older than this are deleted (0 = keep everything); sessions stay.
    pub keep_days: u32,
}

impl Default for LiveSettings {
    fn default() -> Self {
        LiveSettings {
            enabled: true,
            poll_seconds: 5,
            record_seconds: 60,
            keep_days: 180,
        }
    }
}

/// `rovibe backup` (plan §10, phase 7).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BackupSettings {
    /// Where `rovibe backup now` writes; empty = `<data dir>/backups`. Another disk is better.
    pub dir: String,
    /// Automatic archives kept (older ones are deleted after each new one).
    pub keep: usize,
    /// Include the asset libraries (can be large); the database, config and game memory always are.
    pub libraries: bool,
}

impl Default for BackupSettings {
    fn default() -> Self {
        BackupSettings {
            dir: String::new(),
            keep: 14,
            libraries: false,
        }
    }
}

/// RoVibe's headless Blender (docs/BLENDER.md); the program is `[assets] blender`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct BlenderSettings {
    /// Start it with the window.
    pub autostart: bool,
    /// Stop it after this many minutes without a request (0: never). The open window keeps it alive.
    pub idle_minutes: u64,
    /// Render engine for previews: `eevee`, `workbench` (fast, flat) or `cycles` (slow).
    pub engine: String,
    /// Size of rendered images, in pixels (square).
    pub size: u32,
    /// Renders kept per scene.
    pub keep_renders: usize,
}

impl Default for BlenderSettings {
    fn default() -> Self {
        BlenderSettings {
            autostart: true,
            idle_minutes: 30,
            engine: "eevee".into(),
            size: 640,
            keep_renders: 30,
        }
    }
}

/// The Roblox account shown in the window (account.rs).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RobloxSettings {
    /// Username or user id; empty: the owner of the first configured API key.
    pub account: String,
}

impl RobloxSettings {
    fn is_default(&self) -> bool {
        *self == RobloxSettings::default()
    }
}

/// The Discord bot and its orchestrator (discord.rs, orchestrator.rs, docs/DISCORD.md). Off by default.
/// The game design interview (docs/GDD.md): the AI that asks, proposes, reviews and writes the document.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GddSettings {
    /// Claude model; empty: Claude Code's default.
    pub model: String,
    /// Language of the questions and of the document (`fr`, `en`, `es`, `pt`, `de`), or `auto`: the
    /// window's language (`[ui] language`).
    pub language: String,
    /// Longest wait for one answer of the AI, in minutes.
    pub timeout_min: u64,
}

impl Default for GddSettings {
    fn default() -> Self {
        GddSettings {
            model: String::new(),
            language: "auto".into(),
            timeout_min: 10,
        }
    }
}

impl GddSettings {
    pub fn is_default(&self) -> bool {
        *self == GddSettings::default()
    }
}

/// The window itself (Settings… in the menu).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UiSettings {
    /// Language of the window: `en` (default), `fr`, `es`, `pt` or `de` (crate::i18n::LANGUAGES).
    pub language: String,
}

impl Default for UiSettings {
    fn default() -> Self {
        UiSettings {
            language: "en".into(),
        }
    }
}

impl UiSettings {
    pub fn is_default(&self) -> bool {
        *self == UiSettings::default()
    }
}

/// The bot token is a key (`rovibe key set discord-bot`), never here.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct DiscordSettings {
    /// Run the bot while RoVibe's window is open, once it has a token and an owner (it starts and stops
    /// with the window).
    pub enabled: bool,
    /// The only Discord user the bot listens to (Developer Mode › right-click your name › Copy User ID).
    pub owner_id: String,
    /// Claude model of the orchestrator; empty: Claude Code's default.
    pub model: Option<String>,
    /// What the bot does when an agent finishes, waits or fails: `orchestrator` (the orchestrator reads it
    /// and reports, and may give the agent a next task), `notify` (a plain message) or `off`.
    pub events: String,
    /// Orchestrator turns in a row on agent events alone, without a message from you; past it, plain
    /// messages until you write again (keeps agents from bouncing work forever).
    pub max_auto_turns: u32,
    /// Longest orchestrator turn, in minutes.
    pub turn_timeout_min: u64,
    /// Permission mode of agents the orchestrator starts; empty: `[agents] permission_mode`. Nobody is
    /// at the computer to answer a prompt, so `acceptEdits` or `auto` keep them going.
    pub agent_permission_mode: Option<String>,
}

impl Default for DiscordSettings {
    fn default() -> Self {
        DiscordSettings {
            // It only runs once it has a token and an owner.
            enabled: true,
            owner_id: String::new(),
            model: None,
            events: "orchestrator".into(),
            max_auto_turns: 6,
            turn_timeout_min: 15,
            agent_permission_mode: None,
        }
    }
}

/// Optional local push-to-talk with whisper.cpp or Voxtral (docs/VOICE.md). Off by default.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VoiceSettings {
    pub push_to_talk: bool,
    /// Key held to record in the window (GTK accelerator syntax).
    pub key: String,
    /// whisper.cpp program; empty: `whisper-cli` on the PATH.
    pub whisper: String,
    /// ggml model file (e.g. `~/models/ggml-base.bin`).
    pub model: String,
    /// Spoken language (`fr`, `en`…) or `auto`.
    pub language: String,
    /// `arecord`, `pw-record`, `parecord` or `rec`; empty: the first found.
    pub recorder: String,
    /// The microphone: a PipeWire/PulseAudio source name (`pactl list short sources`); empty: the
    /// system's default input.
    pub microphone: String,
    /// Holding Space in a text field that has a microphone dictates (a short press still types a space).
    pub hold_space: bool,
    /// What turns speech into text: `whisper` (whisper.cpp, `whisper` and `model` above) or `voxtral`
    /// (Voxtral through a llama.cpp server, `[voice.voxtral]`).
    pub engine: String,
    #[serde(skip_serializing_if = "VoxtralSettings::is_default")]
    pub voxtral: VoxtralSettings,
}

/// Voxtral through llama.cpp's `llama-server` (rovibe_core::voxtral, docs/VOICE.md).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VoxtralSettings {
    /// Where the server listens. One already answering there (started by another program) is used as
    /// it is; RoVibe starts its own only when nothing listens.
    pub url: String,
    /// llama.cpp's server program; empty: `llama-server` on the PATH.
    pub server: String,
    /// The Voxtral model (`.gguf`).
    pub model: String,
    /// Its audio projector (`mmproj-….gguf`).
    pub mmproj: String,
    /// More arguments for the server RoVibe starts (`--host` and `--port` come from `url`).
    pub args: Vec<String>,
    /// Minutes without dictation before RoVibe stops the server it started (frees the graphics
    /// memory); 0: never. A server another program started is never stopped.
    pub idle_minutes: u64,
    /// Seconds to wait for a server to load its model.
    pub start_timeout_secs: u64,
}

impl Default for VoxtralSettings {
    fn default() -> Self {
        VoxtralSettings {
            url: "http://127.0.0.1:8765".into(),
            server: String::new(),
            model: String::new(),
            mmproj: String::new(),
            args: ["-ngl", "99", "-c", "8192"].map(String::from).to_vec(),
            idle_minutes: 10,
            start_timeout_secs: 120,
        }
    }
}

impl VoxtralSettings {
    pub fn is_default(&self) -> bool {
        *self == VoxtralSettings::default()
    }
}

impl Default for VoiceSettings {
    fn default() -> Self {
        VoiceSettings {
            push_to_talk: false,
            key: "<Ctrl>space".into(),
            whisper: String::new(),
            model: String::new(),
            language: "auto".into(),
            recorder: String::new(),
            microphone: String::new(),
            hold_space: true,
            engine: "whisper".into(),
            voxtral: VoxtralSettings::default(),
        }
    }
}

/// Employees' replies read aloud (docs/VOICE.md, rovibe_core::speech).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SpeechSettings {
    /// `auto` (Piper when its voice is installed, else espeak-ng), `piper`, `espeak`, `command` or `off`.
    pub engine: String,
    /// Piper program; empty: the one `rovibe voice speech-setup` installs, else `piper-tts` on the PATH.
    pub piper: String,
    /// A Piper voice name (`fr_FR-siwis-medium`) or `.onnx` file; empty: the voice of the window's language.
    pub voice: String,
    /// 1.0 is the voice's own pace; 1.25 a quarter faster.
    pub speed: f32,
    /// `pw-play`, `paplay`, `aplay` or `ffplay`; empty: the first found.
    pub player: String,
    /// With engine `command`: a shell command that reads the text on stdin and speaks it.
    pub command: String,
    /// Read an employee's new replies aloud while their chat is open.
    pub auto_read: bool,
}

impl Default for SpeechSettings {
    fn default() -> Self {
        SpeechSettings {
            engine: "auto".into(),
            piper: String::new(),
            voice: String::new(),
            speed: 1.0,
            player: String::new(),
            command: String::new(),
            auto_read: false,
        }
    }
}

impl SpeechSettings {
    pub fn is_default(&self) -> bool {
        *self == SpeechSettings::default()
    }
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
        for m in &self.mcp_servers {
            if !SERVER_MODES.contains(&m.mode.as_str()) {
                bail!(
                    "MCP server folder « {} »: mode « {} » is not one of {}",
                    m.folder,
                    m.mode,
                    SERVER_MODES.join(", ")
                );
            }
            if let Some(k) = &m.kind {
                if !ASSET_KINDS.iter().any(|(n, _)| n == k) {
                    bail!(
                        "MCP server folder « {} »: unknown asset kind « {k} »",
                        m.folder
                    );
                }
            }
        }
        if !["eevee", "workbench", "cycles"].contains(&self.blender.engine.as_str()) {
            bail!(
                "blender.engine « {} » is not one of eevee, workbench, cycles",
                self.blender.engine
            );
        }
        if !TILE_LAYOUTS.contains(&self.agents.tile_layout.as_str()) {
            bail!(
                "agents.tile_layout « {} » is not one of {}",
                self.agents.tile_layout,
                TILE_LAYOUTS.join(", ")
            );
        }
        if self.agents.cli != "claude" && self.agents.profile(&self.agents.cli).is_none() {
            bail!(
                "agents.cli « {} » is not one of {}",
                self.agents.cli,
                self.agents.cli_names().join(", ")
            );
        }
        for (name, p) in &self.agents.clis {
            if name == "claude" || name == "claude-bg" || name == "tmux" {
                bail!("agents.clis.{name}: this name is taken");
            }
            if p.command.trim().is_empty() {
                bail!("agents.clis.{name}: command is empty");
            }
            let prompt_ok = p.prompt == "arg"
                || p.prompt == "none"
                || p.prompt
                    .strip_prefix("flag:")
                    .is_some_and(|f| !f.is_empty());
            if !prompt_ok {
                bail!("agents.clis.{name}: prompt must be arg, none or flag:<flag>");
            }
            if !["codex", "opencode", "none"].contains(&p.mcp.as_str()) {
                bail!("agents.clis.{name}: mcp must be codex, opencode or none");
            }
        }
        if !AGENT_BACKENDS.contains(&self.agents.backend.as_str()) {
            bail!(
                "agents.backend « {} » is not one of {}",
                self.agents.backend,
                AGENT_BACKENDS.join(", ")
            );
        }
        if !["auto", "always", "never"].contains(&self.agents.mcp.as_str()) {
            bail!(
                "agents.mcp « {} » is not one of auto, always, never",
                self.agents.mcp
            );
        }
        if !["orchestrator", "notify", "off"].contains(&self.discord.events.as_str()) {
            bail!(
                "discord.events « {} » is not one of orchestrator, notify, off",
                self.discord.events
            );
        }
        let owner = self.discord.owner_id.trim();
        if !owner.is_empty() && (owner.len() < 15 || !owner.chars().all(|c| c.is_ascii_digit())) {
            bail!("discord.owner_id « {owner} » is not a Discord user id (a long number)");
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
mod open_args_tests {
    use super::StudioSettings;

    #[test]
    fn flatpak_file_forwarding_wraps_paths_and_links() {
        let s = StudioSettings::default();
        let a = s.open_args("/run/media/x/world.rbxl", false);
        assert_eq!(
            &a[a.len() - 4..],
            ["--open-file", "@@", "/run/media/x/world.rbxl", "@@"]
        );
        let a = s.open_args("roblox-studio:1+task:EditPlace", true);
        assert_eq!(
            &a[a.len() - 3..],
            ["@@u", "roblox-studio:1+task:EditPlace", "@@"]
        );
        let plain = StudioSettings {
            launcher: vec!["studio".into()],
            ..Default::default()
        };
        assert_eq!(
            plain.open_args("/w.rbxl", false),
            ["studio", "--open-file", "/w.rbxl"]
        );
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
        assert_eq!(ok.studio.launcher.last().unwrap(), "net.tuxblox.TuxBlox");
    }
}

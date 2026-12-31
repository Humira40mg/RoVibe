//! RoVibe core: everything that is not UI. This crate must never depend on a GUI library,
//! because the `rovibe` CLI and the MCP server link it (see `tests/no_gui_libs.rs` in rovibe-cli).

pub mod account;
pub mod agents;
pub mod asks;
pub mod assets;
pub mod attachments;
pub mod backup;
pub mod beats;
pub mod blender;
pub mod bot;
pub mod botcmds;
pub mod checks;
pub mod claude_mcp;
pub mod cloud;
pub mod cloud_merge;
pub mod cloudapi;
pub mod cloudkey;
pub mod coffee;
pub mod config;
pub mod db;
pub mod discord;
pub mod disk;
pub mod docs;
pub mod drift;
pub mod feedback;
pub mod gamemap;
pub mod games;
pub mod gdd;
pub mod health;
pub mod i18n;
pub mod instrument;
pub mod interns;
pub mod inventory;
pub mod journal;
pub mod langsetup;
pub mod library;
pub mod live;
pub mod live_chart;
pub mod locks;
pub mod look;
pub mod mcp_setup;
pub mod memhooks;
pub mod memory;
pub mod memscan;
pub mod missionreport;
pub mod noteicons;
pub mod notemap;
pub mod orchestrator;
pub mod ownership;
pub mod paths;
pub mod place_build;
pub mod place_import;
pub mod placelint;
pub mod places;
pub mod previews;
pub mod procs;
pub mod robloxapi;
pub mod robloxts;
pub mod seance;
pub mod secrets;
pub mod semantic;
pub mod servers;
pub mod sheet;
pub mod skillpack;
pub mod speech;
pub mod stats;
pub mod storepage;
pub mod studiobridge;
pub mod team;
pub mod teamtalk;
pub mod timers;
pub mod today;
pub mod usage;
pub mod util;
pub mod vaultgit;
pub mod video;
pub mod voice;
pub mod voxtral;
pub mod worlds;

pub use config::Config;
pub use paths::Paths;

/// Everything a command needs: resolved paths, loaded config and an open database.
pub struct Ctx {
    pub paths: Paths,
    pub config: Config,
    pub db: rusqlite::Connection,
}

impl Ctx {
    /// Opens (and migrates) the database and loads the config, creating defaults on first run.
    pub fn open() -> anyhow::Result<Ctx> {
        Self::open_with(Paths::from_env())
    }

    pub fn open_with(paths: Paths) -> anyhow::Result<Ctx> {
        paths.ensure()?;
        let config = Config::load_or_default(&paths.config_file())?;
        let db = db::open(&paths.db_file())?;
        Ok(Ctx { paths, config, db })
    }

    pub fn save_config(&self) -> anyhow::Result<()> {
        self.config.save(&self.paths.config_file())
    }

    /// How many may hold `res` at once, read from the config file now, so a change made in the window
    /// reaches agents' long-running `rovibe mcp` processes at their next acquisition.
    pub fn lock_holders(&self, res: locks::Resource) -> usize {
        Config::load_or_default(&self.paths.config_file())
            .map(|c| c.locks.holders(res))
            .unwrap_or_else(|_| self.config.locks.holders(res))
    }
}

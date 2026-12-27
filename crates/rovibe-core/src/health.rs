//! The health page: is everything RoVibe relies on installed and answering? Each item says what is
//! wrong in plain words and, when RoVibe can fix it, the command that does (`rovibe health`, and the
//! window's Health page).

use std::path::Path;

use serde::Serialize;

use crate::config::Config;
use crate::paths::Paths;
use crate::tr_noop;

/// Below this, the disk holding the games is said to be nearly full.
pub const LOW_DISK_GB: f64 = 5.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Ok,
    /// Works without it, less well.
    Warn,
    /// Something is broken.
    Bad,
    /// Not set up, and not needed.
    Off,
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    /// Group and name: English texts, translated where shown (`i18n::tr`).
    pub group: &'static str,
    pub name: &'static str,
    pub level: Level,
    /// A path, a version or what to do: not translated.
    pub detail: String,
    /// What fixes it: a label to translate and the `rovibe` arguments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<(&'static str, Vec<String>)>,
}

fn item(group: &'static str, name: &'static str, level: Level, detail: impl Into<String>) -> Item {
    Item {
        group,
        name,
        level,
        detail: detail.into(),
        fix: None,
    }
}

fn shown(p: &Path) -> String {
    crate::util::display_path(p)
}

/// Free space on the disk holding `p`, in GB.
pub fn free_gb(p: &Path) -> Option<f64> {
    use std::os::unix::ffi::OsStrExt;
    let mut p = p.to_path_buf();
    while !p.exists() {
        p = p.parent()?.to_path_buf();
    }
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    // SAFETY: statvfs fills the struct we own; the path is a valid C string.
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut s) != 0 {
            return None;
        }
        Some(s.f_bavail as f64 * s.f_frsize as f64 / 1e9)
    }
}

/// Everything checked, in the order shown. Quick: no network except the local embedding server.
pub fn check(cfg: &Config, paths: &Paths, conn: Option<&rusqlite::Connection>) -> Vec<Item> {
    let mut out = vec![];
    let setup = || {
        Some((
            tr_noop!("Install"),
            vec!["check".to_string(), "setup".to_string()],
        ))
    };

    // Agents.
    let agents = tr_noop!("Agents");
    out.push(match crate::util::find_program("claude") {
        Some(p) => item(agents, tr_noop!("Claude Code"), Level::Ok, shown(&p)),
        None => item(
            agents,
            tr_noop!("Claude Code"),
            Level::Bad,
            "`claude` is not on the PATH: https://claude.com/claude-code",
        ),
    });

    // Code checks.
    let code = tr_noop!("Code checks");
    let t = crate::checks::tools(cfg, paths);
    let npm = crate::checks::find_tool("npm", paths);
    for (name, found, tool) in [
        (tr_noop!("Types (luau-lsp)"), &t.luau_lsp, "luau-lsp"),
        (tr_noop!("Lint (selene)"), &t.selene, "selene"),
        (tr_noop!("Format (StyLua)"), &t.stylua, "stylua"),
        (tr_noop!("Build (Rojo)"), &t.rojo, "rojo"),
        (tr_noop!("Performance (luauperf)"), &t.luauperf, "luauperf"),
        (tr_noop!("Logic tests (Lune)"), &t.lune, "lune"),
        (tr_noop!("Remotes (Blink)"), &t.blink, "blink"),
        (tr_noop!("TypeScript games (npm)"), &npm, "npm"),
    ] {
        let i = match found {
            Some(p) => item(code, name, Level::Ok, shown(p)),
            None => item(
                code,
                name,
                if tool == "rojo" {
                    Level::Bad
                } else {
                    Level::Warn
                },
                crate::checks::install_hint(tool),
            ),
        };
        // `check setup` does not install these: the detail says how.
        out.push(i);
    }
    let defs_age = std::fs::metadata(&t.defs)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|m| m.elapsed().ok())
        .map(|d| d.as_secs() / 86_400);
    out.push(match defs_age {
        Some(d) if d <= 30 => item(
            code,
            tr_noop!("Roblox API types"),
            Level::Ok,
            shown(&t.defs),
        ),
        Some(d) => Item {
            fix: setup(),
            ..item(
                code,
                tr_noop!("Roblox API types"),
                Level::Warn,
                crate::tr!("{d} days old", d),
            )
        },
        None => Item {
            fix: setup(),
            ..item(
                code,
                tr_noop!("Roblox API types"),
                Level::Warn,
                crate::tr!("not downloaded"),
            )
        },
    });

    // Studio.
    let studio = tr_noop!("Studio");
    let mcp = cfg.studio.studio_mcp_command();
    out.push(if mcp.exists() || crate::util::find_program(&mcp.to_string_lossy()).is_some() {
        item(studio, tr_noop!("Studio MCP server"), Level::Ok, shown(&mcp))
    } else {
        item(
            studio,
            tr_noop!("Studio MCP server"),
            Level::Bad,
            crate::tr!(
                "not found: set [studio] studio_mcp in the config (the path of the Studio MCP server)"
            ),
        )
    });
    let plugin = crate::studiobridge::plugin_seen(paths);
    let connected = crate::studiobridge::connected(paths).is_some();
    let install = Some((
        tr_noop!("Install the plugin"),
        vec!["studio".into(), "plugin".into(), "install".into()],
    ));
    out.push(match (&plugin, connected) {
        _ if cfg.studio.bridge_port == 0 => item(
            studio,
            tr_noop!("RoVibe plugin"),
            Level::Off,
            crate::tr!("off ([studio] bridge_port = 0)"),
        ),
        (Some(p), true) if p.version < crate::studiobridge::PLUGIN_VERSION => Item {
            fix: install.clone(),
            ..item(
                studio,
                tr_noop!("RoVibe plugin"),
                Level::Warn,
                crate::tr!("connected, old version: install the new one",),
            )
        },
        (Some(p), true) => item(
            studio,
            tr_noop!("RoVibe plugin"),
            Level::Ok,
            crate::tr!("connected to « {place} »", place = p.place.as_str()),
        ),
        (Some(p), false) => item(
            studio,
            tr_noop!("RoVibe plugin"),
            Level::Off,
            crate::tr!(
                "last seen {at} (Studio closed?)",
                at = crate::util::stamp(p.at)
            ),
        ),
        (None, _) => Item {
            fix: install,
            ..item(
                studio,
                tr_noop!("RoVibe plugin"),
                Level::Warn,
                crate::tr!("not installed yet: multiplayer tests and the Ask panel need it"),
            )
        },
    });

    // Blender.
    let assets = tr_noop!("Assets");
    out.push(match crate::util::find_program(&cfg.assets.blender) {
        Some(p) => item(assets, tr_noop!("Blender"), Level::Ok, shown(&p)),
        None => item(
            assets,
            tr_noop!("Blender"),
            Level::Off,
            crate::tr!("not found: 3D previews and model work need it"),
        ),
    });

    // Memory.
    let memory = tr_noop!("Memory");
    if !cfg.memory.semantic {
        out.push(Item {
            fix: Some((
                tr_noop!("Set up"),
                vec!["memory".into(), "semantic".into(), "--setup".into()],
            )),
            ..item(
                memory,
                tr_noop!("Search by meaning"),
                Level::Off,
                crate::tr!("off: search by words only"),
            )
        });
    } else if let (Some(c), Some(env)) = (conn, cfg.default_environment()) {
        out.push(match crate::semantic::status(c, cfg, env) {
            Ok(s) if s.reachable && s.installed != Some(false) => item(
                memory,
                tr_noop!("Search by meaning"),
                Level::Ok,
                format!("{} on {} ({} notes)", s.model, s.server, s.notes),
            ),
            Ok(s) => Item {
                fix: Some((
                    tr_noop!("Set up"),
                    vec!["memory".into(), "semantic".into(), "--setup".into()],
                )),
                ..item(
                    memory,
                    tr_noop!("Search by meaning"),
                    Level::Warn,
                    s.error.unwrap_or_else(|| {
                        crate::tr!("{server} does not answer", server = s.server.as_str())
                    }),
                )
            },
            Err(e) => item(
                memory,
                tr_noop!("Search by meaning"),
                Level::Warn,
                format!("{e:#}"),
            ),
        });
    }

    // Storage.
    let storage = tr_noop!("Storage");
    if let Some(env) = cfg.default_environment() {
        let root = env.root_path();
        match free_gb(&root) {
            Some(gb) => out.push(item(
                storage,
                tr_noop!("Free space for the games"),
                if gb < LOW_DISK_GB {
                    Level::Bad
                } else {
                    Level::Ok
                },
                crate::tr!(
                    "{gb} GB free on {dir}",
                    gb = format!("{gb:.1}"),
                    dir = shown(&root)
                ),
            )),
            None => out.push(item(
                storage,
                tr_noop!("Free space for the games"),
                Level::Warn,
                crate::tr!("cannot read {dir}", dir = shown(&root)),
            )),
        }
    }
    let db = std::fs::metadata(paths.db_file())
        .map(|m| m.len())
        .unwrap_or(0);
    out.push(item(
        storage,
        tr_noop!("Database"),
        Level::Ok,
        format!("{:.1} MB, {}", db as f64 / 1e6, shown(&paths.db_file())),
    ));
    out
}

/// The worst level of a list (Ok when all are Ok or Off).
pub fn worst(items: &[Item]) -> Level {
    if items.iter().any(|i| i.level == Level::Bad) {
        Level::Bad
    } else if items.iter().any(|i| i.level == Level::Warn) {
        Level::Warn
    } else {
        Level::Ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checks_everything() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::under(t.path());
        let mut cfg = Config::default();
        cfg.environments.push(crate::config::Environment::new(
            "main",
            &t.path().to_string_lossy(),
        ));
        cfg.active_environment = Some("main".into());
        let items = check(&cfg, &paths, None);
        let names: Vec<&str> = items.iter().map(|i| i.name).collect();
        for n in [
            "Claude Code",
            "Types (luau-lsp)",
            "Build (Rojo)",
            "Roblox API types",
            "Studio MCP server",
            "RoVibe plugin",
            "Free space for the games",
            "Database",
        ] {
            assert!(names.contains(&n), "{n} missing: {names:?}");
        }
        // Never downloaded: a warning with the fix.
        let defs = items.iter().find(|i| i.name == "Roblox API types").unwrap();
        assert_eq!(defs.level, Level::Warn);
        assert_eq!(defs.fix.as_ref().unwrap().1, vec!["check", "setup"]);
        let plugin = items.iter().find(|i| i.name == "RoVibe plugin").unwrap();
        assert!(plugin.fix.is_some());
        assert!(free_gb(t.path()).unwrap() > 0.0);
        assert_ne!(worst(&items), Level::Ok);
    }
}

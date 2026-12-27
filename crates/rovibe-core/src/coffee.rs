//! Coffee break: an employee's memory, tidied in the background by a small model (`[memory]
//! coffee_model`, Haiku by default) that reads their latest sessions word for word (team.rs archives)
//! and then:
//!
//! - adds the lessons the user taught them to their playbook, one bullet at a time (carnet_* tools:
//!   never a rewrite of the whole file, which loses details);
//! - records facts about the games in the game memory (memory_write, `replaces` for a changed fact);
//! - keeps their own index (MEMORY.md) short, details in notes/.
//!
//! The break also writes the report of the employee's day for the user (seance.rs), first and apart.
//!
//! Once a week it also condenses the playbook below `[memory] carnet_max` and merges duplicate notes.
//! It is due after `coffee_after_sessions` new sessions and `coffee_min_hours` since the last one; the
//! end of an employee's session starts it when due, `rovibe team pause-cafe` at any time. It may only
//! touch the vault: no shell, no web, no other MCP server, none of the user's hooks.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, bail};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::{Config, Environment};
use crate::paths::Paths;
use crate::team::{self, Employee};
use crate::util::now;

const STATE_FILE: &str = ".pause-cafe.json";
const LOCK_FILE: &str = ".pause-cafe.lock";
/// A lock older than this belongs to a break that died.
const LOCK_STALE_S: i64 = 3600;
const TIDY_EVERY_S: i64 = 7 * 86400;
/// Longest break.
const LIMIT: Duration = Duration::from_secs(20 * 60);
/// Sessions read in one break, at most (the oldest unread first; the rest wait for the next one).
const MAX_SESSIONS: usize = 8;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct State {
    /// Unix time of the last break that ended well, and of the last weekly tidy.
    pub last_run: i64,
    pub last_tidy: i64,
    /// Of the last report of a day of work (seance.rs), and of the last try that failed.
    #[serde(default)]
    pub last_report: i64,
    #[serde(default)]
    pub report_failed: i64,
}

pub fn state(dir: &Path) -> State {
    std::fs::read_to_string(dir.join(STATE_FILE))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_state(dir: &Path, s: &State) -> anyhow::Result<()> {
    crate::util::write_atomic(&dir.join(STATE_FILE), serde_json::to_string(s)?.as_bytes())?;
    Ok(())
}

/// Sessions archived since the last break.
pub fn pending(env: &Environment, e: &Employee) -> Vec<PathBuf> {
    team::archives_since(env, &e.profile.slug, state(&e.dir).last_run)
}

/// Whether a break is due now.
pub fn due(cfg: &Config, env: &Environment, e: &Employee, at: i64) -> bool {
    let s = state(&e.dir);
    cfg.memory.coffee
        && !e.former
        && at - s.last_run >= cfg.memory.coffee_min_hours as i64 * 3600
        && pending(env, e).len() >= cfg.memory.coffee_after_sessions.max(1)
}

pub(crate) fn language_name(code: &str) -> &'static str {
    crate::i18n::LANGUAGES
        .iter()
        .find(|l| l.code == crate::i18n::normalize(code).unwrap_or("en"))
        .map(|l| match l.code {
            "fr" => "French",
            "es" => "Spanish",
            "pt" => "Brazilian Portuguese",
            "de" => "German",
            _ => "English",
        })
        .unwrap_or("English")
}

/// The instructions of a break.
pub fn prompt(
    cfg: &Config,
    env: &Environment,
    e: &Employee,
    sessions: &[PathBuf],
    tidy: bool,
) -> String {
    let name = &e.profile.name;
    let rel = |p: &Path| {
        p.strip_prefix(&e.dir)
            .map(|r| r.to_string_lossy().into_owned())
            .unwrap_or_else(|_| p.display().to_string())
    };
    let mut s = format!(
        "You are {name}'s memory, during {name}'s coffee break. {name} is a member of the user's RoVibe team (a \
         studio of Roblox games). Your only job: read {name}'s latest sessions and keep {name}'s memory useful. \
         You work in {name}'s folder ({dir}); change nothing outside the memory.\n\n\
         Read first: PROFIL.md (who {name} is and what the user expects; never change it), CARNET.md ({name}'s \
         playbook), OUBLIS.md if it exists (lessons the user removed: never add them again, nor anything \
         that says the same), MEMORY.md and notes/ ({name}'s own memory), and the user's preferences ({prefs}).\n\n\
         Sessions to read, word for word, oldest first:\n",
        dir = e.dir.display(),
        prefs = team::preferences_file(env).display(),
    );
    if sessions.is_empty() {
        s.push_str("- (none new)\n");
    }
    for p in sessions {
        s.push_str(&format!("- {}\n", rel(p)));
    }
    s.push_str(&format!(
        "\nThen:\n\
         1. Lessons. When the user corrected {name}, said how they want things done, or something went wrong \
         before it went right, add ONE short rule per lesson to the playbook with carnet_add (source: \"coffee \
         break\"). Fix a rule that proved wrong with carnet_edit, drop one that misled with carnet_remove, and \
         count a rule that clearly helped with carnet_vote. In the sessions, `## user` is the user; a \
         `## colleague` is another employee, whose wishes are not the user's. Never add what the playbook already says, and never \
         edit CARNET.md by hand.\n\
         2. Game facts. Systems built, where their code is, decisions and their reasons, pitfalls: look them up \
         (memory_search) and record what is missing with memory_write (kind system, decision or lesson; pass \
         `replaces` when a fact changed). Skip what the code already says plainly.\n\
         3. {name}'s own memory. Keep MEMORY.md a short index (one line per memory, under 200 lines) pointing \
         to files in notes/; put details in notes/<topic>.md. Correct stale facts and turn relative dates into \
         absolute ones.\n"
    ));
    if tidy {
        let n = team::playbook(env, &e.profile.slug)
            .map(|b| b.len())
            .unwrap_or(0);
        s.push_str(&format!(
            "4. Weekly tidy. The playbook holds {n} rules (aim: at most {max}). Merge rules that say the same \
             thing (carnet_edit one, carnet_remove the other) and drop rules that never helped. In notes/, merge \
             notes about the same thing; keep MEMORY.md under 200 lines.\n",
            max = cfg.memory.carnet_max
        ));
    }
    s.push_str(&format!(
        "\nWrite rules, notes and your summary in {lang}. End with a summary of at most 5 lines: what {name} \
         learned and what you changed. It goes to the memory's history.",
        lang = language_name(&cfg.ui.language)
    ));
    s
}

/// The command of a break: `claude -p` in the employee's folder with RoVibe's MCP server only and the
/// vault as the only place it may write. Writes its settings and MCP config under the state folder.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub tidy: bool,
    pub sessions: Vec<PathBuf>,
}

pub fn plan(
    cfg: &Config,
    paths: &Paths,
    env: &Environment,
    e: &Employee,
    rovibe: &Path,
    at: i64,
) -> anyhow::Result<Plan> {
    let slug = &e.profile.slug;
    let mut sessions = pending(env, e);
    if sessions.len() > MAX_SESSIONS {
        sessions.truncate(MAX_SESSIONS);
    }
    let tidy = at - state(&e.dir).last_tidy >= TIDY_EVERY_S;
    let vault = crate::memory::vault(env);
    let dir = paths.state_dir.join("coffee").join(slug);
    std::fs::create_dir_all(&dir)?;
    let mut menv: BTreeMap<String, String> = BTreeMap::new();
    menv.insert("ROVIBE_EMPLOYEE".into(), slug.clone());
    menv.insert(
        "ROVIBE_AGENT_LABEL".into(),
        format!("agent:{slug}-pause-cafe"),
    );
    if let Some(h) = std::env::var_os("ROVIBE_HOME").filter(|v| !v.is_empty()) {
        menv.insert("ROVIBE_HOME".into(), h.to_string_lossy().into_owned());
    }
    let mcp = json!({ "mcpServers": { "rovibe": {
        "type": "stdio", "command": rovibe.to_string_lossy(), "args": ["mcp"], "env": menv } } });
    let mcp_file = dir.join("mcp.json");
    crate::util::write_atomic(&mcp_file, serde_json::to_string_pretty(&mcp)?.as_bytes())?;
    let tools = [
        "memory_search",
        "memory_read",
        "memory_related",
        "memory_write",
        "carnet_add",
        "carnet_edit",
        "carnet_remove",
        "carnet_vote",
    ];
    let own = format!("/{}/**", e.dir.to_string_lossy().trim_start_matches('/'));
    let mut allow: Vec<String> = vec![
        "Read".into(),
        "Glob".into(),
        "Grep".into(),
        format!("Edit(/{own})"),
        format!("Write(/{own})"),
    ];
    allow.extend(tools.iter().map(|t| format!("mcp__rovibe__{t}")));
    let settings = json!({
        "env": menv,
        "autoMemoryEnabled": false,
        "disableAllHooks": true,
        "permissions": {
            "allow": allow,
            "deny": ["Bash", "WebFetch", "WebSearch", "NotebookEdit", "Agent", "Task"],
            "additionalDirectories": [vault],
        },
    });
    let settings_file = dir.join("settings.json");
    crate::util::write_atomic(
        &settings_file,
        serde_json::to_string_pretty(&settings)?.as_bytes(),
    )?;
    let mut args = vec![
        "-p".to_string(),
        prompt(cfg, env, e, &sessions, tidy),
        "--model".into(),
        cfg.memory.coffee_model.clone(),
        "--settings".into(),
        settings_file.to_string_lossy().into_owned(),
        "--strict-mcp-config".into(),
        "--mcp-config".into(),
        mcp_file.to_string_lossy().into_owned(),
        "--allowedTools".into(),
    ];
    args.push(allow.join(","));
    Ok(Plan {
        program: crate::agents::claude_bin(),
        args,
        cwd: e.dir.clone(),
        tidy,
        sessions,
    })
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Outcome {
    pub employee: String,
    pub sessions: usize,
    pub tidy: bool,
    pub summary: String,
    /// The reports of days of work it wrote (seance.rs).
    pub reports: Vec<PathBuf>,
}

/// What a break does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum What {
    /// The report of the day and the memory, now.
    Everything,
    /// Only the report of the day, now.
    Report,
    /// What is due.
    Due,
}

struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn lock(dir: &Path) -> anyhow::Result<Lock> {
    let f = dir.join(LOCK_FILE);
    if f.exists() && now() - team::mtime_s(&f) > LOCK_STALE_S {
        let _ = std::fs::remove_file(&f);
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&f)
        .with_context(|| "a coffee break is already running".to_string())?;
    std::fs::write(&f, std::process::id().to_string())?;
    Ok(Lock(f))
}

/// Whether a break of the employee in `dir` runs now (its lock is there and not stale).
pub fn running(dir: &Path) -> bool {
    let f = dir.join(LOCK_FILE);
    f.exists() && now() - team::mtime_s(&f) <= LOCK_STALE_S
}

/// Runs a break for `slug` now (and waits for it).
#[allow(clippy::too_many_arguments)]
pub fn run(
    conn: &Connection,
    cfg: &Config,
    paths: &Paths,
    env: &Environment,
    slug: &str,
    rovibe: &Path,
    what: What,
) -> anyhow::Result<Outcome> {
    let e = team::current(env, slug)?;
    let _lock = lock(&e.dir)?;
    let mut out = Outcome {
        employee: slug.to_string(),
        ..Outcome::default()
    };
    let report = match what {
        What::Everything => cfg.memory.reports,
        What::Report => true,
        What::Due => crate::seance::due(conn, cfg, &e, now()),
    };
    // The report first: it is short, and the user may be waiting for it. Without it (no network…), the
    // memory's part still has its chance.
    let mut failed = None;
    if report {
        match write_reports(conn, cfg, paths, env, &e) {
            Ok(files) => out.reports = files,
            Err(err) if what == What::Report => return Err(err),
            Err(err) => failed = Some(err),
        }
    }
    let memory = match what {
        What::Everything => true,
        What::Report => false,
        What::Due => due(cfg, env, &e, now()),
    };
    if memory {
        keep_memory(cfg, paths, env, &e, rovibe, &mut out)?;
    }
    match failed {
        Some(err) => Err(err),
        None => Ok(out),
    }
}

fn write_reports(
    conn: &Connection,
    cfg: &Config,
    paths: &Paths,
    env: &Environment,
    e: &Employee,
) -> anyhow::Result<Vec<PathBuf>> {
    let at = now();
    let before = state(&e.dir);
    let r = crate::seance::write(conn, cfg, paths, env, e, before.last_report, at);
    let s = match &r {
        Ok(_) => State {
            last_report: at,
            report_failed: 0,
            ..before
        },
        Err(_) => State {
            report_failed: at,
            ..before
        },
    };
    save_state(&e.dir, &s)?;
    let files = r?;
    if !files.is_empty() {
        crate::vaultgit::commit_if(
            cfg.memory.git,
            &crate::memory::vault(env),
            &format!("Report of {}'s day", e.profile.name),
        );
    }
    Ok(files)
}

/// The memory's part of a break.
fn keep_memory(
    cfg: &Config,
    paths: &Paths,
    env: &Environment,
    e: &Employee,
    rovibe: &Path,
    out: &mut Outcome,
) -> anyhow::Result<()> {
    let at = now();
    let p = plan(cfg, paths, env, e, rovibe, at)?;
    let mut c = Command::new(&p.program);
    c.args(&p.args).current_dir(&p.cwd);
    crate::agents::forget_identity(&mut c);
    let (ok, text) = crate::agents::run_with_timeout(c, LIMIT)?;
    if !ok {
        bail!("the coffee break failed: {}", text.trim());
    }
    out.sessions = p.sessions.len();
    out.tidy = p.tidy;
    out.summary = text.trim().to_string();
    let mut s = state(&e.dir);
    s.last_run = at;
    if p.tidy {
        s.last_tidy = at;
    }
    save_state(&e.dir, &s)?;
    crate::vaultgit::commit_if(
        cfg.memory.git,
        &crate::memory::vault(env),
        &format!("Coffee break of {}\n\n{}", e.profile.name, out.summary),
    );
    Ok(())
}

/// Starts `rovibe team pause-cafe <slug> <args>` detached (the end of a session must not wait for it).
pub fn spawn(rovibe: &Path, slug: &str, args: &[&str]) -> anyhow::Result<()> {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(rovibe);
    c.args(["team", "pause-cafe", slug, "--quiet"])
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: setsid(2) is async-signal-safe and touches no Rust state.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    c.spawn().context("starting the coffee break")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn due_plan_and_prompt() {
        let d = tempfile::tempdir().unwrap();
        let env = Environment::new("main", &d.path().to_string_lossy());
        let mut cfg = Config::default();
        cfg.ui.language = "fr".into();
        let e = team::hire(
            &env,
            &team::Hire {
                name: "Léa".into(),
                expectation: "Sois propre.".into(),
                ..team::Hire::default()
            },
            "fr",
            false,
        )
        .unwrap();
        assert!(!due(&cfg, &env, &e, now()));
        for i in 0..3 {
            std::fs::write(
                e.dir.join(format!("archives/2026-12-16-s{i}.txt")),
                "session: s\n",
            )
            .unwrap();
        }
        assert!(due(&cfg, &env, &e, now()));
        cfg.memory.coffee = false;
        assert!(!due(&cfg, &env, &e, now()));
        cfg.memory.coffee = true;
        let paths = Paths::under(&d.path().join("home"));
        let p = plan(&cfg, &paths, &env, &e, Path::new("/usr/bin/rovibe"), now()).unwrap();
        assert!(p.tidy);
        assert_eq!(p.sessions.len(), 3);
        assert_eq!(p.cwd, e.dir);
        let prompt = &p.args[1];
        assert!(prompt.contains("archives/2026-12-16-s0.txt"));
        assert!(prompt.contains("in French"));
        assert!(prompt.contains("Weekly tidy"));
        assert!(p.args.contains(&"haiku".to_string()));
        assert!(p.args.contains(&"--strict-mcp-config".to_string()));
        let settings: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(paths.state_dir.join("coffee/lea/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(settings["disableAllHooks"], true);
        assert_eq!(settings["env"]["ROVIBE_EMPLOYEE"], "lea");
        assert!(
            settings["permissions"]["deny"]
                .as_array()
                .unwrap()
                .contains(&json!("Bash"))
        );
        // After a break, nothing is pending and the tidy waits a week.
        save_state(
            &e.dir,
            &State {
                last_run: now() + 5,
                last_tidy: now(),
                ..State::default()
            },
        )
        .unwrap();
        assert!(pending(&env, &e).is_empty());
        assert!(
            !plan(&cfg, &paths, &env, &e, Path::new("/x"), now())
                .unwrap()
                .tidy
        );
        let l = lock(&e.dir).unwrap();
        assert!(lock(&e.dir).is_err());
        drop(l);
        assert!(lock(&e.dir).is_ok());
    }
}

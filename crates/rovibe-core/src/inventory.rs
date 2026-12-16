//! The reserve's inventory: assets nobody described get a name, a description, keywords, a style and
//! a mood from a small model (`[assets] describe_model`, Haiku by default) that looks at their previews
//! (images, 3D sheets) and reads what is known about them (file and folder names, the generator's
//! prompt, duration, size). Sounds are not listened to: their description comes from that text, and
//! like every guessed one it is marked `auto` until someone reads it again (the reserve's "to read
//! again" shelf, or `rovibe assets edit <id> --confirm`).
//!
//! It runs in the background after agents' sessions (with the scan of the games' folders,
//! `rovibe assets inventory`), at most every few minutes, one run at a time. The model may only read
//! the files it is given: no shell, no writing, no web, no MCP server, none of the user's hooks; its
//! answer is a JSON list that RoVibe checks and writes itself.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, bail};
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::assets::{self, Asset};
use crate::config::Config;
use crate::paths::Paths;
use crate::util::now;

/// Assets described per model call.
const BATCH: usize = 8;
/// Assets described per run, at most (the rest wait for the next one).
const PER_RUN: usize = 48;
/// An agent gets this long to describe what it made before the inventory guesses.
const GRACE_S: i64 = 10 * 60;
/// A failed guess is tried again after this long.
const RETRY_S: i64 = 7 * 86400;
/// Longest model call.
const LIMIT: Duration = Duration::from_secs(10 * 60);
/// Background runs start at most this often.
const RUN_EVERY_S: i64 = 5 * 60;
/// A lock older than this belongs to a run that died.
const LOCK_STALE_S: i64 = 3600;

/// Assets waiting for a guessed description, oldest first.
pub fn due(conn: &Connection, at: i64, limit: usize) -> anyhow::Result<Vec<Asset>> {
    let mut st = conn.prepare(
        "SELECT id FROM asset WHERE coalesce(description, '') = '' AND coalesce(verdict, '') <> 'rejected'
           AND created_at <= ?1 AND (auto_tried_at IS NULL OR auto_tried_at <= ?2)
         ORDER BY id LIMIT ?3",
    )?;
    let ids: Vec<i64> = st
        .query_map(params![at - GRACE_S, at - RETRY_S, limit as i64], |r| {
            r.get(0)
        })?
        .collect::<Result<_, _>>()?;
    ids.into_iter().map(|id| assets::get(conn, id)).collect()
}

/// The picture the model looks at for an asset: its preview, else the image itself.
fn picture(a: &Asset) -> Option<PathBuf> {
    let preview = a
        .preview_paths
        .first()
        .map(|p| crate::util::expand_tilde(p))
        .filter(|p| p.is_file());
    match a.kind.as_str() {
        "sfx" | "music" | "voice" => None,
        _ => preview.or_else(|| {
            let f = PathBuf::from(&a.file_path);
            let ext = f
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            (["png", "jpg", "jpeg", "webp"].contains(&ext.as_str()) && f.is_file()).then_some(f)
        }),
    }
}

/// The instructions of one call.
pub fn prompt(cfg: &Config, batch: &[Asset], styles: &[(String, i64)]) -> String {
    let lang = crate::coffee::language_name(&cfg.ui.language);
    let mut s = format!(
        "You are cataloguing the asset library of Roblox games, so that game-making agents find and reuse \
assets instead of generating new ones. Describe each asset below.\n\n\
For each one that lists a picture, open it with the Read tool and look at it. Sounds and music have no \
picture: describe them from their name, folders, prompt and duration only, and stay general when that is \
all you know. Never invent details you cannot see or read.\n\n\
Answer with ONLY a JSON list, no other text:\n\
[{{\"id\": 12, \"name\": \"…\", \"description\": \"…\", \"keywords\": \"…\", \"style\": \"…\", \"mood\": \"…\"}}]\n\n\
- name: 2 to 5 words, readable (\"Cannon shot with echo\").\n\
- description: one concrete sentence in {lang} on what it looks or sounds like and what it is for.\n\
- keywords: 5 to 10 comma-separated search words, in {lang} and in English.\n\
- style: the visual or sound style, as a short lowercase name with dashes. Reuse one of the styles \
already in use when it fits"
    );
    if styles.is_empty() {
        s.push_str(" (none yet).\n");
    } else {
        let list: Vec<String> = styles
            .iter()
            .take(20)
            .map(|(n, c)| format!("{n} ({c})"))
            .collect();
        s.push_str(&format!(": {}.\n", list.join(", ")));
    }
    s.push_str(
        "- mood: for sounds and music only, 1 to 3 words (\"épique, tendu\"); empty otherwise.\n\nAssets:\n",
    );
    for a in batch {
        let file = Path::new(&a.file_path);
        let folders: Vec<String> = file
            .parent()
            .into_iter()
            .flat_map(|p| p.components().rev().take(3))
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        s.push_str(&format!(
            "\n- id {}: {} file `{}` in folders `{}`",
            a.id,
            a.kind,
            file.file_name()
                .map(|n| n.to_string_lossy())
                .unwrap_or_default(),
            folders.join("/")
        ));
        if let Some(d) = a.duration_ms {
            s.push_str(&format!(", {:.1} s", d as f64 / 1000.0));
        }
        if let (Some(w), Some(h)) = (a.width, a.height) {
            s.push_str(&format!(", {w}×{h} px"));
        }
        if let Some(p) = a.polycount {
            s.push_str(&format!(", {p} triangles"));
        }
        if !a.games.is_empty() {
            s.push_str(&format!(", game {}", a.games.join(", ")));
        }
        if let Some(t) = &a.origin_tool {
            s.push_str(&format!(", made by `{t}`"));
        }
        if let Some(p) = &a.origin_prompt {
            s.push_str(&format!(", prompt: \"{}\"", p.replace('"', "'")));
        }
        if let Some(k) = &a.keywords {
            s.push_str(&format!(", keywords so far: {k}"));
        }
        if let Some(p) = picture(a) {
            s.push_str(&format!(", picture: {}", p.display()));
        }
    }
    s.push('\n');
    s
}

/// The `claude -p` call of one batch: read-only, on the given files only.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Call {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

pub fn call(cfg: &Config, paths: &Paths, batch: &[Asset], prompt: String) -> anyhow::Result<Call> {
    let dir = paths.state_dir.join("inventory");
    std::fs::create_dir_all(&dir)?;
    let dirs: BTreeSet<PathBuf> = batch
        .iter()
        .filter_map(picture)
        .filter_map(|p| p.parent().map(Path::to_path_buf))
        .collect();
    let settings = json!({
        "autoMemoryEnabled": false,
        "disableAllHooks": true,
        "permissions": {
            "allow": ["Read"],
            "deny": ["Bash", "Edit", "Write", "NotebookEdit", "WebFetch", "WebSearch", "Agent", "Task"],
            "additionalDirectories": dirs,
        },
    });
    let settings_file = dir.join("settings.json");
    crate::util::write_atomic(
        &settings_file,
        serde_json::to_string_pretty(&settings)?.as_bytes(),
    )?;
    let mcp_file = dir.join("mcp.json");
    crate::util::write_atomic(&mcp_file, br#"{"mcpServers":{}}"#)?;
    Ok(Call {
        program: crate::agents::claude_bin(),
        args: vec![
            "-p".into(),
            prompt,
            "--model".into(),
            cfg.assets.describe_model.clone(),
            "--settings".into(),
            settings_file.to_string_lossy().into_owned(),
            "--strict-mcp-config".into(),
            "--mcp-config".into(),
            mcp_file.to_string_lossy().into_owned(),
            "--allowedTools".into(),
            "Read".into(),
        ],
        cwd: dir,
    })
}

/// The JSON list in a model's answer (it may wrap it in a code fence or a sentence).
pub fn parse(answer: &str) -> anyhow::Result<Vec<Value>> {
    let start = answer.find('[').context("no JSON list in the answer")?;
    let end = answer.rfind(']').context("no JSON list in the answer")?;
    if end < start {
        bail!("no JSON list in the answer");
    }
    let v: Vec<Value> =
        serde_json::from_str(&answer[start..=end]).context("the answer's list is not JSON")?;
    Ok(v)
}

fn field(v: &Value, k: &str, max: usize) -> Option<String> {
    let s = v.get(k)?.as_str()?.trim();
    (!s.is_empty()).then(|| s.chars().take(max).collect())
}

/// Writes the guesses of one answer. Returns the ids described. Only assets still without a description
/// are touched (an agent may have written one meanwhile); names are replaced only when they were made
/// from the file name; keywords are added to those already there.
pub fn apply(
    conn: &Connection,
    batch: &[Asset],
    items: &[Value],
    at: i64,
) -> anyhow::Result<Vec<i64>> {
    let mut done = vec![];
    for it in items {
        let Some(id) = it.get("id").and_then(Value::as_i64) else {
            continue;
        };
        let Some(before) = batch.iter().find(|a| a.id == id) else {
            continue;
        };
        let Some(now_a) = assets::find(conn, id)? else {
            continue;
        };
        if now_a
            .description
            .as_deref()
            .is_some_and(|d| !d.trim().is_empty())
        {
            continue;
        }
        let Some(description) = field(it, "description", 400) else {
            continue;
        };
        let stem = Path::new(&before.file_path)
            .file_stem()
            .map(|s| assets::humanize(&s.to_string_lossy()))
            .unwrap_or_default();
        let name = match field(it, "name", 60) {
            Some(n) if now_a.name == stem => n,
            _ => now_a.name.clone(),
        };
        let mut kw: Vec<String> = vec![];
        for part in [now_a.keywords.clone(), field(it, "keywords", 300)]
            .into_iter()
            .flatten()
        {
            for w in part.split(',').map(str::trim).filter(|w| !w.is_empty()) {
                if !kw.iter().any(|k| k.eq_ignore_ascii_case(w)) {
                    kw.push(w.to_string());
                }
            }
        }
        let style = now_a
            .style
            .clone()
            .or_else(|| field(it, "style", 40).map(|s| assets::norm_style(&s)));
        let sound = matches!(now_a.kind.as_str(), "sfx" | "music" | "voice");
        let mood = now_a
            .mood
            .clone()
            .or_else(|| sound.then(|| field(it, "mood", 60)).flatten());
        conn.execute(
            "UPDATE asset SET name = ?2, description = ?3, keywords = ?4, style = ?5, mood = ?6,
               described_by = 'auto', auto_tried_at = ?7, updated_at = ?7 WHERE id = ?1",
            params![
                id,
                name,
                description,
                (!kw.is_empty()).then(|| kw.join(", ")),
                style,
                mood,
                at
            ],
        )?;
        assets::write_card(&assets::get(conn, id)?);
        done.push(id);
    }
    // Those the model skipped are tried again later, not at every run.
    for a in batch {
        conn.execute(
            "UPDATE asset SET auto_tried_at = ?2 WHERE id = ?1 AND auto_tried_at IS NOT ?2",
            params![a.id, at],
        )?;
    }
    Ok(done)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub described: Vec<i64>,
    pub failed: Vec<String>,
    /// Still waiting after this run.
    pub pending: usize,
}

/// Describes the assets waiting, batch by batch (and waits for it).
pub fn describe_due(conn: &Connection, cfg: &Config, paths: &Paths) -> anyhow::Result<Report> {
    let at = now();
    let todo = due(conn, at, PER_RUN)?;
    let mut rep = Report::default();
    if todo.is_empty() {
        return Ok(rep);
    }
    let styles = assets::styles(conn, None)?;
    for batch in todo.chunks(BATCH) {
        let c = call(cfg, paths, batch, prompt(cfg, batch, &styles))?;
        let mut cmd = Command::new(&c.program);
        cmd.args(&c.args).current_dir(&c.cwd);
        // RoVibe's identity never travels in the process environment (agents.rs, Launch::command).
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().starts_with("ROVIBE_") {
                cmd.env_remove(&k);
            }
        }
        let (ok, out) = crate::agents::run_with_timeout(cmd, LIMIT)?;
        let items = if ok {
            parse(&out)
        } else {
            Err(anyhow::anyhow!("{}", out.trim()))
        };
        match items {
            Ok(items) => rep.described.extend(apply(conn, batch, &items, at)?),
            Err(e) => {
                rep.failed.push(format!("{e:#}"));
                apply(conn, batch, &[], at)?;
                // A model that cannot run (no login, no network) fails every batch the same way.
                if !ok {
                    break;
                }
            }
        }
    }
    rep.pending = due(conn, now() + RETRY_S, usize::MAX)?.len();
    if !rep.described.is_empty() {
        crate::journal::log(
            conn,
            "rovibe",
            None,
            "assets.inventory",
            &json!({"described": rep.described.len(), "failed": rep.failed.len()}),
        )?;
    }
    Ok(rep)
}

// ---------------------------------------------------------------------------------------------
// Background runs.

fn dir(paths: &Paths) -> PathBuf {
    paths.state_dir.join("inventory")
}

/// Holds the inventory's lock for one run.
pub struct Lock(PathBuf);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn lock(paths: &Paths) -> anyhow::Result<Lock> {
    let d = dir(paths);
    std::fs::create_dir_all(&d)?;
    let f = d.join("run.lock");
    if f.exists() && now() - crate::team::mtime_s(&f) > LOCK_STALE_S {
        let _ = std::fs::remove_file(&f);
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&f)
        .context("an inventory is already running")?;
    std::fs::write(&f, std::process::id().to_string())?;
    Ok(Lock(f))
}

/// Starts `rovibe assets inventory` detached (scan of `game`'s folders, descriptions, vectors) when
/// it is on and the last one started more than a few minutes ago.
pub fn spawn_if_due(cfg: &Config, rovibe: &Path, game: Option<&str>) {
    if !cfg.assets.scan && !cfg.assets.auto_describe {
        return;
    }
    let paths = Paths::from_env();
    let last = dir(&paths).join("last");
    if last.exists() && now() - crate::team::mtime_s(&last) < RUN_EVERY_S {
        return;
    }
    let _ = std::fs::create_dir_all(dir(&paths));
    let _ = std::fs::write(&last, now().to_string());
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(rovibe);
    c.args(["assets", "inventory", "--quiet"]);
    if let Some(g) = game {
        c.args(["--game", g]);
    }
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    // SAFETY: setsid(2) is async-signal-safe and touches no Rust state.
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let _ = c.spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::NewAsset;
    use crate::config::Environment;
    use crate::previews::testdata;

    #[test]
    fn guesses_are_written_once_and_marked() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.add_environment(Environment::new("main", dir.path().to_str().unwrap()))
            .unwrap();
        let conn = crate::db::open_in_memory().unwrap();
        let wav = dir.path().join("boom_01.wav");
        testdata::wav(&wav, 500);
        let png = dir.path().join("crate.png");
        testdata::png(&png, 32, 32, 1);
        let t0 = 1_000_000;
        let a = assets::import(&conn, &cfg, &wav, &NewAsset::default(), t0)
            .unwrap()
            .asset()
            .clone();
        let b = assets::import(
            &conn,
            &cfg,
            &png,
            &NewAsset {
                description: Some("A wooden crate".into()),
                ..Default::default()
            },
            t0,
        )
        .unwrap()
        .asset()
        .clone();
        // Too fresh: the agent that made it may still describe it.
        assert!(due(&conn, t0 + 60, 10).unwrap().is_empty());
        let todo = due(&conn, t0 + GRACE_S, 10).unwrap();
        assert_eq!(todo.iter().map(|x| x.id).collect::<Vec<_>>(), vec![a.id]);
        let p = prompt(&cfg, &todo, &[("cartoon-pirate".into(), 3)]);
        assert!(p.contains(&format!("id {}", a.id)) && p.contains("cartoon-pirate (3)"));
        let answer = format!(
            "Here you go:\n```json\n[{{\"id\": {}, \"name\": \"Cannon boom\", \"description\": \"A short dull explosion.\", \
\"keywords\": \"explosion, canon\", \"style\": \"Cartoon Pirate\", \"mood\": \"tendu\"}}, {{\"id\": {}, \"description\": \"x\"}}]\n```",
            a.id, b.id
        );
        let items = parse(&answer).unwrap();
        let done = apply(&conn, &todo, &items, t0 + GRACE_S).unwrap();
        assert_eq!(done, vec![a.id]);
        let a2 = assets::get(&conn, a.id).unwrap();
        assert_eq!(a2.name, "Cannon boom");
        assert_eq!(a2.described_by.as_deref(), Some("auto"));
        assert_eq!(a2.style.as_deref(), Some("cartoon-pirate"));
        assert_eq!(a2.mood.as_deref(), Some("tendu"));
        // Never twice, and never over what someone wrote.
        assert!(due(&conn, t0 + GRACE_S * 2, 10).unwrap().is_empty());
        assert_eq!(
            assets::get(&conn, b.id).unwrap().description.as_deref(),
            Some("A wooden crate")
        );
        // The model may only read the files it is given.
        let paths = Paths::under(dir.path());
        let c = call(&cfg, &paths, &todo, p).unwrap();
        assert!(c.args.contains(&"haiku".to_string()));
        assert!(c.args.contains(&"--strict-mcp-config".to_string()));
        let s: Value =
            serde_json::from_str(&std::fs::read_to_string(c.cwd.join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(s["permissions"]["allow"], json!(["Read"]));
        assert!(
            s["permissions"]["deny"]
                .as_array()
                .unwrap()
                .contains(&json!("Bash"))
        );
    }
}

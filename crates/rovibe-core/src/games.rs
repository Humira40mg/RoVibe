//! Game registry (plan feature 1). Everything else hangs off a game.

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{Context, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;

use crate::cloud::Owner;
use crate::config::{Config, Environment, FOLDER_KEYS};
use crate::util::{now, slugify};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Game {
    pub id: i64,
    pub slug: String,
    pub name: String,
    pub environment: String,
    /// Name of the game's folder inside the environment (`{game}` in folder templates).
    pub folder_name: String,
    /// Per-game folder overrides (absolute paths), keyed like `Folders`.
    pub folder_overrides: BTreeMap<String, String>,
    pub repo_path: Option<String>,
    pub universe_id: Option<i64>,
    pub place_id: Option<i64>,
    pub world_path: Option<String>,
    pub notes: Option<String>,
    /// `luau` or `roblox-ts`; `None` until chosen (plan §6.5).
    pub language: Option<String>,
    /// Chosen colour (`#rrggbb`); `None`: automatic (see `Game::color`).
    pub color: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// When it was archived (`archive`): hidden from the window's list until brought back.
    pub archived_at: Option<i64>,
    /// Who owns it on Roblox, once read (`ownership::of`): its assets are uploaded in that name.
    pub owner: Option<Owner>,
}

/// What `game add` accepts. Only `name` is required when the config has a default environment.
#[derive(Debug, Clone, Default)]
pub struct NewGame {
    pub name: String,
    pub slug: Option<String>,
    pub environment: Option<String>,
    /// Existing folder to adopt as the game folder. Inside the environment root it becomes the
    /// `{game}` name; elsewhere it is stored as an absolute `game` override.
    pub folder: Option<PathBuf>,
    pub repo_path: Option<String>,
    pub universe_id: Option<i64>,
    pub place_id: Option<i64>,
    pub world_path: Option<String>,
    pub notes: Option<String>,
}

/// Partial update for `game edit`. `Some(None)` clears a field.
#[derive(Debug, Clone, Default)]
pub struct GameEdit {
    pub name: Option<String>,
    pub repo_path: Option<Option<String>>,
    pub universe_id: Option<Option<i64>>,
    pub place_id: Option<Option<i64>>,
    pub world_path: Option<Option<String>>,
    pub notes: Option<Option<String>>,
    pub folder_overrides: Vec<(String, Option<String>)>,
    /// `Some(None)`: back to the automatic colour.
    pub color: Option<Option<String>>,
}

/// Colours given to games that have none chosen: distinct hues that read on a dark background.
pub const GAME_COLORS: [&str; 10] = [
    "#3584e4", "#e66100", "#2ec27e", "#c061cb", "#f5c211", "#e01b24", "#1ab0c7", "#a5794a",
    "#8ff0a4", "#ff7eb6",
];

impl Game {
    /// Its colour: the chosen one, else the palette's, in the order games were added (the first ten
    /// games all differ, and a game keeps its colour when others are removed).
    pub fn color(&self) -> String {
        self.color.clone().unwrap_or_else(|| auto_color(self.id))
    }
}

pub fn auto_color(game_id: i64) -> String {
    GAME_COLORS[(game_id - 1).rem_euclid(GAME_COLORS.len() as i64) as usize].to_string()
}

/// `#rgb` or `#rrggbb` (any case) as `#rrggbb`.
pub fn parse_color(s: &str) -> anyhow::Result<String> {
    let h = s.trim().trim_start_matches('#').to_ascii_lowercase();
    let full = match h.len() {
        3 => h.chars().flat_map(|c| [c, c]).collect(),
        6 => h,
        _ => bail!("« {s} » is not a colour: use #rrggbb"),
    };
    if !full.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("« {s} » is not a colour: use #rrggbb");
    }
    Ok(format!("#{full}"))
}

const COLS: &str = "id, slug, name, environment, folder_name, folders, repo_path, universe_id, place_id, \
                    world_path, notes, created_at, updated_at, language, color, archived_at, owner_type, owner_id";

fn from_row(r: &Row) -> rusqlite::Result<Game> {
    let folders: Option<String> = r.get(5)?;
    Ok(Game {
        id: r.get(0)?,
        slug: r.get(1)?,
        name: r.get(2)?,
        environment: r.get(3)?,
        folder_name: r.get(4)?,
        folder_overrides: folders
            .and_then(|f| serde_json::from_str(&f).ok())
            .unwrap_or_default(),
        repo_path: r.get(6)?,
        universe_id: r.get(7)?,
        place_id: r.get(8)?,
        world_path: r.get(9)?,
        notes: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
        language: r.get(13)?,
        color: r.get(14)?,
        archived_at: r.get(15)?,
        owner: match (r.get::<_, Option<String>>(16)?.as_deref(), r.get(17)?) {
            (Some("group"), Some(id)) => Some(Owner::Group(id)),
            (Some("user"), Some(id)) => Some(Owner::User(id)),
            _ => None,
        },
    })
}

fn overrides_json(o: &BTreeMap<String, String>) -> Option<String> {
    if o.is_empty() {
        None
    } else {
        serde_json::to_string(o).ok()
    }
}

pub fn add(conn: &Connection, cfg: &Config, new: NewGame) -> anyhow::Result<Game> {
    let name = new.name.trim().to_string();
    if name.is_empty() {
        bail!("a game needs a name");
    }
    let env = match &new.environment {
        Some(e) => cfg.environment(e).with_context(|| format!("unknown environment « {e} »"))?,
        None => cfg.default_environment().context(
            "no environment given and no default one: create one with `rovibe env add <name> <root>` or pass --env",
        )?,
    };
    let slug = match &new.slug {
        Some(s) => slugify(s),
        None => slugify(&name),
    };
    if slug.is_empty() {
        bail!("cannot derive an identifier from « {name} »: pass --slug");
    }
    if find(conn, &slug)?.is_some() {
        bail!("a game with identifier « {slug} » already exists");
    }

    let mut overrides = BTreeMap::new();
    let folder_name = match &new.folder {
        Some(folder) => adopt_folder(env, folder, &mut overrides)?,
        None => name.clone(),
    };
    for (label, v) in [("universe id", new.universe_id), ("place id", new.place_id)] {
        if let Some(v) = v {
            if v <= 0 {
                bail!("{label} must be a positive number");
            }
        }
    }

    let t = now();
    conn.execute(
        "INSERT INTO game (slug, name, environment, folder_name, folders, repo_path, universe_id, place_id,
                           world_path, notes, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
        params![
            slug,
            name,
            env.name,
            folder_name,
            overrides_json(&overrides),
            new.repo_path,
            new.universe_id,
            new.place_id,
            new.world_path,
            new.notes,
            t
        ],
    )?;
    crate::journal::log(
        conn,
        "user",
        Some(conn.last_insert_rowid()),
        "game.add",
        &serde_json::json!({ "slug": slug }),
    )?;
    get(conn, &slug)
}

/// Turns an existing folder into a `{game}` name (inside the root) or an absolute override.
fn adopt_folder(
    env: &Environment,
    folder: &std::path::Path,
    overrides: &mut BTreeMap<String, String>,
) -> anyhow::Result<String> {
    let folder = std::fs::canonicalize(folder)
        .with_context(|| format!("folder {} not found", folder.display()))?;
    if !folder.is_dir() {
        bail!("{} is not a folder", folder.display());
    }
    let name = folder
        .file_name()
        .and_then(|n| n.to_str())
        .context("the folder has no usable name")?
        .to_string();
    let root = std::fs::canonicalize(env.root_path()).unwrap_or_else(|_| env.root_path());
    let expected = env.resolve(&env.folders.game, &name);
    let expected = std::fs::canonicalize(&expected).unwrap_or(expected);
    if expected != folder || !folder.starts_with(&root) {
        overrides.insert("game".into(), folder.display().to_string());
    }
    Ok(name)
}

pub fn list(conn: &Connection, environment: Option<&str>) -> anyhow::Result<Vec<Game>> {
    let mut out = vec![];
    let sql = format!(
        "SELECT {COLS} FROM game WHERE (?1 IS NULL OR environment = ?1) ORDER BY name COLLATE NOCASE"
    );
    let mut st = conn.prepare(&sql)?;
    for g in st.query_map(params![environment], from_row)? {
        out.push(g?);
    }
    Ok(out)
}

/// The games not archived: what the window lists and what background work (live stats, modules)
/// looks after.
pub fn list_active(conn: &Connection, environment: Option<&str>) -> anyhow::Result<Vec<Game>> {
    Ok(list(conn, environment)?
        .into_iter()
        .filter(|g| !g.is_archived())
        .collect())
}

/// Finds a game by slug, numeric id or exact name (case-insensitive).
pub fn find(conn: &Connection, key: &str) -> anyhow::Result<Option<Game>> {
    let sql = format!(
        "SELECT {COLS} FROM game WHERE slug = ?1 OR CAST(id AS TEXT) = ?1 OR name = ?1 COLLATE NOCASE
         ORDER BY slug = ?1 DESC LIMIT 1"
    );
    Ok(conn.query_row(&sql, params![key], from_row).optional()?)
}

pub fn get(conn: &Connection, key: &str) -> anyhow::Result<Game> {
    find(conn, key)?.with_context(|| format!("no game « {key} » (see `rovibe game list`)"))
}

pub fn edit(conn: &Connection, key: &str, e: GameEdit) -> anyhow::Result<Game> {
    let mut g = get(conn, key)?;
    let ids = (g.universe_id, g.place_id);
    if let Some(n) = e.name {
        let n = n.trim().to_string();
        if n.is_empty() {
            bail!("a game needs a name");
        }
        g.name = n;
    }
    if let Some(v) = e.repo_path {
        g.repo_path = v;
    }
    if let Some(v) = e.universe_id {
        g.universe_id = v;
    }
    if let Some(v) = e.place_id {
        g.place_id = v;
    }
    if let Some(v) = e.world_path {
        g.world_path = v;
    }
    if let Some(v) = e.notes {
        g.notes = v;
    }
    if let Some(c) = e.color {
        g.color = c.map(|c| parse_color(&c)).transpose()?;
    }
    for (k, v) in e.folder_overrides {
        if !FOLDER_KEYS.contains(&k.as_str())
            || crate::config::SHARED_FOLDER_KEYS.contains(&k.as_str())
        {
            bail!(
                "unknown game folder « {k} » (expected one of: game, code, worlds, backups, captures, exports)"
            );
        }
        match v {
            Some(p) => g.folder_overrides.insert(k, p),
            None => g.folder_overrides.remove(&k),
        };
    }
    conn.execute(
        "UPDATE game SET name=?2, repo_path=?3, universe_id=?4, place_id=?5, world_path=?6, notes=?7, folders=?8,
                         updated_at=?9, color=?10 WHERE id=?1",
        params![
            g.id,
            g.name,
            g.repo_path,
            g.universe_id,
            g.place_id,
            g.world_path,
            g.notes,
            overrides_json(&g.folder_overrides),
            now(),
            g.color
        ],
    )?;
    // Another experience: another owner, maybe.
    if ids != (g.universe_id, g.place_id) {
        conn.execute(
            "UPDATE game SET owner_type = NULL, owner_id = NULL, owner_at = NULL WHERE id = ?1",
            [g.id],
        )?;
    }
    crate::journal::log(
        conn,
        "user",
        Some(g.id),
        "game.edit",
        &serde_json::json!({ "slug": g.slug }),
    )?;
    get(conn, &g.slug)
}

pub const LANGUAGES: [&str; 2] = ["luau", "roblox-ts"];

/// Sets the language of a game's code (`luau` or `roblox-ts`).
pub fn set_language(conn: &Connection, key: &str, language: &str) -> anyhow::Result<Game> {
    let g = get(conn, key)?;
    if !LANGUAGES.contains(&language) {
        bail!("unknown language « {language} » (luau or roblox-ts)");
    }
    conn.execute(
        "UPDATE game SET language = ?2, updated_at = ?3 WHERE id = ?1",
        params![g.id, language, now()],
    )?;
    crate::journal::log(
        conn,
        "user",
        Some(g.id),
        "game.language",
        &serde_json::json!({ "language": language }),
    )?;
    get(conn, &g.slug)
}

impl Game {
    pub fn is_archived(&self) -> bool {
        self.archived_at.is_some()
    }
}

/// Archives a game (`on`) or brings it back. Nothing is deleted: folders, memory, team and agents'
/// conversations stay; the window lists it under "Archived games".
pub fn set_archived(conn: &Connection, key: &str, on: bool) -> anyhow::Result<Game> {
    let g = get(conn, key)?;
    if g.is_archived() == on {
        return Ok(g);
    }
    conn.execute(
        "UPDATE game SET archived_at = ?2 WHERE id = ?1",
        params![g.id, on.then(now)],
    )?;
    crate::journal::log(
        conn,
        "user",
        None,
        if on { "game.archive" } else { "game.unarchive" },
        &serde_json::json!({ "slug": g.slug }),
    )?;
    get(conn, &g.slug)
}

pub fn remove(conn: &Connection, key: &str) -> anyhow::Result<Game> {
    let g = get(conn, key)?;
    conn.execute("DELETE FROM game WHERE id = ?1", params![g.id])?;
    crate::journal::log(
        conn,
        "user",
        None,
        "game.remove",
        &serde_json::json!({ "slug": g.slug }),
    )?;
    Ok(g)
}

/// Resolved folders of a game: environment templates, then per-game overrides.
/// The `code` folder is the repo path when one is set.
pub fn folders(cfg: &Config, g: &Game) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    let env = cfg.environment(&g.environment);
    for key in FOLDER_KEYS {
        if crate::config::SHARED_FOLDER_KEYS.contains(&key) {
            continue;
        }
        let p = if let Some(o) = g.folder_overrides.get(key) {
            Some(crate::util::expand_tilde(o))
        } else if key == "code" && g.repo_path.is_some() {
            g.repo_path.as_deref().map(crate::util::expand_tilde)
        } else if key != "game" && g.folder_overrides.contains_key("game") {
            // Game folder lives outside the root: keep the template's sub-path under it.
            env.and_then(|e| {
                let t = e.folders.get(key)?;
                let base = crate::util::expand_tilde(&g.folder_overrides["game"]);
                Some(match t.strip_prefix("{game}/") {
                    Some(rest) => base.join(rest),
                    None => e.resolve(t, &g.folder_name),
                })
            })
        } else {
            env.and_then(|e| e.folder(key, &g.folder_name))
        };
        if let Some(p) = p {
            out.insert(key.to_string(), p);
        }
    }
    if let Some(e) = env {
        out.insert("library".into(), e.resolve(&e.folders.library, ""));
        out.insert("memory".into(), e.memory_root());
    }
    out
}

/// The game's world file: `world_path` when set, else `<worlds>/world.rbxl`.
pub fn world_file(cfg: &Config, g: &Game) -> Option<PathBuf> {
    if let Some(p) = &g.world_path {
        return Some(crate::util::expand_tilde(p));
    }
    folders(cfg, g).get("worlds").map(|w| w.join("world.rbxl"))
}

#[cfg(test)]
mod tests {

    #[test]
    fn colours() {
        assert_eq!(parse_color("#E61").unwrap(), "#ee6611");
        assert_eq!(parse_color("3584e4").unwrap(), "#3584e4");
        assert!(parse_color("#zz0000").is_err() && parse_color("red").is_err());
        assert_eq!(auto_color(1), GAME_COLORS[0]);
        assert_eq!(auto_color(11), GAME_COLORS[0]);
        assert_ne!(auto_color(1), auto_color(2));
    }
    use super::*;
    use crate::config::Environment;

    fn setup() -> (Connection, Config, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.add_environment(Environment::new("roblox", dir.path().to_str().unwrap()))
            .unwrap();
        (crate::db::open_in_memory().unwrap(), cfg, dir)
    }

    #[test]
    fn archived_games_leave_the_list_and_come_back() {
        let (c, cfg, _d) = setup();
        for name in ["Boat", "Obby"] {
            add(
                &c,
                &cfg,
                NewGame {
                    name: name.into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let g = set_archived(&c, "obby", true).unwrap();
        assert!(g.is_archived());
        let active: Vec<_> = list_active(&c, None)
            .unwrap()
            .into_iter()
            .map(|g| g.slug)
            .collect();
        assert_eq!(active, vec!["boat"]);
        assert_eq!(list(&c, None).unwrap().len(), 2, "archived, not removed");
        assert!(!set_archived(&c, "obby", false).unwrap().is_archived());
        assert_eq!(list_active(&c, None).unwrap().len(), 2);
    }

    #[test]
    fn add_list_show_edit_remove() {
        let (c, cfg, _d) = setup();
        let g = add(
            &c,
            &cfg,
            NewGame {
                name: "Boat Game".into(),
                universe_id: Some(42),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(g.slug, "boat-game");
        assert_eq!(g.environment, "roblox");
        assert!(
            add(
                &c,
                &cfg,
                NewGame {
                    name: "Boat game".into(),
                    ..Default::default()
                }
            )
            .is_err(),
            "duplicate slug"
        );
        add(
            &c,
            &cfg,
            NewGame {
                name: "Another".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(list(&c, None).unwrap().len(), 2);
        assert_eq!(list(&c, Some("other")).unwrap().len(), 0);
        assert_eq!(get(&c, "Boat Game").unwrap().id, g.id);
        assert_eq!(get(&c, &g.id.to_string()).unwrap().slug, "boat-game");

        let e = edit(
            &c,
            "boat-game",
            GameEdit {
                place_id: Some(Some(7)),
                universe_id: Some(None),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(e.place_id, Some(7));
        assert_eq!(e.universe_id, None);
        remove(&c, "boat-game").unwrap();
        assert!(find(&c, "boat-game").unwrap().is_none());
        let n: i64 = c
            .query_row("SELECT count(*) FROM journal", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 4); // 2 adds, 1 edit, 1 remove
    }

    #[test]
    fn adopt_existing_folder() {
        let (c, cfg, d) = setup();
        let inside = d.path().join("Survive The Night !");
        std::fs::create_dir(&inside).unwrap();
        let g = add(
            &c,
            &cfg,
            NewGame {
                name: "Survive The Night !".into(),
                folder: Some(inside.clone()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(g.folder_name, "Survive The Night !");
        assert!(g.folder_overrides.is_empty());
        let f = folders(&cfg, &g);
        assert_eq!(f["worlds"], d.path().join("Survive The Night !/worlds"));

        let outside = tempfile::tempdir().unwrap();
        let g2 = add(
            &c,
            &cfg,
            NewGame {
                name: "Ext".into(),
                folder: Some(outside.path().into()),
                ..Default::default()
            },
        )
        .unwrap();
        let f2 = folders(&cfg, &g2);
        let canon = std::fs::canonicalize(outside.path()).unwrap();
        assert_eq!(f2["game"], canon);
        assert_eq!(f2["worlds"], canon.join("worlds"));
        assert_eq!(f2["library"], d.path().join("_library"));
    }

    #[test]
    fn needs_an_environment() {
        let c = crate::db::open_in_memory().unwrap();
        let err = add(
            &c,
            &Config::default(),
            NewGame {
                name: "X".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.to_string().contains("rovibe env add"));
    }
}

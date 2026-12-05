//! Asset library (plan §6.3): SHA-256 dedup, readable file names, metadata and previews, FTS5 search,
//! links to games, Roblox upload ids, and the override tickets of the anti-regeneration barrier.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::config::{ASSET_KINDS, Config, Environment};
use crate::games::{self, Game};
use crate::previews;
use crate::util::{display_path, slugify, words};

pub const AUDIO_EXT: [&str; 4] = ["wav", "ogg", "mp3", "flac"];
pub const IMAGE_EXT: [&str; 7] = ["png", "jpg", "jpeg", "webp", "bmp", "tga", "svg"];
pub const MODEL_EXT: [&str; 9] = [
    "fbx", "obj", "glb", "gltf", "stl", "dae", "blend", "rbxm", "rbxmx",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Audio,
    Image,
    Model,
}

pub fn classify(path: &Path) -> Option<Class> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    if AUDIO_EXT.contains(&ext.as_str()) {
        Some(Class::Audio)
    } else if IMAGE_EXT.contains(&ext.as_str()) {
        Some(Class::Image)
    } else if MODEL_EXT.contains(&ext.as_str()) {
        Some(Class::Model)
    } else {
        None
    }
}

/// Words of folder names that tell the kind of an asset.
const HINTS: [(&[&str], &str); 7] = [
    (
        &[
            "music", "musics", "musique", "musiques", "song", "songs", "ost", "bgm",
        ],
        "music",
    ),
    (
        &[
            "voice",
            "voices",
            "voix",
            "vo",
            "dialog",
            "dialogue",
            "dialogues",
            "narration",
        ],
        "voice",
    ),
    (
        &[
            "sfx",
            "sound",
            "sounds",
            "fx",
            "bruitages",
            "ambience",
            "ambiance",
        ],
        "sfx",
    ),
    (
        &[
            "texture",
            "textures",
            "skybox",
            "sky",
            "material",
            "materials",
            "ground",
            "terrain",
            "decals",
        ],
        "texture",
    ),
    (&["anim", "anims", "animation", "animations"], "animation"),
    (&["vfx", "particle", "particles"], "vfx"),
    (
        &[
            "icon",
            "icons",
            "icones",
            "thumbnail",
            "thumbnails",
            "images",
            "ui",
            "gui",
            "badges",
        ],
        "image",
    ),
];

/// Guesses the kind from the file type, the folder names around it and the duration.
pub fn guess_kind(path: &Path, class: Class, duration_ms: Option<i64>) -> &'static str {
    let folder_words: Vec<String> = path
        .parent()
        .into_iter()
        .flat_map(|p| p.components().rev().take(3))
        .flat_map(|c| words(&c.as_os_str().to_string_lossy()))
        .collect();
    let hinted = |allowed: &[&str]| {
        folder_words.iter().find_map(|w| {
            HINTS
                .iter()
                .find(|(ws, k)| allowed.contains(k) && ws.contains(&w.as_str()))
                .map(|(_, k)| *k)
        })
    };
    match class {
        Class::Audio => hinted(&["music", "voice", "sfx"]).unwrap_or(
            if duration_ms.is_some_and(|d| d >= 60_000) {
                "music"
            } else {
                "sfx"
            },
        ),
        Class::Image => hinted(&["texture", "image", "vfx"]).unwrap_or("image"),
        Class::Model => hinted(&["animation"]).unwrap_or("model"),
    }
}

/// `cannon_fire-02` / `CannonFire` → `Cannon fire 02`.
pub fn humanize(stem: &str) -> String {
    let mut spaced = String::new();
    let mut prev_lower = false;
    for c in stem.chars() {
        if c == '_' || c == '-' || c == '.' {
            spaced.push(' ');
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower {
            spaced.push(' ');
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        spaced.extend(c.to_lowercase());
    }
    let s = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut cs = s.chars();
    match cs.next() {
        Some(f) => f.to_uppercase().chain(cs).collect(),
        None => String::new(),
    }
}

pub fn sha256_file(path: &Path) -> anyhow::Result<String> {
    let mut f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Root of an environment's library, e.g. `<root>/_library`.
pub fn library_root(env: &Environment) -> PathBuf {
    env.resolve(&env.folders.library, "")
}

pub fn preview_file(env: &Environment, sha: &str, suffix: &str) -> PathBuf {
    library_root(env)
        .join(".previews")
        .join(&sha[..2.min(sha.len())])
        .join(format!("{sha}{suffix}.png"))
}

// ------------------------------------------------------------------ records

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Upload {
    pub roblox_asset_id: i64,
    pub game: Option<String>,
    pub universe_id: Option<i64>,
    pub permission: String,
    pub uploaded_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Asset {
    pub id: i64,
    pub kind: String,
    pub name: String,
    pub description: Option<String>,
    pub keywords: Option<String>,
    pub style: Option<String>,
    pub environment: String,
    pub file_path: String,
    /// `false` when the file is indexed where it is instead of copied into the library.
    pub stored: bool,
    pub sha256: String,
    pub original_path: Option<String>,
    pub preview_paths: Vec<String>,
    pub duration_ms: Option<i64>,
    pub polycount: Option<i64>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub recipe: Option<Value>,
    pub license: Option<String>,
    pub origin_tool: Option<String>,
    pub origin_prompt: Option<String>,
    pub origin_seed: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    pub games: Vec<String>,
    pub uploads: Vec<Upload>,
}

const COLS: &str = "a.id, a.kind, a.name, a.description, a.keywords, a.style, a.environment, a.file_path, \
    a.stored, a.sha256, a.original_path, a.preview_paths, a.duration_ms, a.polycount, a.width, a.height, \
    a.recipe, a.license, a.origin_tool, a.origin_prompt, a.origin_seed, a.created_at, a.updated_at";

fn from_row(r: &Row) -> rusqlite::Result<Asset> {
    let previews: Option<String> = r.get(11)?;
    let recipe: Option<String> = r.get(16)?;
    Ok(Asset {
        id: r.get(0)?,
        kind: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        keywords: r.get(4)?,
        style: r.get(5)?,
        environment: r.get(6)?,
        file_path: r.get(7)?,
        stored: r.get::<_, i64>(8)? != 0,
        sha256: r.get(9)?,
        original_path: r.get(10)?,
        preview_paths: previews
            .and_then(|p| serde_json::from_str(&p).ok())
            .unwrap_or_default(),
        duration_ms: r.get(12)?,
        polycount: r.get(13)?,
        width: r.get(14)?,
        height: r.get(15)?,
        recipe: recipe.and_then(|r| serde_json::from_str(&r).ok()),
        license: r.get(17)?,
        origin_tool: r.get(18)?,
        origin_prompt: r.get(19)?,
        origin_seed: r.get(20)?,
        created_at: r.get(21)?,
        updated_at: r.get(22)?,
        games: vec![],
        uploads: vec![],
    })
}

fn fill_links(conn: &Connection, a: &mut Asset) -> anyhow::Result<()> {
    let mut st = conn.prepare(
        "SELECT g.slug FROM asset_game ag JOIN game g ON g.id = ag.game_id WHERE ag.asset_id = ?1 ORDER BY g.slug",
    )?;
    a.games = st
        .query_map([a.id], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let mut st = conn.prepare(
        "SELECT u.roblox_asset_id, g.slug, u.universe_id, u.permission, u.uploaded_at
         FROM asset_upload u LEFT JOIN game g ON g.id = u.game_id WHERE u.asset_id = ?1 ORDER BY u.id",
    )?;
    a.uploads = st
        .query_map([a.id], |r| {
            Ok(Upload {
                roblox_asset_id: r.get(0)?,
                game: r.get(1)?,
                universe_id: r.get(2)?,
                permission: r.get(3)?,
                uploaded_at: r.get(4)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(())
}

pub fn find(conn: &Connection, id: i64) -> anyhow::Result<Option<Asset>> {
    let a = conn
        .query_row(
            &format!("SELECT {COLS} FROM asset a WHERE a.id = ?1"),
            [id],
            from_row,
        )
        .optional()?;
    match a {
        Some(mut a) => {
            fill_links(conn, &mut a)?;
            Ok(Some(a))
        }
        None => Ok(None),
    }
}

pub fn get(conn: &Connection, id: i64) -> anyhow::Result<Asset> {
    find(conn, id)?.with_context(|| format!("no asset #{id}"))
}

pub fn by_sha(conn: &Connection, sha: &str) -> anyhow::Result<Option<Asset>> {
    let id: Option<i64> = conn
        .query_row("SELECT id FROM asset WHERE sha256 = ?1", [sha], |r| {
            r.get(0)
        })
        .optional()?;
    id.map(|id| get(conn, id)).transpose()
}

pub fn count(conn: &Connection) -> anyhow::Result<i64> {
    Ok(conn.query_row("SELECT count(*) FROM asset", [], |r| r.get(0))?)
}

// ------------------------------------------------------------------ import

/// What is known about a file being added. Everything is optional: name, kind and metadata are
/// derived from the file when missing.
#[derive(Debug, Clone, Default)]
pub struct NewAsset {
    pub kind: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub keywords: Option<String>,
    pub style: Option<String>,
    pub license: Option<String>,
    pub origin_tool: Option<String>,
    pub origin_prompt: Option<String>,
    pub origin_seed: Option<String>,
    pub recipe: Option<Value>,
    pub environment: Option<String>,
    /// Game to link the asset to (also gives the environment when none is set).
    pub game: Option<String>,
    /// Index the file where it is instead of copying it into the library.
    pub in_place: bool,
    /// Render 3D previews with Blender (slow: seconds per model).
    pub previews_3d: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Imported {
    Added {
        asset: Box<Asset>,
    },
    /// Same content already in the library (SHA-256): nothing was copied.
    Duplicate {
        asset: Box<Asset>,
    },
}

impl Imported {
    pub fn asset(&self) -> &Asset {
        match self {
            Imported::Added { asset } | Imported::Duplicate { asset } => asset,
        }
    }
}

fn pick_env<'a>(
    cfg: &'a Config,
    env: Option<&str>,
    game: Option<&Game>,
) -> anyhow::Result<&'a Environment> {
    let name = env
        .map(String::from)
        .or_else(|| game.map(|g| g.environment.clone()));
    match name {
        Some(n) => cfg
            .environment(&n)
            .with_context(|| format!("unknown environment « {n} »")),
        None => cfg
            .default_environment()
            .context("no environment: create one with `rovibe env add` or pass --env"),
    }
}

/// A free file name `<dir>/<stem>.<ext>`, adding `-2`, `-3`… when taken.
fn free_name(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let stem = if stem.is_empty() { "asset" } else { stem };
    let dot = if ext.is_empty() { "" } else { "." };
    let first = dir.join(format!("{stem}{dot}{ext}"));
    if !first.exists() {
        return first;
    }
    (2..)
        .map(|n| dir.join(format!("{stem}-{n}{dot}{ext}")))
        .find(|p| !p.exists())
        .unwrap()
}

/// A generator's companion JSON next to the file (`x.wav.json` or `x.json`): prompt and seed.
fn companion(file: &Path) -> Option<(Option<String>, Option<String>)> {
    let mut cands = vec![PathBuf::from(format!("{}.json", file.display()))];
    cands.push(file.with_extension("json"));
    for c in cands {
        let Ok(text) = std::fs::read_to_string(&c) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let prompt = ["prompt", "description", "texte", "text"]
            .iter()
            .find_map(|k| v.get(*k).and_then(Value::as_str))
            .map(String::from);
        let seed = v.get("seed").map(|s| match s {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        });
        if prompt.is_some() || seed.is_some() {
            return Some((prompt, seed));
        }
    }
    None
}

struct Meta {
    duration_ms: Option<i64>,
    width: Option<i64>,
    height: Option<i64>,
    polycount: Option<i64>,
    previews: Vec<String>,
}

fn metadata(
    cfg: &Config,
    env: &Environment,
    file: &Path,
    class: Class,
    sha: &str,
    render_3d: bool,
) -> Meta {
    let mut m = Meta {
        duration_ms: None,
        width: None,
        height: None,
        polycount: None,
        previews: vec![],
    };
    let ext = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match class {
        Class::Audio => {
            if let Ok(a) = previews::decode_audio(file) {
                m.duration_ms = Some(a.duration_ms);
                let out = preview_file(env, sha, "");
                if previews::waveform_png(&a.peaks, &out).is_ok() {
                    m.previews.push(display_path(&out));
                }
            }
        }
        Class::Image if ext != "svg" => {
            let out = preview_file(env, sha, "");
            if let Ok((w, h)) = previews::image_preview(file, Some(&out)) {
                m.width = Some(w as i64);
                m.height = Some(h as i64);
                m.previews.push(display_path(&out));
            }
        }
        Class::Image => {}
        Class::Model => {
            if render_3d && previews::BLENDER_FORMATS.contains(&ext.as_str()) {
                if let Some(b) = crate::util::find_program(&cfg.assets.blender) {
                    let out = preview_file(env, sha, "");
                    if let Ok(p) = previews::model_preview(&b, file, &out) {
                        m.polycount = p;
                        m.previews.push(display_path(&out));
                    }
                }
            }
        }
    }
    m
}

fn kind_ok(kind: &str) -> anyhow::Result<()> {
    if ASSET_KINDS.iter().any(|(k, _)| *k == kind) {
        Ok(())
    } else {
        bail!(
            "unknown kind « {kind} » (expected one of: {})",
            ASSET_KINDS.map(|(k, _)| k).join(", ")
        )
    }
}

/// Adds one file to the library. A file whose content is already there is not added twice.
pub fn import(
    conn: &Connection,
    cfg: &Config,
    file: &Path,
    new: &NewAsset,
    now: i64,
) -> anyhow::Result<Imported> {
    let file =
        std::fs::canonicalize(file).with_context(|| format!("{} not found", file.display()))?;
    if !file.is_file() {
        bail!("{} is not a file", file.display());
    }
    let class = classify(&file).with_context(|| {
        format!(
            "{}: not a supported asset file (audio: {}; images: {}; 3D: {})",
            file.display(),
            AUDIO_EXT.join(", "),
            IMAGE_EXT.join(", "),
            MODEL_EXT.join(", ")
        )
    })?;
    let game = new
        .game
        .as_deref()
        .map(|g| games::get(conn, g))
        .transpose()?;
    let sha = sha256_file(&file)?;
    if let Some(mut existing) = by_sha(conn, &sha)? {
        if let Some(g) = &game {
            link_game(conn, existing.id, &g.slug)?;
            existing = get(conn, existing.id)?;
        }
        return Ok(Imported::Duplicate {
            asset: Box::new(existing),
        });
    }
    let env = pick_env(cfg, new.environment.as_deref(), game.as_ref())?;
    if let Some(k) = &new.kind {
        kind_ok(k)?;
    }
    let meta = metadata(cfg, env, &file, class, &sha, new.previews_3d);
    let kind = new
        .kind
        .clone()
        .unwrap_or_else(|| guess_kind(&file, class, meta.duration_ms).to_string());
    let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("asset");
    let ext = file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let name = new.name.clone().unwrap_or_else(|| humanize(stem));
    let lib = library_root(env);
    let (dest, stored) = if file.starts_with(&lib) {
        (file.clone(), true)
    } else if new.in_place {
        (file.clone(), false)
    } else {
        let dir = env.library_folder(&kind).with_context(|| {
            format!("environment « {} » has no folder for « {kind} »", env.name)
        })?;
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let dest = free_name(&dir, &slugify(&name), &ext);
        std::fs::copy(&file, &dest)
            .with_context(|| format!("copying {} to {}", file.display(), dest.display()))?;
        (dest, true)
    };
    let (c_prompt, c_seed) = companion(&file).unwrap_or((None, None));
    let res = conn.execute(
        "INSERT INTO asset (kind, name, description, keywords, style, environment, file_path, stored, sha256,
           original_path, preview_paths, duration_ms, polycount, width, height, recipe, license,
           origin_tool, origin_prompt, origin_seed, created_at, updated_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?21)",
        params![
            kind,
            name,
            new.description,
            new.keywords,
            new.style,
            env.name,
            dest.to_string_lossy(),
            stored as i64,
            sha,
            file.to_string_lossy(),
            serde_json::to_string(&meta.previews)?,
            meta.duration_ms,
            meta.polycount,
            meta.width,
            meta.height,
            new.recipe.as_ref().map(|r| r.to_string()),
            new.license,
            new.origin_tool,
            new.origin_prompt.clone().or(c_prompt),
            new.origin_seed.clone().or(c_seed),
            now,
        ],
    );
    if let Err(e) = res {
        if stored && dest != file {
            let _ = std::fs::remove_file(&dest);
        }
        return Err(e.into());
    }
    let id = conn.last_insert_rowid();
    if let Some(g) = &game {
        link_game(conn, id, &g.slug)?;
    }
    Ok(Imported::Added {
        asset: Box::new(get(conn, id)?),
    })
}

/// Recomputes metadata and previews (e.g. 3D previews once Blender is available).
pub fn refresh_previews(
    conn: &Connection,
    cfg: &Config,
    id: i64,
    render_3d: bool,
) -> anyhow::Result<Asset> {
    let a = get(conn, id)?;
    let env = cfg
        .environment(&a.environment)
        .with_context(|| format!("unknown environment « {} »", a.environment))?;
    let file = PathBuf::from(&a.file_path);
    let class = classify(&file).context("not an asset file")?;
    let m = metadata(cfg, env, &file, class, &a.sha256, render_3d);
    conn.execute(
        "UPDATE asset SET preview_paths = ?2, duration_ms = coalesce(?3, duration_ms), polycount = coalesce(?4, polycount),
           width = coalesce(?5, width), height = coalesce(?6, height) WHERE id = ?1",
        params![id, serde_json::to_string(&m.previews)?, m.duration_ms, m.polycount, m.width, m.height],
    )?;
    get(conn, id)
}

/// Assets that have no preview yet.
pub fn without_preview(conn: &Connection, kind: Option<&str>) -> anyhow::Result<Vec<i64>> {
    let mut st = conn.prepare(
        "SELECT id FROM asset WHERE (preview_paths IS NULL OR preview_paths = '[]') AND (?1 IS NULL OR kind = ?1) ORDER BY id",
    )?;
    let ids = st
        .query_map([kind], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(ids)
}

// ------------------------------------------------------------------ folders and asset_ids.json

#[derive(Debug, Clone, Default, Serialize)]
pub struct FolderReport {
    pub folder: String,
    pub added: Vec<i64>,
    pub duplicates: usize,
    pub failed: Vec<(String, String)>,
    /// Roblox asset ids read from `asset_ids*.json` and attached to a file.
    pub uploads_recorded: usize,
    /// Keys of `asset_ids*.json` that match no single file: `file: key`.
    pub unmatched_ids: Vec<String>,
}

const SKIP_DIRS: [&str; 6] = [
    "node_modules",
    "target",
    "__pycache__",
    "venv",
    ".venv",
    "site-packages",
];

fn walk(dir: &Path, out: &mut Vec<PathBuf>, ids: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if p.is_dir() {
            if !SKIP_DIRS.contains(&name) {
                walk(&p, out, ids);
            }
        } else if name.starts_with("asset_ids") && name.ends_with(".json") {
            ids.push(p);
        } else if classify(&p).is_some() {
            out.push(p);
        }
    }
}

/// Imports every asset file under `dir` (in place unless `new.in_place` is false), then reads the
/// `asset_ids*.json` files found there (`{"<key>": <roblox id>}`) and records the uploads.
pub fn import_folder(
    conn: &Connection,
    cfg: &Config,
    dir: &Path,
    new: &NewAsset,
    now: i64,
    mut progress: impl FnMut(usize, usize, &Path),
) -> anyhow::Result<FolderReport> {
    let dir = std::fs::canonicalize(dir).with_context(|| format!("{} not found", dir.display()))?;
    let mut files = Vec::new();
    let mut id_files = Vec::new();
    walk(&dir, &mut files, &mut id_files);
    let mut rep = FolderReport {
        folder: display_path(&dir),
        ..Default::default()
    };
    let mut by_path: HashMap<PathBuf, i64> = HashMap::new();
    let total = files.len();
    for (i, f) in files.iter().enumerate() {
        progress(i, total, f);
        let rel_words: Vec<String> = f
            .parent()
            .and_then(|p| p.strip_prefix(&dir).ok())
            .map(|r| {
                r.components()
                    .map(|c| humanize(&c.as_os_str().to_string_lossy()).to_lowercase())
                    .collect()
            })
            .unwrap_or_default();
        let mut one = new.clone();
        if one.keywords.is_none() && !rel_words.is_empty() {
            one.keywords = Some(rel_words.join(", "));
        }
        let tx = conn.unchecked_transaction()?;
        match import(&tx, cfg, f, &one, now) {
            Ok(Imported::Added { asset }) => {
                tx.commit()?;
                rep.added.push(asset.id);
                by_path.insert(f.clone(), asset.id);
            }
            Ok(Imported::Duplicate { asset }) => {
                tx.commit()?;
                rep.duplicates += 1;
                by_path.insert(f.clone(), asset.id);
            }
            Err(e) => {
                drop(tx);
                rep.failed.push((display_path(f), format!("{e:#}")));
            }
        }
    }
    progress(total, total, &dir);
    let game = new
        .game
        .as_deref()
        .map(|g| games::get(conn, g))
        .transpose()?;
    for idf in id_files {
        let (n, unmatched) = apply_asset_ids(conn, &idf, &by_path, game.as_ref(), now)?;
        rep.uploads_recorded += n;
        rep.unmatched_ids.extend(unmatched);
    }
    crate::journal::log(
        conn,
        "user",
        game.as_ref().map(|g| g.id),
        "assets.import_folder",
        &json!({"folder": rep.folder, "added": rep.added.len(), "duplicates": rep.duplicates,
                "failed": rep.failed.len(), "uploads": rep.uploads_recorded}),
    )?;
    Ok(rep)
}

/// Matches the keys of one `asset_ids[_suffix].json` to the files of its folder: the file whose stem is
/// `<key>[_suffix]`, or ends with `_<key>[_suffix]` / `-<key>[_suffix]`, when exactly one does.
fn apply_asset_ids(
    conn: &Connection,
    idf: &Path,
    by_path: &HashMap<PathBuf, i64>,
    game: Option<&Game>,
    now: i64,
) -> anyhow::Result<(usize, Vec<String>)> {
    let text = std::fs::read_to_string(idf)?;
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&text) else {
        return Ok((0, vec![format!("{}: not a JSON object", display_path(idf))]));
    };
    let fname = idf.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let suffix = fname
        .strip_prefix("asset_ids")
        .unwrap_or("")
        .trim_start_matches(['_', '-'])
        .to_lowercase();
    let folder = idf.parent().unwrap_or(Path::new("."));
    let siblings: Vec<(&PathBuf, i64, String)> = by_path
        .iter()
        .filter(|(p, _)| p.parent() == Some(folder))
        .map(|(p, id)| {
            let stem = p
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_lowercase();
            (p, *id, stem)
        })
        .collect();
    let mut recorded = 0;
    let mut unmatched = vec![];
    for (key, v) in map {
        let roblox_id = match &v {
            Value::Number(n) => n.as_i64(),
            Value::String(s) => s.trim().parse().ok(),
            _ => None,
        };
        let Some(roblox_id) = roblox_id else {
            unmatched.push(format!("{fname}: {key} (no numeric id)"));
            continue;
        };
        let target = if suffix.is_empty() {
            key.to_lowercase()
        } else {
            format!("{}_{suffix}", key.to_lowercase())
        };
        let exact: Vec<_> = siblings.iter().filter(|s| s.2 == target).collect();
        let hits: Vec<_> = if exact.len() == 1 {
            exact
        } else {
            siblings
                .iter()
                .filter(|s| {
                    s.2.ends_with(&format!("_{target}")) || s.2.ends_with(&format!("-{target}"))
                })
                .collect()
        };
        if hits.len() == 1 {
            mark_uploaded(
                conn,
                hits[0].1,
                game.map(|g| g.slug.as_str()),
                None,
                roblox_id,
                "unknown",
                Some(now),
            )?;
            recorded += 1;
        } else {
            unmatched.push(format!("{fname}: {key}"));
        }
    }
    Ok((recorded, unmatched))
}

// ------------------------------------------------------------------ search

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub text: String,
    pub kind: Option<String>,
    pub style: Option<String>,
    pub min_ms: Option<i64>,
    pub max_ms: Option<i64>,
    pub game: Option<String>,
    pub environment: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub asset: Asset,
    /// SQLite `bm25` (lower is better).
    pub score: f64,
    /// Share of the query's words found in the asset's text, 0 to 1.
    pub coverage: f64,
}

const STOPWORDS: [&str; 40] = [
    "a", "an", "the", "of", "and", "or", "with", "for", "to", "in", "on", "at", "by", "from",
    "into", "is", "are", "be", "this", "that", "it", "its", "de", "la", "le", "les", "des", "du",
    "un", "une", "et", "ou", "avec", "pour", "en", "au", "aux", "sur", "dans", "par",
];

pub fn stem(w: &str) -> &str {
    if w.len() > 3 && w.ends_with('s') && !w.ends_with("ss") {
        &w[..w.len() - 1]
    } else {
        w
    }
}

/// Query words, stemmed, without stop words or duplicates.
pub fn query_terms(text: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    words(text)
        .into_iter()
        .filter(|w| !STOPWORDS.contains(&w.as_str()))
        .map(|w| stem(&w).to_string())
        .filter(|w| seen.insert(w.clone()))
        .collect()
}

fn coverage(terms: &[String], a: &Asset) -> f64 {
    if terms.is_empty() {
        return 0.0;
    }
    let file = Path::new(&a.file_path)
        .file_stem()
        .map(|s| humanize(&s.to_string_lossy()))
        .unwrap_or_default();
    let text = [
        Some(a.name.as_str()),
        a.description.as_deref(),
        a.keywords.as_deref(),
        a.style.as_deref(),
        a.origin_prompt.as_deref(),
        Some(file.as_str()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ");
    let doc = words(&text);
    let found = terms
        .iter()
        .filter(|t| doc.iter().any(|d| d.starts_with(t.as_str())))
        .count();
    found as f64 / terms.len() as f64
}

pub fn search(conn: &Connection, q: &Query) -> anyhow::Result<Vec<Hit>> {
    let terms = query_terms(&q.text);
    let limit = if q.limit == 0 { 20 } else { q.limit };
    let mut wh: Vec<String> = vec![];
    let mut args: Vec<SqlValue> = vec![];
    let from = if terms.is_empty() {
        "asset a".to_string()
    } else {
        let m = terms
            .iter()
            .map(|t| format!("\"{}\"*", t.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" OR ");
        args.push(SqlValue::Text(m));
        wh.push(format!("asset_fts MATCH ?{}", args.len()));
        "asset_fts JOIN asset a ON a.id = asset_fts.rowid".to_string()
    };
    let mut push = |cond: &str, v: SqlValue, args: &mut Vec<SqlValue>| {
        args.push(v);
        wh.push(cond.replace('?', &format!("?{}", args.len())));
    };
    if let Some(k) = &q.kind {
        push("a.kind = ?", SqlValue::Text(k.clone()), &mut args);
    }
    if let Some(s) = &q.style {
        push(
            "a.style LIKE ?",
            SqlValue::Text(format!("%{s}%")),
            &mut args,
        );
    }
    if let Some(v) = q.min_ms {
        push("a.duration_ms >= ?", SqlValue::Integer(v), &mut args);
    }
    if let Some(v) = q.max_ms {
        push("a.duration_ms <= ?", SqlValue::Integer(v), &mut args);
    }
    if let Some(e) = &q.environment {
        push("a.environment = ?", SqlValue::Text(e.clone()), &mut args);
    }
    if let Some(g) = &q.game {
        let g = games::get(conn, g)?;
        push(
            "a.id IN (SELECT asset_id FROM asset_game WHERE game_id = ?)",
            SqlValue::Integer(g.id),
            &mut args,
        );
    }
    let score = if terms.is_empty() {
        "0.0"
    } else {
        "bm25(asset_fts, 10.0, 3.0, 5.0, 2.0, 3.0)"
    };
    let order = if terms.is_empty() {
        "a.updated_at DESC, a.id DESC"
    } else {
        "score"
    };
    let sql = format!(
        "SELECT {COLS}, {score} AS score FROM {from} {} ORDER BY {order} LIMIT {}",
        if wh.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", wh.join(" AND "))
        },
        if terms.is_empty() {
            limit
        } else {
            500.max(limit)
        }
    );
    let mut st = conn.prepare(&sql)?;
    let rows = st.query_map(params_from_iter(args.iter()), |r| {
        Ok((from_row(r)?, r.get::<_, f64>(23)?))
    })?;
    let mut hits = vec![];
    for row in rows {
        let (asset, score) = row?;
        let cov = coverage(&terms, &asset);
        hits.push(Hit {
            asset,
            score,
            coverage: cov,
        });
    }
    if !terms.is_empty() {
        hits.sort_by(|a, b| {
            b.coverage
                .partial_cmp(&a.coverage)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(
                    a.score
                        .partial_cmp(&b.score)
                        .unwrap_or(std::cmp::Ordering::Equal),
                )
        });
    }
    hits.truncate(limit);
    for h in &mut hits {
        fill_links(conn, &mut h.asset)?;
    }
    Ok(hits)
}

/// Existing assets close enough to `text` to be reused instead of generating (the barrier).
pub fn candidates(
    conn: &Connection,
    cfg: &Config,
    kind: Option<&str>,
    text: &str,
) -> anyhow::Result<Vec<Hit>> {
    if query_terms(text).is_empty() {
        return Ok(vec![]);
    }
    let hits = search(
        conn,
        &Query {
            text: text.into(),
            kind: kind.map(String::from),
            limit: 50,
            ..Default::default()
        },
    )?;
    Ok(hits
        .into_iter()
        .filter(|h| h.coverage + 1e-9 >= cfg.assets.min_coverage)
        .take(cfg.assets.candidates)
        .collect())
}

// ------------------------------------------------------------------ edits, links, uploads

/// Partial update. `Some(None)` clears a field.
#[derive(Debug, Clone, Default)]
pub struct AssetEdit {
    pub kind: Option<String>,
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub keywords: Option<Option<String>>,
    pub style: Option<Option<String>>,
    pub license: Option<Option<String>>,
}

pub fn edit(conn: &Connection, id: i64, e: &AssetEdit, now: i64) -> anyhow::Result<Asset> {
    let mut a = get(conn, id)?;
    if let Some(k) = &e.kind {
        kind_ok(k)?;
        a.kind = k.clone();
    }
    if let Some(n) = &e.name {
        if n.trim().is_empty() {
            bail!("the name cannot be empty");
        }
        a.name = n.clone();
    }
    for (slot, v) in [
        (&mut a.description, &e.description),
        (&mut a.keywords, &e.keywords),
        (&mut a.style, &e.style),
        (&mut a.license, &e.license),
    ] {
        if let Some(v) = v {
            *slot = v.clone();
        }
    }
    conn.execute(
        "UPDATE asset SET kind=?2, name=?3, description=?4, keywords=?5, style=?6, license=?7, updated_at=?8 WHERE id=?1",
        params![id, a.kind, a.name, a.description, a.keywords, a.style, a.license, now],
    )?;
    get(conn, id)
}

/// Forgets an asset. Its previews are deleted; its file only when `delete_file` is set and the library
/// owns it (files indexed in place are never deleted).
pub fn remove(
    conn: &Connection,
    cfg: &Config,
    id: i64,
    delete_file: bool,
) -> anyhow::Result<Asset> {
    let a = get(conn, id)?;
    conn.execute("DELETE FROM asset WHERE id = ?1", [id])?;
    for p in &a.preview_paths {
        let _ = std::fs::remove_file(crate::util::expand_tilde(p));
    }
    if delete_file && a.stored {
        if let Some(env) = cfg.environment(&a.environment) {
            let f = PathBuf::from(&a.file_path);
            if f.starts_with(library_root(env)) {
                let _ = std::fs::remove_file(&f);
            }
        }
    }
    Ok(a)
}

pub fn link_game(conn: &Connection, id: i64, game: &str) -> anyhow::Result<()> {
    let g = games::get(conn, game)?;
    conn.execute(
        "INSERT OR IGNORE INTO asset_game (asset_id, game_id) VALUES (?1, ?2)",
        params![id, g.id],
    )?;
    Ok(())
}

pub fn unlink_game(conn: &Connection, id: i64, game: &str) -> anyhow::Result<bool> {
    let g = games::get(conn, game)?;
    Ok(conn.execute(
        "DELETE FROM asset_game WHERE asset_id = ?1 AND game_id = ?2",
        params![id, g.id],
    )? > 0)
}

pub const PERMISSIONS: [&str; 4] = ["unknown", "granted", "pending", "not_needed"];

/// Records that an asset exists on Roblox under `roblox_asset_id`. Recording the same id again updates it.
pub fn mark_uploaded(
    conn: &Connection,
    id: i64,
    game: Option<&str>,
    universe_id: Option<i64>,
    roblox_asset_id: i64,
    permission: &str,
    at: Option<i64>,
) -> anyhow::Result<()> {
    if !PERMISSIONS.contains(&permission) {
        bail!("permission must be one of {}", PERMISSIONS.join(", "));
    }
    get(conn, id)?;
    let g = game.map(|g| games::get(conn, g)).transpose()?;
    let universe = universe_id.or(g.as_ref().and_then(|g| g.universe_id));
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM asset_upload WHERE asset_id = ?1 AND roblox_asset_id = ?2",
            params![id, roblox_asset_id],
            |r| r.get(0),
        )
        .optional()?;
    match existing {
        Some(u) => conn.execute(
            "UPDATE asset_upload SET game_id = coalesce(?2, game_id), universe_id = coalesce(?3, universe_id),
               permission = ?4, uploaded_at = coalesce(uploaded_at, ?5) WHERE id = ?1",
            params![u, g.as_ref().map(|g| g.id), universe, permission, at],
        )?,
        None => conn.execute(
            "INSERT INTO asset_upload (asset_id, game_id, universe_id, roblox_asset_id, permission, uploaded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, g.as_ref().map(|g| g.id), universe, roblox_asset_id, permission, at],
        )?,
    };
    if let Some(g) = &g {
        link_game(conn, id, &g.slug)?;
    }
    Ok(())
}

// ------------------------------------------------------------------ override tickets

#[derive(Debug, Clone, Serialize)]
pub struct Override {
    pub id: i64,
    pub tool: Option<String>,
    pub query: Option<String>,
    pub justification: String,
    pub agent: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
}

/// Records a ticket that lets one generation call through, for `assets.override_min` minutes.
pub fn create_override(
    conn: &Connection,
    cfg: &Config,
    tool: Option<&str>,
    query: Option<&str>,
    justification: &str,
    agent: Option<&str>,
    now: i64,
) -> anyhow::Result<Override> {
    if justification.trim().len() < 10 {
        bail!("give a real justification (why none of the existing assets fits)");
    }
    conn.execute(
        "INSERT INTO generation_override (tool, query, justification, agent, created_at) VALUES (?1,?2,?3,?4,?5)",
        params![tool, query, justification.trim(), agent, now],
    )?;
    Ok(Override {
        id: conn.last_insert_rowid(),
        tool: tool.map(String::from),
        query: query.map(String::from),
        justification: justification.trim().into(),
        agent: agent.map(String::from),
        created_at: now,
        expires_at: now + cfg.assets.override_min * 60,
    })
}

fn tool_matches(ticket: Option<&str>, tool: &str) -> bool {
    match ticket {
        None => true,
        Some(t) => {
            tool == t || tool.ends_with(&format!("__{t}")) || t.ends_with(&format!("__{tool}"))
        }
    }
}

/// Uses the oldest valid ticket for `tool`, if any.
pub fn take_override(
    conn: &Connection,
    cfg: &Config,
    tool: &str,
    now: i64,
) -> anyhow::Result<Option<Override>> {
    let since = now - cfg.assets.override_min * 60;
    let mut st = conn.prepare(
        "SELECT id, tool, query, justification, agent, created_at FROM generation_override
         WHERE used_at IS NULL AND created_at >= ?1 ORDER BY id",
    )?;
    let tickets: Vec<Override> = st
        .query_map([since], |r| {
            Ok(Override {
                id: r.get(0)?,
                tool: r.get(1)?,
                query: r.get(2)?,
                justification: r.get(3)?,
                agent: r.get(4)?,
                created_at: r.get(5)?,
                expires_at: r.get::<_, i64>(5)? + cfg.assets.override_min * 60,
            })
        })?
        .collect::<Result<_, _>>()?;
    let Some(t) = tickets
        .into_iter()
        .find(|t| tool_matches(t.tool.as_deref(), tool))
    else {
        return Ok(None);
    };
    conn.execute(
        "UPDATE generation_override SET used_at = ?2 WHERE id = ?1",
        params![t.id, now],
    )?;
    Ok(Some(t))
}

// ------------------------------------------------------------------ guard (PreToolUse hook)

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Guard {
    /// Not a watched tool, or nothing close enough exists, or a ticket was used.
    Allow { reason: String },
    Deny {
        reason: String,
        candidates: Vec<Hit>,
    },
}

/// Decides whether a direct generation call (`tool_name`, `tool_input` from Claude Code's hook) may run.
pub fn guard(
    conn: &Connection,
    cfg: &Config,
    tool_name: &str,
    input: &Value,
    now: i64,
) -> anyhow::Result<Guard> {
    let Some(g) = cfg
        .assets
        .guarded_tools
        .iter()
        .find(|g| tool_name == g.tool || tool_name.ends_with(&format!("__{}", g.tool)))
    else {
        return Ok(Guard::Allow {
            reason: "not a watched generation tool".into(),
        });
    };
    let set = |k: &String| {
        input
            .get(k)
            .is_some_and(|v| !v.is_null() && v != "" && v != false)
    };
    if let Some(k) = g.pass_if.iter().find(|k| set(k)) {
        return Ok(Guard::Allow {
            reason: format!("`{k}` is set"),
        });
    }
    let text: String = g
        .query_args
        .iter()
        .filter_map(|k| input.get(k).and_then(Value::as_str))
        .collect::<Vec<_>>()
        .join(" ");
    if let Some(t) = take_override(conn, cfg, tool_name, now)? {
        crate::journal::log(
            conn,
            t.agent
                .as_deref()
                .map(|a| format!("agent:{a}"))
                .as_deref()
                .unwrap_or("agent"),
            None,
            "assets.override_used",
            &json!({"tool": tool_name, "query": text, "ticket": t.id, "justification": t.justification}),
        )?;
        return Ok(Guard::Allow {
            reason: format!("override ticket #{} ({})", t.id, t.justification),
        });
    }
    let c = candidates(conn, cfg, Some(&g.kind), &text)?;
    if c.is_empty() {
        return Ok(Guard::Allow {
            reason: "no similar asset in the library".into(),
        });
    }
    Ok(Guard::Deny {
        reason: candidates_message(
            &c,
            &format!("assets_override(tool=\"{}\", query, justification)", g.tool),
        ),
        candidates: c,
    })
}

/// Text shown to an agent when existing assets are offered instead of generating.
pub fn candidates_message(c: &[Hit], how: &str) -> String {
    let mut s = String::from(
        "Similar assets already exist in the RoVibe library. Reuse one of them instead of generating:\n",
    );
    for h in c {
        let a = &h.asset;
        let dur = a
            .duration_ms
            .map(|d| format!(", {:.1} s", d as f64 / 1000.0))
            .unwrap_or_default();
        let ids: Vec<String> = a
            .uploads
            .iter()
            .map(|u| format!("rbxassetid://{}", u.roblox_asset_id))
            .collect();
        s.push_str(&format!(
            "- #{} [{}] {}{} : {}{}\n",
            a.id,
            a.kind,
            a.name,
            dur,
            a.file_path,
            if ids.is_empty() {
                String::new()
            } else {
                format!(" ({})", ids.join(", "))
            }
        ));
    }
    s.push_str(&format!(
        "If none fits, explain why and generate anyway with {how}. assets_get(id) shows details and previews."
    ));
    s
}

/// Assets per kind, for the window's filters.
pub fn kind_counts(conn: &Connection) -> anyhow::Result<BTreeMap<String, i64>> {
    let mut st = conn.prepare("SELECT kind, count(*) FROM asset GROUP BY kind")?;
    let m = st
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Environment;
    use crate::previews::testdata;

    fn setup() -> (tempfile::TempDir, Connection, Config) {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = Config::default();
        cfg.add_environment(Environment::new(
            "main",
            &dir.path().join("env").to_string_lossy(),
        ))
        .unwrap();
        let conn = crate::db::open_in_memory().unwrap();
        (dir, conn, cfg)
    }

    #[test]
    fn humanized_names_and_kinds() {
        assert_eq!(humanize("cannon_fire-02"), "Cannon fire 02");
        assert_eq!(humanize("CannonFire"), "Cannon fire");
        let p = Path::new("/x/Game/tutorial_voices_fr/intro.ogg");
        assert_eq!(guess_kind(p, Class::Audio, Some(3000)), "voice");
        assert_eq!(
            guess_kind(Path::new("/x/Game/a/b.wav"), Class::Audio, Some(90_000)),
            "music"
        );
        assert_eq!(
            guess_kind(Path::new("/x/Game/skybox/up.png"), Class::Image, None),
            "texture"
        );
        assert_eq!(
            guess_kind(Path::new("/x/Game/icons/coin.png"), Class::Image, None),
            "image"
        );
    }

    #[test]
    fn import_dedups_copies_and_searches() {
        let (dir, conn, cfg) = setup();
        let src = dir.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let wav = src.join("door_creak.wav");
        testdata::wav(&wav, 800);
        std::fs::write(
            src.join("door_creak.wav.json"),
            r#"{"prompt":"old wooden door creaking open","seed":42}"#,
        )
        .unwrap();
        let first = import(&conn, &cfg, &wav, &NewAsset::default(), 100).unwrap();
        let Imported::Added { asset } = &first else {
            panic!("{first:?}")
        };
        assert_eq!(asset.kind, "sfx");
        assert_eq!(asset.name, "Door creak");
        assert!(asset.stored);
        assert!(
            asset.file_path.ends_with("_library/sfx/door-creak.wav"),
            "{}",
            asset.file_path
        );
        assert!(Path::new(&asset.file_path).exists());
        assert_eq!(asset.origin_seed.as_deref(), Some("42"));
        assert_eq!(asset.preview_paths.len(), 1);
        assert!((asset.duration_ms.unwrap() - 800).abs() <= 1);

        // Same bytes under another name: not added twice.
        let copy = src.join("again.wav");
        std::fs::copy(&wav, &copy).unwrap();
        let second = import(&conn, &cfg, &copy, &NewAsset::default(), 101).unwrap();
        assert!(matches!(second, Imported::Duplicate { .. }));
        assert_eq!(count(&conn).unwrap(), 1);

        let hits = search(
            &conn,
            &Query {
                text: "creaking doors".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(hits.len(), 1);
        assert!((hits[0].coverage - 1.0).abs() < 1e-9);
        let none = search(
            &conn,
            &Query {
                text: "laser".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(none.is_empty());
        let filtered = search(
            &conn,
            &Query {
                text: "door".into(),
                kind: Some("music".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(filtered.is_empty());
        let short = search(
            &conn,
            &Query {
                max_ms: Some(500),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(short.is_empty());

        // Barrier: a close request finds it, an unrelated one does not.
        let c = candidates(&conn, &cfg, Some("sfx"), "a wooden door creaking").unwrap();
        assert_eq!(c.len(), 1);
        assert!(
            candidates(&conn, &cfg, Some("sfx"), "spaceship engine hum")
                .unwrap()
                .is_empty()
        );

        let e = edit(
            &conn,
            asset.id,
            &AssetEdit {
                style: Some(Some("horror".into())),
                ..Default::default()
            },
            200,
        )
        .unwrap();
        assert_eq!(e.style.as_deref(), Some("horror"));
        let r = remove(&conn, &cfg, asset.id, true).unwrap();
        assert!(!Path::new(&r.file_path).exists());
        assert!(wav.exists(), "the source is never touched");
    }

    #[test]
    fn folder_import_in_place_with_asset_ids() {
        let (dir, conn, cfg) = setup();
        let g = dir.path().join("Game");
        std::fs::create_dir_all(g.join("library")).unwrap();
        std::fs::create_dir_all(g.join("icons")).unwrap();
        std::fs::create_dir_all(g.join(".hidden")).unwrap();
        testdata::wav(&g.join("library/piano.wav"), 300);
        testdata::wav(&g.join("library/piano_full.wav"), 400);
        testdata::wav(&g.join("library/Voice_en.wav"), 500);
        testdata::png(&g.join("icons/coin.png"), 64, 64, 1);
        testdata::png(&g.join(".hidden/x.png"), 8, 8, 2);
        std::fs::write(g.join("notes.txt"), "x").unwrap();
        std::fs::write(
            g.join("library/asset_ids.json"),
            r#"{"piano": "111", "en": 222, "missing": "333"}"#,
        )
        .unwrap();
        std::fs::write(g.join("library/asset_ids_full.json"), r#"{"piano": 444}"#).unwrap();
        let new = NewAsset {
            in_place: true,
            ..Default::default()
        };
        let rep = import_folder(&conn, &cfg, &g, &new, 10, |_, _, _| {}).unwrap();
        assert_eq!(rep.added.len(), 4, "{rep:?}");
        assert!(rep.failed.is_empty());
        assert_eq!(rep.uploads_recorded, 3);
        assert_eq!(rep.unmatched_ids, vec!["asset_ids: missing".to_string()]);
        let hits = search(
            &conn,
            &Query {
                text: "piano".into(),
                ..Default::default()
            },
        )
        .unwrap();
        let full = hits
            .iter()
            .find(|h| h.asset.file_path.ends_with("piano_full.wav"))
            .unwrap();
        assert_eq!(full.asset.uploads[0].roblox_asset_id, 444);
        assert!(!full.asset.stored);
        let coin = search(
            &conn,
            &Query {
                text: "coin".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(coin[0].asset.kind, "image");
        assert_eq!(coin[0].asset.width, Some(64));
        // In-place files are never deleted.
        remove(&conn, &cfg, coin[0].asset.id, true).unwrap();
        assert!(g.join("icons/coin.png").exists());
    }

    #[test]
    fn override_tickets_and_guard() {
        let (dir, conn, cfg) = setup();
        let f = dir.path().join("treasure_chest.fbx");
        std::fs::write(&f, b"not really fbx").unwrap();
        import(
            &conn,
            &cfg,
            &f,
            &NewAsset {
                description: Some("wooden treasure chest".into()),
                ..Default::default()
            },
            1,
        )
        .unwrap();
        let input = json!({"prompt": "weathered wooden treasure chest"});
        let g = guard(&conn, &cfg, "mcp__blender__generate_3d", &input, 1000).unwrap();
        assert!(matches!(g, Guard::Deny { .. }), "{g:?}");
        let g = guard(
            &conn,
            &cfg,
            "mcp__blender__generate_3d",
            &json!({"job": "abc"}),
            1000,
        )
        .unwrap();
        assert!(matches!(g, Guard::Allow { .. }));
        let g = guard(&conn, &cfg, "mcp__x__other_tool", &input, 1000).unwrap();
        assert!(matches!(g, Guard::Allow { .. }));
        assert!(
            create_override(&conn, &cfg, Some("generate_3d"), None, "short", None, 1000).is_err()
        );
        create_override(
            &conn,
            &cfg,
            Some("generate_3d"),
            None,
            "the existing chest is open, I need it closed",
            None,
            1000,
        )
        .unwrap();
        let g = guard(&conn, &cfg, "mcp__blender__generate_3d", &input, 1100).unwrap();
        assert!(matches!(g, Guard::Allow { .. }), "{g:?}");
        // Used once only.
        let g = guard(&conn, &cfg, "mcp__blender__generate_3d", &input, 1101).unwrap();
        assert!(matches!(g, Guard::Deny { .. }));
        // Expired tickets do not count.
        create_override(
            &conn,
            &cfg,
            None,
            None,
            "a long enough justification",
            None,
            1000,
        )
        .unwrap();
        assert!(
            take_override(&conn, &cfg, "generate_3d", 1000 + 11 * 60)
                .unwrap()
                .is_none()
        );
    }
}

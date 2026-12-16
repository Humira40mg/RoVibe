//! Search by meaning: embeddings of the memory notes and of the session archives, mixed with the
//! word search (reciprocal rank fusion).
//!
//! The vectors come from a local embedding server: Ollama (`/api/embed`, the default, with Google's
//! EmbeddingGemma) or any OpenAI-compatible one (`/v1/embeddings`: llama.cpp's server, LM Studio…).
//! Nothing leaves the machine. When the server does not answer, every search falls back to words
//! alone, silently.
//!
//! Vectors are cut to `[memory] embed_dims` numbers (EmbeddingGemma is trained so that its first 512,
//! 256 or 128 still work) and kept in `memory_vec`, keyed by a hash of the text they stand for: an
//! unchanged note or passage is never sent twice. They are filled in the background
//! (`rovibe memory embed`, started after agent turns), never while someone waits; a search only
//! embeds its own words.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};

use crate::config::{Config, Environment, MemorySettings};
use crate::util::now;

/// Notes or passages sent to the server in one request.
const BATCH: usize = 16;
/// Longest text embedded for one note (EmbeddingGemma reads 2048 tokens).
const NOTE_CHARS: usize = 6000;
/// Target size of an archive passage.
const PASSAGE_CHARS: usize = 1500;
/// Time a search waits for its words to be embedded (the model may have to load first).
const QUERY_TIMEOUT_S: u64 = 8;
/// A background run stops after this long; the next one goes on.
const RUN_BUDGET_S: u64 = 600;
/// A background run starts at most this often.
const RUN_EVERY_S: i64 = 120;

/// Kinds that are never embedded: lists of links, and what the briefing already gives.
const NOT_EMBEDDED: [&str; 3] = ["index", "profile", "playbook"];

fn http(timeout_s: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(timeout_s)))
        .user_agent(concat!("rovibe/", env!("CARGO_PKG_VERSION")))
        .build()
        .into()
}

fn base(m: &MemorySettings) -> String {
    m.embed_url.trim_end_matches('/').to_string()
}

fn openai(m: &MemorySettings) -> bool {
    m.embed_api.eq_ignore_ascii_case("openai")
}

/// What the vectors of a configuration are called in `memory_vec`: another model or size means
/// other vectors.
pub fn model_key(m: &MemorySettings) -> String {
    format!("{}@{}", m.embed_model, m.embed_dims)
}

/// EmbeddingGemma was trained with these prefixes; other models get the text as is.
fn gemma(m: &MemorySettings) -> bool {
    m.embed_model.to_lowercase().contains("embeddinggemma")
}

fn query_text(m: &MemorySettings, q: &str) -> String {
    if gemma(m) {
        format!("task: search result | query: {q}")
    } else {
        q.to_string()
    }
}

fn doc_text(m: &MemorySettings, title: &str, body: &str) -> String {
    if gemma(m) {
        let t = if title.is_empty() { "none" } else { title };
        format!("title: {t} | text: {body}")
    } else if title.is_empty() {
        body.to_string()
    } else {
        format!("{title}\n\n{body}")
    }
}

/// Asks the server for the vectors of `texts`, cut to `embed_dims` and of length 1.
pub fn embed(
    m: &MemorySettings,
    texts: &[String],
    timeout_s: u64,
) -> anyhow::Result<Vec<Vec<f32>>> {
    if texts.is_empty() {
        return Ok(vec![]);
    }
    let agent = http(timeout_s);
    let (url, body) = if openai(m) {
        (
            format!("{}/v1/embeddings", base(m)),
            json!({ "model": m.embed_model, "input": texts }),
        )
    } else {
        (
            format!("{}/api/embed", base(m)),
            json!({ "model": m.embed_model, "input": texts, "keep_alive": "30m", "truncate": true }),
        )
    };
    let mut resp = agent
        .post(&url)
        .send_json(&body)
        .with_context(|| format!("no embedding server at {}", base(m)))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string()?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status != 200 {
        let msg = v["error"]["message"]
            .as_str()
            .or(v["error"].as_str())
            .unwrap_or(text.trim());
        bail!("embedding server {}: HTTP {status}: {msg}", base(m));
    }
    let raw: Vec<&Value> = if openai(m) {
        let mut data: Vec<&Value> = v["data"]
            .as_array()
            .map(|a| a.iter().collect())
            .unwrap_or_default();
        data.sort_by_key(|d| d["index"].as_u64().unwrap_or(0));
        data.into_iter().map(|d| &d["embedding"]).collect()
    } else {
        v["embeddings"]
            .as_array()
            .map(|a| a.iter().collect())
            .unwrap_or_default()
    };
    if raw.len() != texts.len() {
        bail!(
            "embedding server {} gave {} vectors for {} texts",
            base(m),
            raw.len(),
            texts.len()
        );
    }
    raw.into_iter()
        .map(|e| {
            let full: Vec<f32> = e
                .as_array()
                .context("vector is not a list")?
                .iter()
                .map(|x| x.as_f64().unwrap_or(0.0) as f32)
                .collect();
            Ok(cut(full, m.embed_dims))
        })
        .collect()
}

/// The first `dims` numbers, scaled back to length 1 (Matryoshka truncation).
fn cut(mut v: Vec<f32>, dims: usize) -> Vec<f32> {
    if dims > 0 && v.len() > dims {
        v.truncate(dims);
    }
    let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if n > 0.0 {
        v.iter_mut().for_each(|x| *x /= n);
    }
    v
}

fn to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn from_blob(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// FNV-1a: stable across runs and builds (std's hasher is not).
fn hash(s: &str) -> i64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h as i64
}

fn cut_chars(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

/// Passages of an archive: whole messages (`## user …`, `## assistant …`) gathered up to
/// ~1 500 characters; a longer message is cut. Byte ranges into `body`.
pub fn passages(body: &str) -> Vec<(usize, usize)> {
    let mut starts: Vec<usize> = body.match_indices("\n## ").map(|(i, _)| i + 1).collect();
    starts.insert(0, 0);
    starts.push(body.len());
    starts.dedup();
    let mut out = vec![];
    let mut cur: Option<(usize, usize)> = None;
    for w in starts.windows(2) {
        let (a, b) = (w[0], w[1]);
        if let Some((s, _)) = cur {
            if body[s..b].chars().count() <= PASSAGE_CHARS {
                cur = Some((s, b));
                continue;
            }
            out.push(cur.take().unwrap_or_default());
        }
        // A long message: pieces of PASSAGE_CHARS characters, the last one open for the next.
        let mut s = a;
        while body[s..b].chars().count() > PASSAGE_CHARS {
            let e = s + cut_chars(&body[s..b], PASSAGE_CHARS).len();
            out.push((s, e));
            s = e;
        }
        cur = Some((s, b));
    }
    if let Some(c) = cur {
        out.push(c);
    }
    out.retain(|(a, b)| !body[*a..*b].trim().is_empty());
    out
}

#[derive(Debug, Default, Clone, Serialize)]
pub struct EmbedReport {
    pub notes: usize,
    pub passages: usize,
    pub removed: usize,
    /// Assets of the library given a vector.
    pub assets: usize,
    /// Notes, passages and assets still waiting (the run ran out of time).
    pub pending: usize,
}

struct Todo {
    source: &'static str,
    ref_id: i64,
    start: i64,
    end: i64,
    hash: i64,
    text: String,
}

/// What still needs a vector, and the vectors of texts that are gone (removed here).
fn todo(
    conn: &Connection,
    m: &MemorySettings,
    env: &Environment,
) -> anyhow::Result<(Vec<Todo>, usize)> {
    let model = model_key(m);
    let mut have: HashMap<(String, i64), BTreeSet<i64>> = HashMap::new();
    {
        let mut st = conn.prepare(
            "SELECT source, ref_id, hash FROM memory_vec WHERE environment = ?1 AND model = ?2",
        )?;
        let rows = st.query_map(params![env.name, model], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        for r in rows {
            let (s, id, h) = r?;
            have.entry((s, id)).or_default().insert(h);
        }
    }
    let mut want: HashMap<(String, i64), BTreeSet<i64>> = HashMap::new();
    let mut out = vec![];
    {
        let mut st = conn.prepare(&format!(
            "SELECT id, title, body FROM memory_note WHERE environment = ?1 \
             AND coalesce(status, '') <> 'outdated' AND coalesce(kind, '') NOT IN ({})",
            NOT_EMBEDDED.map(|k| format!("'{k}'")).join(", ")
        ))?;
        let rows = st.query_map([&env.name], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for r in rows {
            let (id, title, body) = r?;
            let text = doc_text(m, &title, cut_chars(body.trim(), NOTE_CHARS));
            let h = hash(&text);
            want.entry(("note".into(), id)).or_default().insert(h);
            if !have
                .get(&("note".into(), id))
                .is_some_and(|s| s.contains(&h))
            {
                out.push(Todo {
                    source: "note",
                    ref_id: id,
                    start: 0,
                    end: 0,
                    hash: h,
                    text,
                });
            }
        }
    }
    {
        let mut st =
            conn.prepare("SELECT id, path, body FROM memory_archive WHERE environment = ?1")?;
        let rows = st.query_map([&env.name], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for r in rows {
            let (id, path, body) = r?;
            let title = path
                .rsplit('/')
                .next()
                .unwrap_or(&path)
                .trim_end_matches(".txt")
                .to_string();
            for (a, b) in passages(&body) {
                let text = doc_text(m, &title, body[a..b].trim());
                let h = hash(&text);
                want.entry(("archive".into(), id)).or_default().insert(h);
                if !have
                    .get(&("archive".into(), id))
                    .is_some_and(|s| s.contains(&h))
                {
                    out.push(Todo {
                        source: "archive",
                        ref_id: id,
                        start: a as i64,
                        end: b as i64,
                        hash: h,
                        text,
                    });
                }
            }
        }
    }
    // Vectors of notes or passages that changed or are gone, and of other models.
    let mut removed = conn.execute(
        "DELETE FROM memory_vec WHERE environment = ?1 AND model <> ?2",
        params![env.name, model],
    )?;
    let mut del = conn.prepare(
        "DELETE FROM memory_vec WHERE environment = ?1 AND model = ?2 AND source = ?3 AND ref_id = ?4 AND hash = ?5",
    )?;
    for ((s, id), hs) in &have {
        let keep = want.get(&(s.clone(), *id));
        for h in hs {
            if !keep.is_some_and(|k| k.contains(h)) {
                removed += del.execute(params![env.name, model, s, id, h])?;
            }
        }
    }
    // Notes first: they are what each message recalls.
    out.sort_by_key(|t| t.source != "note");
    Ok((out, removed))
}

/// Fills the missing vectors of an environment, for at most `budget`.
pub fn embed_pending(
    conn: &Connection,
    cfg: &Config,
    env: &Environment,
    budget: Duration,
) -> anyhow::Result<EmbedReport> {
    let m = &cfg.memory;
    crate::memory::sync(conn, env)?;
    crate::team::sync_archives(conn, env)?;
    let (todo, removed) = todo(conn, m, env)?;
    let mut r = EmbedReport {
        removed,
        ..Default::default()
    };
    let t0 = Instant::now();
    let model = model_key(m);
    let mut ins = conn.prepare(
        "INSERT INTO memory_vec (environment, source, ref_id, start, end, hash, model, vec) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    let mut done = 0;
    for batch in todo.chunks(BATCH) {
        if t0.elapsed() > budget {
            break;
        }
        let texts: Vec<String> = batch.iter().map(|t| t.text.clone()).collect();
        let vecs = embed(m, &texts, 120)?;
        for (t, v) in batch.iter().zip(vecs) {
            ins.execute(params![
                env.name,
                t.source,
                t.ref_id,
                t.start,
                t.end,
                t.hash,
                model,
                to_blob(&v)
            ])?;
            if t.source == "note" {
                r.notes += 1;
            } else {
                r.passages += 1;
            }
        }
        done += batch.len();
    }
    r.pending = todo.len() - done;
    // The asset library is shared by every environment: its vectors come along with any run.
    if t0.elapsed() < budget {
        let (a, left) = embed_assets(conn, cfg, budget.saturating_sub(t0.elapsed()))?;
        r.assets = a;
        r.pending += left;
    }
    Ok(r)
}

/// A note or passage close in meaning to a query.
#[derive(Debug, Clone)]
pub struct Near {
    pub ref_id: i64,
    pub start: usize,
    pub end: usize,
    /// Cosine similarity, -1 to 1.
    pub score: f32,
}

/// Whether search by meaning is on and has vectors for this environment.
fn ready(conn: &Connection, m: &MemorySettings, env: &Environment, source: &str) -> bool {
    m.semantic
        && conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM memory_vec WHERE environment = ?1 AND model = ?2 AND source = ?3)",
                params![env.name, model_key(m), source],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(false)
}

/// The `k` closest notes (`source = "note"`) or archive passages (`"archive"`) to `query`. Empty when
/// search by meaning is off, has no vectors yet, or the server does not answer.
pub fn nearest(
    conn: &Connection,
    cfg: &Config,
    env: &Environment,
    source: &str,
    query: &str,
    k: usize,
) -> Vec<Near> {
    let m = &cfg.memory;
    if query.trim().is_empty() || k == 0 || !ready(conn, m, env, source) {
        return vec![];
    }
    let q = match embed(m, &[query_text(m, query)], QUERY_TIMEOUT_S) {
        Ok(mut v) => v.remove(0),
        Err(e) => {
            if std::env::var_os("ROVIBE_DEBUG").is_some() {
                eprintln!("rovibe: search by meaning unavailable: {e:#}");
            }
            return vec![];
        }
    };
    let Ok(mut st) = conn.prepare(
        "SELECT ref_id, start, end, vec FROM memory_vec WHERE environment = ?1 AND model = ?2 AND source = ?3",
    ) else {
        return vec![];
    };
    let Ok(rows) = st.query_map(params![env.name, model_key(m), source], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, Vec<u8>>(3)?,
        ))
    }) else {
        return vec![];
    };
    let mut all: Vec<Near> = rows
        .flatten()
        .map(|(id, a, b, blob)| Near {
            ref_id: id,
            start: a as usize,
            end: b as usize,
            score: dot(&q, &from_blob(&blob)),
        })
        .collect();
    all.sort_by(|a, b| b.score.total_cmp(&a.score));
    all.truncate(k);
    all
}

// ---------------------------------------------------------------------------------------------
// Assets (assets.rs): one vector per asset, for every environment at once (the library is shared).

/// Longest text embedded for one asset.
const ASSET_CHARS: usize = 2000;

fn asset_doc(m: &MemorySettings, a: &crate::assets::Asset) -> String {
    let body = format!("{} ({}). {}", a.name, a.kind, crate::assets::asset_text(a));
    doc_text(m, &a.name, cut_chars(&body, ASSET_CHARS))
}

/// Fills the missing vectors of the assets (new, or changed since), for at most `budget`. Returns how
/// many were done and how many still wait.
pub fn embed_assets(
    conn: &Connection,
    cfg: &Config,
    budget: Duration,
) -> anyhow::Result<(usize, usize)> {
    let m = &cfg.memory;
    if !m.semantic {
        return Ok((0, 0));
    }
    let model = model_key(m);
    conn.execute("DELETE FROM asset_vec WHERE model <> ?1", [&model])?;
    let have: HashMap<i64, i64> = {
        let mut st = conn.prepare("SELECT asset_id, hash FROM asset_vec")?;
        st.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?
    };
    let ids: Vec<i64> = {
        let mut st = conn.prepare("SELECT id FROM asset ORDER BY id")?;
        st.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?
    };
    let mut todo: Vec<(i64, i64, String)> = vec![];
    for id in ids {
        let Some(a) = crate::assets::find(conn, id)? else {
            continue;
        };
        let text = asset_doc(m, &a);
        let h = hash(&text);
        if have.get(&id) != Some(&h) {
            todo.push((id, h, text));
        }
    }
    let t0 = Instant::now();
    let mut done = 0;
    let mut ins = conn.prepare(
        "INSERT OR REPLACE INTO asset_vec (asset_id, hash, model, vec) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for batch in todo.chunks(BATCH) {
        if t0.elapsed() > budget {
            break;
        }
        let texts: Vec<String> = batch.iter().map(|t| t.2.clone()).collect();
        let vecs = embed(m, &texts, 120)?;
        for (t, v) in batch.iter().zip(vecs) {
            ins.execute(params![t.0, t.1, model, to_blob(&v)])?;
        }
        done += batch.len();
    }
    Ok((done, todo.len() - done))
}

/// The `k` assets closest in meaning to `query`, closest first, with their similarity. Empty when
/// search by meaning is off, has no vectors yet, or the server does not answer.
pub fn nearest_assets(conn: &Connection, cfg: &Config, query: &str, k: usize) -> Vec<(i64, f64)> {
    let m = &cfg.memory;
    if !m.semantic || query.trim().is_empty() || k == 0 {
        return vec![];
    }
    let model = model_key(m);
    let any = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM asset_vec WHERE model = ?1)",
            [&model],
            |r| r.get::<_, bool>(0),
        )
        .unwrap_or(false);
    if !any {
        return vec![];
    }
    let q = match embed(m, &[query_text(m, query)], QUERY_TIMEOUT_S) {
        Ok(mut v) => v.remove(0),
        Err(e) => {
            if std::env::var_os("ROVIBE_DEBUG").is_some() {
                eprintln!("rovibe: search by meaning unavailable: {e:#}");
            }
            return vec![];
        }
    };
    let Ok(mut st) = conn.prepare("SELECT asset_id, vec FROM asset_vec WHERE model = ?1") else {
        return vec![];
    };
    let Ok(rows) = st.query_map([&model], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
    }) else {
        return vec![];
    };
    let mut all: Vec<(i64, f64)> = rows
        .flatten()
        .map(|(id, blob)| (id, f64::from(dot(&q, &from_blob(&blob)))))
        .collect();
    all.sort_by(|a, b| b.1.total_cmp(&a.1));
    all.truncate(k);
    all
}

/// Reciprocal rank fusion of ranked lists of keys: each list gives `1 / (60 + rank)`.
pub fn fuse<K: Clone + Eq + std::hash::Hash>(lists: &[Vec<K>]) -> Vec<K> {
    let mut score: HashMap<K, f64> = HashMap::new();
    let mut first: Vec<K> = vec![];
    for l in lists {
        for (rank, k) in l.iter().enumerate() {
            let e = score.entry(k.clone()).or_insert_with(|| {
                first.push(k.clone());
                0.0
            });
            *e += 1.0 / (60.0 + rank as f64);
        }
    }
    first.sort_by(|a, b| score[b].total_cmp(&score[a]));
    first
}

// ---------------------------------------------------------------------------------------------
// Searches by words and meaning: what agents, hooks and commands call.

/// How many neighbours by meaning go into a fusion.
const NEAR_K: usize = 30;

/// [`crate::memory::search`] mixed with meaning.
pub fn search(
    conn: &Connection,
    cfg: &Config,
    env: &Environment,
    q: &crate::memory::Query,
) -> anyhow::Result<Vec<crate::memory::Hit>> {
    let near = nearest(conn, cfg, env, "note", &q.text, NEAR_K);
    crate::memory::search_with(conn, env, q, &near)
}

/// [`crate::memory::recall`] mixed with meaning: what is added to each message sent to an agent.
pub fn recall(
    conn: &Connection,
    cfg: &Config,
    env: &Environment,
    text: &str,
    game: Option<&str>,
    employee: Option<&str>,
) -> anyhow::Result<Vec<crate::memory::Hit>> {
    let near = nearest(conn, cfg, env, "note", text, NEAR_K);
    crate::memory::recall_with(
        conn,
        env,
        text,
        game,
        employee,
        cfg.memory.recall_max,
        &near,
        cfg.memory.semantic_min,
    )
}

/// [`crate::team::recall_archives`] mixed with meaning.
pub fn recall_archives(
    conn: &Connection,
    cfg: &Config,
    env: &Environment,
    query: &str,
    employee: Option<&str>,
    game: Option<&str>,
    limit: usize,
) -> anyhow::Result<Vec<crate::team::ArchiveHit>> {
    let near = nearest(conn, cfg, env, "archive", query, NEAR_K * 3);
    crate::team::recall_archives_with(conn, env, query, employee, game, limit, &near)
}

// ---------------------------------------------------------------------------------------------
// Background runs: after agent turns, at most every two minutes, one at a time per environment.

fn state_file(paths: &crate::paths::Paths, env: &Environment) -> std::path::PathBuf {
    paths
        .state_dir
        .join("embed")
        .join(format!("{}.last", crate::util::slugify(&env.name)))
}

/// Starts `rovibe memory embed` in the background when search by meaning is on and the last run is
/// more than two minutes old.
pub fn spawn_if_due(cfg: &Config, env: &Environment, rovibe: &Path) {
    if !cfg.memory.semantic {
        return;
    }
    let paths = crate::paths::Paths::from_env();
    let f = state_file(&paths, env);
    if f.exists() && now() - crate::team::mtime_s(&f) < RUN_EVERY_S {
        return;
    }
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(&f, now().to_string());
    use std::os::unix::process::CommandExt;
    let mut c = std::process::Command::new(rovibe);
    c.args(["memory", "embed", "--env", &env.name, "--quiet"])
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
    let _ = c.spawn();
}

/// One background run, holding a lock so that two never overlap.
pub fn run(conn: &Connection, cfg: &Config, env: &Environment) -> anyhow::Result<EmbedReport> {
    let paths = crate::paths::Paths::from_env();
    let f = state_file(&paths, env).with_extension("lock");
    if let Some(d) = f.parent() {
        std::fs::create_dir_all(d)?;
    }
    if f.exists() && now() - crate::team::mtime_s(&f) < RUN_BUDGET_S as i64 + 60 {
        bail!("an embedding run is already going for « {} »", env.name);
    }
    std::fs::write(&f, std::process::id().to_string())?;
    let r = embed_pending(conn, cfg, env, Duration::from_secs(RUN_BUDGET_S));
    let _ = std::fs::remove_file(&f);
    r
}

// ---------------------------------------------------------------------------------------------
// Status and setup.

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub enabled: bool,
    pub server: String,
    pub api: String,
    pub model: String,
    pub dims: usize,
    /// The server answered.
    pub reachable: bool,
    /// The model is installed on the server (Ollama only; `None` when unknown).
    pub installed: Option<bool>,
    pub error: Option<String>,
    pub notes: i64,
    pub passages: i64,
    pub pending: usize,
}

fn ollama_models(m: &MemorySettings) -> anyhow::Result<Vec<String>> {
    let mut resp = http(5)
        .get(format!("{}/api/tags", base(m)))
        .call()
        .with_context(|| format!("no embedding server at {}", base(m)))?;
    let v: Value = serde_json::from_str(&resp.body_mut().read_to_string()?)?;
    Ok(v["models"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["name"].as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default())
}

fn has_model(models: &[String], want: &str) -> bool {
    models
        .iter()
        .any(|n| n == want || n.split(':').next() == Some(want) || n == &format!("{want}:latest"))
}

pub fn status(conn: &Connection, cfg: &Config, env: &Environment) -> anyhow::Result<Status> {
    let m = &cfg.memory;
    crate::memory::sync(conn, env)?;
    crate::team::sync_archives(conn, env)?;
    let count = |s: &str| -> i64 {
        conn.query_row(
            "SELECT count(*) FROM memory_vec WHERE environment = ?1 AND model = ?2 AND source = ?3",
            params![env.name, model_key(m), s],
            |r| r.get(0),
        )
        .unwrap_or(0)
    };
    let mut st = Status {
        enabled: m.semantic,
        server: base(m),
        api: if openai(m) {
            "openai".into()
        } else {
            "ollama".into()
        },
        model: m.embed_model.clone(),
        dims: m.embed_dims,
        reachable: false,
        installed: None,
        error: None,
        notes: count("note"),
        passages: count("archive"),
        pending: todo(conn, m, env).map(|(t, _)| t.len()).unwrap_or(0),
    };
    if openai(m) {
        match embed(m, &["ping".to_string()], 30) {
            Ok(_) => st.reachable = true,
            Err(e) => st.error = Some(format!("{e:#}")),
        }
    } else {
        match ollama_models(m) {
            Ok(models) => {
                st.reachable = true;
                st.installed = Some(has_model(&models, &m.embed_model));
            }
            Err(e) => st.error = Some(format!("{e:#}")),
        }
    }
    Ok(st)
}

/// Downloads the model into Ollama (`/api/pull`). Several minutes the first time.
pub fn pull(m: &MemorySettings) -> anyhow::Result<()> {
    if openai(m) {
        bail!("this server is not Ollama: install the model with its own tools");
    }
    let mut resp = http(3600)
        .post(format!("{}/api/pull", base(m)))
        .send_json(json!({ "model": m.embed_model, "stream": false }))
        .with_context(|| format!("no Ollama at {}", base(m)))?;
    let status = resp.status().as_u16();
    let text = resp.body_mut().read_to_string()?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status != 200 || v["error"].is_string() {
        bail!(
            "Ollama could not download {}: {}",
            m.embed_model,
            v["error"].as_str().unwrap_or(text.trim())
        );
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// A fake Ollama: the vector of a text counts a few topic words, so texts about the same topic
    /// are close even without a shared word.
    pub fn fake_server() -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                r.read_line(&mut first).unwrap();
                let mut len = 0;
                loop {
                    let mut h = String::new();
                    r.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    if let Some(v) = h.to_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; len];
                r.read_exact(&mut body).unwrap();
                let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
                let out = if first.contains("/api/tags") {
                    json!({ "models": [{ "name": "embeddinggemma:latest" }] })
                } else {
                    let topics = [
                        ["boutique", "shop", "prix", "price", "robux", "acheter"],
                        ["bateau", "boat", "course", "race", "vitesse", "tour"],
                        [
                            "sauvegarde",
                            "datastore",
                            "save",
                            "données",
                            "data",
                            "profil",
                        ],
                    ];
                    let embs: Vec<Vec<f32>> = v["input"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|t| {
                            let t = t.as_str().unwrap().to_lowercase();
                            let mut e: Vec<f32> = topics
                                .iter()
                                .map(|ws| ws.iter().filter(|w| t.contains(*w)).count() as f32)
                                .collect();
                            e.push(0.1);
                            e
                        })
                        .collect();
                    json!({ "embeddings": embs })
                };
                let b = out.to_string();
                let mut s = s;
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}",
                    b.len()
                );
            }
        });
        format!("http://{addr}")
    }

    #[test]
    fn passages_follow_messages() {
        let long = "x".repeat(4000);
        let body = format!(
            "header\n\n## user 2026-12-16 10:00\nhello\n\n## assistant 2026-12-16 10:01\n{long}\n\n## user 2026-12-16 10:02\nbye\n"
        );
        let p = passages(&body);
        assert!(p.len() >= 3, "{p:?}");
        for (a, b) in &p {
            assert!(body[*a..*b].chars().count() <= PASSAGE_CHARS * 2);
        }
        let joined: String = p.iter().map(|(a, b)| &body[*a..*b]).collect();
        assert_eq!(joined.trim(), body.trim());
        assert_eq!(cut(vec![3.0, 4.0, 12.0], 2), vec![0.6, 0.8]);
        assert_eq!(fuse(&[vec![1, 2, 3], vec![3, 1]]), vec![1, 3, 2]);
    }

    #[test]
    fn embeds_and_finds_by_meaning() {
        let (conn, mut cfg, _d) = crate::memory::tests::setup();
        cfg.memory.embed_url = fake_server();
        let env = cfg.environments[0].clone();
        for (title, body) in [
            ("Tarifs", "Le skin doré coûte 400 robux dans la boutique."),
            (
                "Tours de piste",
                "Une course dure trois tours; la vitesse max est 80.",
            ),
        ] {
            crate::memory::write(
                &conn,
                &cfg,
                &env,
                &crate::memory::WriteNote {
                    note: title.into(),
                    game: None,
                    body: body.into(),
                    author: "user".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let r = embed_pending(&conn, &cfg, &env, Duration::from_secs(30)).unwrap();
        assert_eq!((r.notes, r.pending), (2, 0), "{r:?}");
        // Nothing to do the second time.
        let r = embed_pending(&conn, &cfg, &env, Duration::from_secs(30)).unwrap();
        assert_eq!(r.notes, 0);
        let near = nearest(
            &conn,
            &cfg,
            &env,
            "note",
            "combien pour acheter un objet ? (price)",
            1,
        );
        let title: String = conn
            .query_row(
                "SELECT title FROM memory_note WHERE id = ?1",
                [near[0].ref_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(title, "Tarifs");
        // Recalled with a message that shares none of its words; and first in a search.
        let hits = recall(
            &conn,
            &cfg,
            &env,
            "combien pour acheter (price) ?",
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            hits.first().map(|h| h.note.title.as_str()),
            Some("Tarifs"),
            "{hits:?}"
        );
        let q = crate::memory::Query {
            text: "acheter".into(),
            limit: 5,
            ..Default::default()
        };
        assert_eq!(
            search(&conn, &cfg, &env, &q).unwrap()[0].note.title,
            "Tarifs"
        );
        let st = status(&conn, &cfg, &env).unwrap();
        assert!(
            st.reachable && st.installed == Some(true) && st.notes == 2,
            "{st:?}"
        );
        // Off, or no server: nothing, silently.
        cfg.memory.embed_url = "http://127.0.0.1:9".into();
        assert!(nearest(&conn, &cfg, &env, "note", "prix", 3).is_empty());
        cfg.memory.semantic = false;
        assert!(nearest(&conn, &cfg, &env, "note", "prix", 3).is_empty());
    }
}

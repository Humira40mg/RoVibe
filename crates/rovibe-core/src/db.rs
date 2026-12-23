//! SQLite in WAL mode. Several processes (window, CLI calls, one MCP server per agent) share the file;
//! writers use `BEGIN IMMEDIATE` and a busy timeout instead of a daemon.

use std::path::Path;
use std::time::Duration;

use anyhow::Context;
use rusqlite::Connection;

/// Schema migrations, applied in order. `PRAGMA user_version` stores how many have run.
/// Never edit a released migration: append a new one.
const MIGRATIONS: &[&str] = &[
    // 1 — full schema of plan §4.
    r#"
CREATE TABLE game (
  id INTEGER PRIMARY KEY,
  slug TEXT UNIQUE NOT NULL,
  name TEXT NOT NULL,
  environment TEXT NOT NULL,
  folder_name TEXT NOT NULL,            -- the {game} part of the environment's folder templates
  folders TEXT,                         -- JSON: per-game folder overrides {"code": "/abs/path", …}
  repo_path TEXT,
  universe_id INTEGER,
  place_id INTEGER,
  world_path TEXT,
  notes TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE agent (
  id INTEGER PRIMARY KEY,
  game_id INTEGER REFERENCES game(id) ON DELETE SET NULL,
  claude_session_id TEXT UNIQUE,
  name TEXT, task TEXT, cwd TEXT, worktree TEXT,
  state TEXT NOT NULL DEFAULT 'working'
    CHECK (state IN ('working','waiting','done','blocked','failed','stopped')),
  waiting_for TEXT, last_message TEXT,
  started_at INTEGER, updated_at INTEGER, ended_at INTEGER
);

CREATE TABLE lock (
  resource TEXT PRIMARY KEY CHECK (resource IN ('studio','gpu')),
  holder_agent INTEGER REFERENCES agent(id) ON DELETE SET NULL,
  holder_label TEXT NOT NULL,
  game_id INTEGER REFERENCES game(id) ON DELETE SET NULL,
  owner_pid INTEGER NOT NULL,
  owner_starttime INTEGER NOT NULL,
  acquired_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  max_until INTEGER NOT NULL,
  timer_unit TEXT
);

CREATE TABLE lock_queue (
  id INTEGER PRIMARY KEY,
  resource TEXT NOT NULL CHECK (resource IN ('studio','gpu')),
  holder_label TEXT NOT NULL,
  holder_agent INTEGER,
  game_id INTEGER,
  owner_pid INTEGER,
  owner_starttime INTEGER,
  ttl_s INTEGER NOT NULL,
  enqueued_at INTEGER NOT NULL
);

CREATE TABLE studio_session (
  id INTEGER PRIMARY KEY,
  game_id INTEGER REFERENCES game(id) ON DELETE SET NULL,
  kind TEXT CHECK (kind IN ('world','scratch','cloud')),
  file_path TEXT, studio_id TEXT,
  opened_at INTEGER, closed_at INTEGER, outcome TEXT
);

CREATE TABLE world_backup (
  id INTEGER PRIMARY KEY,
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  path TEXT NOT NULL, size_bytes INTEGER, sha256 TEXT,
  created_at INTEGER NOT NULL
);

CREATE TABLE asset (
  id INTEGER PRIMARY KEY,
  kind TEXT NOT NULL CHECK (kind IN ('model','sfx','music','voice','texture','image','vfx','animation')),
  name TEXT NOT NULL,
  description TEXT, keywords TEXT, style TEXT,
  environment TEXT NOT NULL,
  file_path TEXT NOT NULL,
  sha256 TEXT UNIQUE NOT NULL,
  original_path TEXT,
  preview_paths TEXT,
  duration_ms INTEGER, polycount INTEGER, width INTEGER, height INTEGER,
  recipe TEXT,
  license TEXT, origin_tool TEXT, origin_prompt TEXT, origin_seed TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE VIRTUAL TABLE asset_fts USING fts5(
  name, description, keywords, style, origin_prompt,
  content='asset', content_rowid='id',
  tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER asset_ai AFTER INSERT ON asset BEGIN
  INSERT INTO asset_fts(rowid, name, description, keywords, style, origin_prompt)
  VALUES (new.id, new.name, new.description, new.keywords, new.style, new.origin_prompt);
END;
CREATE TRIGGER asset_ad AFTER DELETE ON asset BEGIN
  INSERT INTO asset_fts(asset_fts, rowid, name, description, keywords, style, origin_prompt)
  VALUES ('delete', old.id, old.name, old.description, old.keywords, old.style, old.origin_prompt);
END;
CREATE TRIGGER asset_au AFTER UPDATE ON asset BEGIN
  INSERT INTO asset_fts(asset_fts, rowid, name, description, keywords, style, origin_prompt)
  VALUES ('delete', old.id, old.name, old.description, old.keywords, old.style, old.origin_prompt);
  INSERT INTO asset_fts(rowid, name, description, keywords, style, origin_prompt)
  VALUES (new.id, new.name, new.description, new.keywords, new.style, new.origin_prompt);
END;

CREATE TABLE asset_game (
  asset_id INTEGER NOT NULL REFERENCES asset(id) ON DELETE CASCADE,
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  PRIMARY KEY (asset_id, game_id)
);

CREATE TABLE asset_upload (
  id INTEGER PRIMARY KEY,
  asset_id INTEGER NOT NULL REFERENCES asset(id) ON DELETE CASCADE,
  game_id INTEGER REFERENCES game(id) ON DELETE SET NULL,
  universe_id INTEGER,
  roblox_asset_id INTEGER NOT NULL,
  permission TEXT NOT NULL DEFAULT 'unknown'
    CHECK (permission IN ('unknown','granted','pending','not_needed')),
  uploaded_at INTEGER
);

CREATE TABLE generation_override (
  id INTEGER PRIMARY KEY,
  tool TEXT, query TEXT,
  justification TEXT NOT NULL,
  agent TEXT,
  created_at INTEGER NOT NULL,
  used_at INTEGER
);

CREATE TABLE gateway_instance (       -- MCP servers started by `rovibe gateway` (plan §6.4)
  id INTEGER PRIMARY KEY,
  server TEXT NOT NULL,
  pid INTEGER NOT NULL,
  starttime INTEGER NOT NULL,
  gateway_pid INTEGER NOT NULL,
  vram_mb INTEGER,
  started_at INTEGER NOT NULL,
  stopped_at INTEGER
);

CREATE TABLE stat_point (
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  metric TEXT NOT NULL,
  day TEXT NOT NULL,
  breakdown TEXT NOT NULL DEFAULT '',
  value REAL,
  status TEXT,
  fetched_at INTEGER,
  PRIMARY KEY (game_id, metric, day, breakdown)
);

CREATE TABLE annotation (
  id INTEGER PRIMARY KEY,
  game_id INTEGER REFERENCES game(id) ON DELETE CASCADE,
  day TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('publish','ad_campaign','thumbnail','update','other')),
  text TEXT
);

CREATE TABLE journal (
  id INTEGER PRIMARY KEY,
  at INTEGER NOT NULL,
  actor TEXT NOT NULL,
  game_id INTEGER,
  action TEXT NOT NULL,
  detail TEXT
);
CREATE INDEX journal_at ON journal(at);
"#,
    // 2 — language of each game's code (plan §6.5): unset, luau or roblox-ts.
    r#"
ALTER TABLE game ADD COLUMN language TEXT CHECK (language IN ('luau','roblox-ts'));
"#,
    // 3 — launcher instances started by `studio switch`, stopped once Studio is closed.
    r#"
CREATE TABLE launcher (
  pid INTEGER NOT NULL,
  starttime INTEGER NOT NULL,
  started_at INTEGER NOT NULL
);
"#,
    // 4 — asset library (plan §6.3): files indexed in place (`stored = 0`) are never deleted by RoVibe.
    r#"
ALTER TABLE asset ADD COLUMN stored INTEGER NOT NULL DEFAULT 1;
CREATE INDEX asset_kind ON asset(kind);
CREATE UNIQUE INDEX asset_upload_once ON asset_upload(asset_id, roblox_asset_id);
"#,
    // 5 — agents (plan §5): how each one runs (`claude-bg` id or tmux session) and its model.
    r#"
ALTER TABLE agent ADD COLUMN backend TEXT NOT NULL DEFAULT 'claude-bg';
ALTER TABLE agent ADD COLUMN handle TEXT;
ALTER TABLE agent ADD COLUMN model TEXT;
CREATE UNIQUE INDEX agent_name ON agent(name);
CREATE INDEX agent_game ON agent(game_id);
"#,
    // 6 — game memory (plan §6.6): index of the Markdown vault. The notes are the source of truth.
    r#"
CREATE TABLE memory_note (
  id INTEGER PRIMARY KEY,
  environment TEXT NOT NULL,
  path TEXT NOT NULL,                    -- relative to the vault, '/' separated, without .md
  title TEXT NOT NULL,
  game TEXT, kind TEXT, tags TEXT, files TEXT, assets TEXT,
  body TEXT NOT NULL DEFAULT '',
  updated TEXT, author TEXT,
  generated INTEGER NOT NULL DEFAULT 0,  -- written by `memory scan`
  mtime INTEGER NOT NULL, size INTEGER NOT NULL,
  UNIQUE (environment, path)
);
CREATE INDEX memory_note_game ON memory_note(environment, game);
CREATE VIRTUAL TABLE memory_fts USING fts5(
  title, tags, body,
  content='memory_note', content_rowid='id',
  tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER memory_ai AFTER INSERT ON memory_note BEGIN
  INSERT INTO memory_fts(rowid, title, tags, body) VALUES (new.id, new.title, new.tags, new.body);
END;
CREATE TRIGGER memory_ad AFTER DELETE ON memory_note BEGIN
  INSERT INTO memory_fts(memory_fts, rowid, title, tags, body) VALUES ('delete', old.id, old.title, old.tags, old.body);
END;
CREATE TRIGGER memory_au AFTER UPDATE ON memory_note BEGIN
  INSERT INTO memory_fts(memory_fts, rowid, title, tags, body) VALUES ('delete', old.id, old.title, old.tags, old.body);
  INSERT INTO memory_fts(rowid, title, tags, body) VALUES (new.id, new.title, new.tags, new.body);
END;
CREATE TABLE memory_link (
  src INTEGER NOT NULL REFERENCES memory_note(id) ON DELETE CASCADE,
  target TEXT NOT NULL,                  -- as written, without alias or heading
  dst INTEGER REFERENCES memory_note(id) ON DELETE SET NULL,
  PRIMARY KEY (src, target)
);
CREATE INDEX memory_link_dst ON memory_link(dst);
"#,
    // 7 — stats (plan §7): who wrote an annotation and which memory note it comes from; last fetch per game.
    r#"
ALTER TABLE annotation ADD COLUMN note TEXT;
ALTER TABLE annotation ADD COLUMN author TEXT;
ALTER TABLE annotation ADD COLUMN created_at INTEGER;
CREATE INDEX annotation_game ON annotation(game_id, day);
CREATE TABLE stat_fetch (
  game_id INTEGER PRIMARY KEY REFERENCES game(id) ON DELETE CASCADE,
  fetched_at INTEGER NOT NULL,
  points INTEGER NOT NULL DEFAULT 0,
  errors TEXT                            -- JSON {metric: message} for metrics that failed
);
"#,
    // 8 — a studio lock unused for `idle_s` seconds (no Studio tool call by its agent) is released.
    r#"
ALTER TABLE lock ADD COLUMN last_used_at INTEGER;
ALTER TABLE lock ADD COLUMN idle_s INTEGER NOT NULL DEFAULT 0;
"#,
    // 9 — a colour per game (#rrggbb; NULL: picked from the slug), shown on its tiles and in the sidebar.
    r#"
ALTER TABLE game ADD COLUMN color TEXT;
"#,
    // 10 — archived agents: out of the sidebar's list, under its "Archived" fold (NULL: not archived).
    r#"
ALTER TABLE agent ADD COLUMN archived_at INTEGER;
"#,
    // 11 — live stats (live.rs): the batches games send, and what RoVibe computes from them.
    r#"
CREATE TABLE live_batch (
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  server TEXT NOT NULL,                  -- the Roblox server (JobId)
  seq INTEGER NOT NULL,                  -- the server's batch number: (server, seq) is stored once
  t REAL NOT NULL,
  received_at INTEGER NOT NULL,
  source TEXT NOT NULL,                  -- queue | record
  events INTEGER NOT NULL,
  dropped INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (game_id, server, seq)
);
CREATE INDEX live_batch_t ON live_batch(game_id, t);
CREATE TABLE live_server (
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  server TEXT NOT NULL,
  place_id INTEGER,
  place_version INTEGER,
  first_t REAL NOT NULL,
  last_t REAL NOT NULL,
  players INTEGER NOT NULL,              -- at last_t
  PRIMARY KEY (game_id, server)
);
CREATE TABLE live_ccu (
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  minute INTEGER NOT NULL,               -- unix time / 60
  server TEXT NOT NULL,
  players INTEGER NOT NULL,              -- the server's latest count in that minute
  t REAL NOT NULL,
  PRIMARY KEY (game_id, minute, server)
);
CREATE TABLE live_player (
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  user_id INTEGER NOT NULL,
  first_seen REAL NOT NULL,              -- start of the first session RoVibe knows of
  last_seen REAL NOT NULL,
  PRIMARY KEY (game_id, user_id)
);
CREATE INDEX live_player_first ON live_player(game_id, first_seen);
CREATE TABLE live_session (
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  server TEXT NOT NULL,
  user_id INTEGER NOT NULL,
  start REAL NOT NULL,
  end REAL,                              -- NULL: still playing, or the server stopped without saying
  PRIMARY KEY (game_id, server, user_id, start)
);
CREATE INDEX live_session_start ON live_session(game_id, start);
CREATE INDEX live_session_user ON live_session(game_id, user_id, start);
CREATE TABLE live_event (
  id INTEGER PRIMARY KEY,
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  t REAL NOT NULL,
  user_id INTEGER NOT NULL,
  kind TEXT NOT NULL,                    -- event | onboarding | funnel | economy | progress
  name TEXT,                             -- event name, funnel, currency, progression path
  step INTEGER,                          -- funnel step, level
  label TEXT,                            -- step name, + / - (economy), start/complete/fail
  value REAL,
  extra TEXT                             -- funnel attempt id, transaction type
);
CREATE INDEX live_event_t ON live_event(game_id, t);
CREATE TABLE live_poll (
  game_id INTEGER PRIMARY KEY REFERENCES game(id) ON DELETE CASCADE,
  polled_at INTEGER NOT NULL,
  ok_at INTEGER,
  error TEXT
);
"#,
    // 12 — who held the studio lock when a Studio session was opened (cloud sessions are reported
    // before an upload would erase their work, drift.rs).
    r#"
ALTER TABLE studio_session ADD COLUMN holder TEXT;
"#,
    // 13 — messages the orchestrator gave an agent while it was working (Discord bot, orchestrator.rs):
    // delivered as soon as its turn ends.
    r#"
CREATE TABLE agent_outbox (
  id INTEGER PRIMARY KEY,
  agent_id INTEGER NOT NULL REFERENCES agent(id) ON DELETE CASCADE,
  text TEXT NOT NULL,
  created_at INTEGER NOT NULL
);
"#,
    // 14 — whether a Studio session on the cloud place may have changed the place on Roblox (drift.rs):
    // saved there, or open to tools RoVibe does not see. Earlier sessions count as changed.
    r#"
ALTER TABLE studio_session ADD COLUMN changed INTEGER NOT NULL DEFAULT 1;
"#,
    // 15 — the Live module version each server runs (batches carry it), to tell when the published game
    // still runs an older module than the one in its code folder (instrument.rs).
    r#"
ALTER TABLE live_server ADD COLUMN module_version INTEGER;
"#,
    // 16 — players' feedback (Feedback module, feedback.rs): what they wrote, how it was sorted (by
    // the developer or an agent), the reply and its reward, and when the game handed the reply over.
    r#"
CREATE TABLE feedback (
  id INTEGER PRIMARY KEY,
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  fid TEXT NOT NULL,                     -- the id the game gave it
  user_id INTEGER NOT NULL,
  name TEXT,                             -- the player's name when they wrote it
  kind TEXT NOT NULL,                    -- bug | suggestion | praise | other
  text TEXT NOT NULL,
  t REAL NOT NULL,
  server TEXT,
  status TEXT NOT NULL DEFAULT 'new',    -- new | read | replied | ignored
  summary TEXT,                          -- triage: a neutral summary, read instead of the text
  category TEXT,                         -- triage: a short topic (shop, lag, boats…)
  priority INTEGER,                      -- triage: 1 (urgent) .. 3 (low)
  note TEXT,                             -- triage: what to do about it
  triaged_by TEXT,
  draft TEXT,                            -- an agent's reply waiting for the developer's yes
  draft_reward_name TEXT,
  draft_reward_amount REAL,
  drafted_by TEXT,
  reply_id TEXT,
  reply TEXT,
  reward_name TEXT,
  reward_amount REAL,
  replied_at INTEGER,
  replied_by TEXT,
  delivered_at REAL,
  UNIQUE (game_id, fid)
);
CREATE INDEX feedback_by_time ON feedback (game_id, t);
CREATE TABLE feedback_rewards (
  game_id INTEGER PRIMARY KEY REFERENCES game(id) ON DELETE CASCADE,
  catalog TEXT NOT NULL,                 -- JSON: [{name, max?, description?}]
  t REAL NOT NULL
);
"#,
    // 17 — Live 3, games with several servers or places (a lobby sending players to a match): the place a
    // stay's player was teleported from (such a stay continues the one before it, live.rs sessions_cte),
    // and the places of the game its servers list (to tell which ones send no live data).
    r#"
ALTER TABLE live_session ADD COLUMN came_from INTEGER;
CREATE TABLE live_place (
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  place_id INTEGER NOT NULL,
  name TEXT,
  listed_t REAL NOT NULL,                -- last batch that listed it
  PRIMARY KEY (game_id, place_id)
);
"#,
    // 18 — several holders per lock (`[locks] studio_holders`, `gpu_holders`): one row per holder, keyed
    // by its owner process; each Studio session remembers the lock owner that opened it, so every
    // holder has its own Studio place.
    r#"
CREATE TABLE lock_new (
  id INTEGER PRIMARY KEY,
  resource TEXT NOT NULL CHECK (resource IN ('studio','gpu')),
  holder_agent INTEGER REFERENCES agent(id) ON DELETE SET NULL,
  holder_label TEXT NOT NULL,
  game_id INTEGER REFERENCES game(id) ON DELETE SET NULL,
  owner_pid INTEGER NOT NULL,
  owner_starttime INTEGER NOT NULL,
  acquired_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  max_until INTEGER NOT NULL,
  timer_unit TEXT,
  last_used_at INTEGER,
  idle_s INTEGER NOT NULL DEFAULT 0,
  UNIQUE (resource, owner_pid, owner_starttime)
);
INSERT INTO lock_new (resource, holder_agent, holder_label, game_id, owner_pid, owner_starttime, acquired_at,
                      expires_at, max_until, timer_unit, last_used_at, idle_s)
  SELECT resource, holder_agent, holder_label, game_id, owner_pid, owner_starttime, acquired_at, expires_at,
         max_until, timer_unit, last_used_at, idle_s FROM lock;
DROP TABLE lock;
ALTER TABLE lock_new RENAME TO lock;
ALTER TABLE studio_session ADD COLUMN owner_pid INTEGER;
ALTER TABLE studio_session ADD COLUMN owner_starttime INTEGER;
"#,
    // 19 — memory v2 (memory.rs, team.rs): the employee an agent works as, dated facts (a note's
    // `status`), how often notes are read or recalled, and the word-for-word archive of past sessions
    // (`_equipe/<employee>/archives/*.txt`, indexed like the notes: the files are the source of truth).
    // Every note is read again once, to pick up `status`.
    r#"
ALTER TABLE agent ADD COLUMN employee TEXT;
ALTER TABLE memory_note ADD COLUMN status TEXT;
ALTER TABLE memory_note ADD COLUMN reads INTEGER NOT NULL DEFAULT 0;
ALTER TABLE memory_note ADD COLUMN recalls INTEGER NOT NULL DEFAULT 0;
ALTER TABLE memory_note ADD COLUMN last_used INTEGER;
UPDATE memory_note SET mtime = 0;
CREATE TABLE memory_archive (
  id INTEGER PRIMARY KEY,
  environment TEXT NOT NULL,
  path TEXT NOT NULL,                    -- relative to the vault, '/' separated, with .txt
  employee TEXT,                         -- folder under _equipe (`_commun`: agents without one)
  game TEXT,
  session TEXT,
  mtime INTEGER NOT NULL, size INTEGER NOT NULL,
  body TEXT NOT NULL,
  UNIQUE (environment, path)
);
CREATE VIRTUAL TABLE memory_archive_fts USING fts5(
  body, content='memory_archive', content_rowid='id',
  tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER memory_archive_ai AFTER INSERT ON memory_archive BEGIN
  INSERT INTO memory_archive_fts(rowid, body) VALUES (new.id, new.body);
END;
CREATE TRIGGER memory_archive_ad AFTER DELETE ON memory_archive BEGIN
  INSERT INTO memory_archive_fts(memory_archive_fts, rowid, body) VALUES ('delete', old.id, old.body);
END;
CREATE TRIGGER memory_archive_au AFTER UPDATE ON memory_archive BEGIN
  INSERT INTO memory_archive_fts(memory_archive_fts, rowid, body) VALUES ('delete', old.id, old.body);
  INSERT INTO memory_archive_fts(rowid, body) VALUES (new.id, new.body);
END;
"#,
    // 20 — the team (team.rs): the mission a session works on (`missions/<id>` of its employee), and
    // the agents of the old one-agent-per-task list, which the window removes once (agents::retire_legacy).
    r#"
ALTER TABLE agent ADD COLUMN mission TEXT;
ALTER TABLE agent ADD COLUMN legacy INTEGER NOT NULL DEFAULT 0;
UPDATE agent SET legacy = 1 WHERE employee IS NULL;
"#,
    // 21 — search by meaning (semantic.rs): one vector per memory note or archive passage (a byte
    // range of the archive), keyed by a hash of the text it stands for and by model (`name@dims`).
    r#"
CREATE TABLE memory_vec (
  id INTEGER PRIMARY KEY,
  environment TEXT NOT NULL,
  source TEXT NOT NULL CHECK (source IN ('note','archive')),
  ref_id INTEGER NOT NULL,               -- memory_note.id or memory_archive.id
  start INTEGER NOT NULL DEFAULT 0,      -- passage of an archive: byte range of its body
  end INTEGER NOT NULL DEFAULT 0,
  hash INTEGER NOT NULL,
  model TEXT NOT NULL,
  vec BLOB NOT NULL                      -- little-endian f32, length 1
);
CREATE INDEX memory_vec_lookup ON memory_vec (environment, model, source, ref_id);
"#,
    // 22 — the asset reserve (assets.rs): a mood and a verdict per asset (`kept`, `review`, `rejected`:
    // rejected ones are never offered again), the asset it is a new version of, who wrote its description
    // (`agent`, `user`, `auto` = guessed by the background inventory), how often it was reused; one vector
    // per asset for search by meaning; and the generation tools seen making assets (the guard watches them).
    // The word index gains the mood.
    r#"
ALTER TABLE asset ADD COLUMN mood TEXT;
ALTER TABLE asset ADD COLUMN verdict TEXT CHECK (verdict IN ('kept','review','rejected'));
ALTER TABLE asset ADD COLUMN variant_of INTEGER REFERENCES asset(id) ON DELETE SET NULL;
ALTER TABLE asset ADD COLUMN described_by TEXT CHECK (described_by IN ('agent','user','auto'));
ALTER TABLE asset ADD COLUMN auto_tried_at INTEGER;
ALTER TABLE asset ADD COLUMN uses INTEGER NOT NULL DEFAULT 0;
ALTER TABLE asset ADD COLUMN last_used_at INTEGER;
UPDATE asset SET described_by = 'user' WHERE coalesce(description, '') <> '';
DROP TRIGGER asset_ai;
DROP TRIGGER asset_ad;
DROP TRIGGER asset_au;
DROP TABLE asset_fts;
CREATE VIRTUAL TABLE asset_fts USING fts5(
  name, description, keywords, style, origin_prompt, mood,
  content='asset', content_rowid='id',
  tokenize = 'unicode61 remove_diacritics 2'
);
CREATE TRIGGER asset_ai AFTER INSERT ON asset BEGIN
  INSERT INTO asset_fts(rowid, name, description, keywords, style, origin_prompt, mood)
  VALUES (new.id, new.name, new.description, new.keywords, new.style, new.origin_prompt, new.mood);
END;
CREATE TRIGGER asset_ad AFTER DELETE ON asset BEGIN
  INSERT INTO asset_fts(asset_fts, rowid, name, description, keywords, style, origin_prompt, mood)
  VALUES ('delete', old.id, old.name, old.description, old.keywords, old.style, old.origin_prompt, old.mood);
END;
CREATE TRIGGER asset_au AFTER UPDATE ON asset BEGIN
  INSERT INTO asset_fts(asset_fts, rowid, name, description, keywords, style, origin_prompt, mood)
  VALUES ('delete', old.id, old.name, old.description, old.keywords, old.style, old.origin_prompt, old.mood);
  INSERT INTO asset_fts(rowid, name, description, keywords, style, origin_prompt, mood)
  VALUES (new.id, new.name, new.description, new.keywords, new.style, new.origin_prompt, new.mood);
END;
INSERT INTO asset_fts(asset_fts) VALUES ('rebuild');
CREATE TABLE asset_vec (
  asset_id INTEGER PRIMARY KEY REFERENCES asset(id) ON DELETE CASCADE,
  hash INTEGER NOT NULL,
  model TEXT NOT NULL,
  vec BLOB NOT NULL                      -- little-endian f32, length 1
);
CREATE TABLE asset_tool (
  tool TEXT PRIMARY KEY,                 -- Claude tool name, e.g. mcp__mcpctl__sfx-gen__generate_sfx
  kind TEXT NOT NULL,
  prompt_arg TEXT,                       -- the argument that describes what is made
  made INTEGER NOT NULL DEFAULT 0,
  last_at INTEGER
);
"#,
    // 23 — archived games (games.rs): hidden from the window's list, their team and memory kept.
    r#"
ALTER TABLE game ADD COLUMN archived_at INTEGER;
"#,
    // 24 — players' errors (live.rs): script errors the Live module counts on the game's servers, one row
    // per error, script and UTC day.
    r#"
CREATE TABLE live_error (
  game_id INTEGER NOT NULL REFERENCES game(id) ON DELETE CASCADE,
  day INTEGER NOT NULL,                  -- UTC day number (unix time / 86400)
  message TEXT NOT NULL,
  script TEXT NOT NULL,                  -- full name of the script, `?` when unknown
  trace TEXT,                            -- first line of the stack trace
  count INTEGER NOT NULL,
  servers INTEGER NOT NULL DEFAULT 1,    -- batches it came in (a rough count of servers)
  first_t REAL NOT NULL,
  last_t REAL NOT NULL,
  PRIMARY KEY (game_id, day, script, message)
);
"#,
    // 25 — employees write to each other (teamtalk.rs): a question and its answer are one row.
    // `colleague_turn`: colleagues, not the user, started the session's current turn.
    r#"
CREATE TABLE team_message (
  id INTEGER PRIMARY KEY,
  env TEXT NOT NULL,                     -- environment of the team
  from_slug TEXT NOT NULL,
  from_agent INTEGER REFERENCES agent(id) ON DELETE SET NULL,  -- the session that wrote it
  to_slug TEXT NOT NULL,
  to_agent INTEGER REFERENCES agent(id) ON DELETE SET NULL,    -- the session that read it
  game TEXT,
  text TEXT NOT NULL,
  ask INTEGER NOT NULL,                  -- 1: a question, the answer goes back
  created_at INTEGER NOT NULL,
  delivered_at INTEGER,
  delivered_via TEXT,                    -- prompt | turn | wait
  answer TEXT,
  answered_at INTEGER,
  answered_via TEXT,                     -- tool | turn | failed
  answer_seen_at INTEGER,
  answer_seen_via TEXT,                  -- prompt | turn | wait
  waiter_at INTEGER                      -- last sign of the tool call that waits for the answer
);
CREATE INDEX team_message_to ON team_message(env, to_slug, delivered_at);
CREATE INDEX team_message_from ON team_message(env, from_slug, created_at);
ALTER TABLE agent ADD COLUMN colleague_turn INTEGER NOT NULL DEFAULT 0;
"#,
    // 26 — the permission mode a session was last seen in (its hooks say it): waking it keeps it.
    r#"
ALTER TABLE agent ADD COLUMN permission_mode TEXT;
"#,
    // 27 — who owns the game on Roblox (ownership.rs): its assets are uploaded in that name.
    r#"
ALTER TABLE game ADD COLUMN owner_type TEXT CHECK (owner_type IN ('user','group'));
ALTER TABLE game ADD COLUMN owner_id INTEGER;
ALTER TABLE game ADD COLUMN owner_at INTEGER;             -- when Roblox said it
"#,
];

/// Opens the database, sets the connection pragmas and runs pending migrations.
pub fn open(path: &Path) -> anyhow::Result<Connection> {
    let conn = Connection::open(path).with_context(|| format!("opening {}", path.display()))?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

/// In-memory database with the full schema (tests).
pub fn open_in_memory() -> anyhow::Result<Connection> {
    let conn = Connection::open_in_memory()?;
    configure(&conn)?;
    migrate(&conn)?;
    Ok(conn)
}

fn configure(conn: &Connection) -> anyhow::Result<()> {
    conn.busy_timeout(Duration::from_secs(5))?;
    // journal_mode returns a row, so it cannot go through execute_batch on every SQLite build.
    let _mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
    Ok(())
}

pub fn schema_version(conn: &Connection) -> anyhow::Result<usize> {
    Ok(conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? as usize)
}

pub fn latest_version() -> usize {
    MIGRATIONS.len()
}

fn migrate(conn: &Connection) -> anyhow::Result<()> {
    let current = schema_version(conn)?;
    if current > MIGRATIONS.len() {
        anyhow::bail!(
            "the database is at schema version {current} but this RoVibe only knows {}; update RoVibe",
            MIGRATIONS.len()
        );
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(current) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)
            .with_context(|| format!("migration {}", i + 1))?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_and_reopens() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.db");
        let c = open(&path).unwrap();
        assert_eq!(schema_version(&c).unwrap(), latest_version());
        let mode: String = c
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        drop(c);
        let c = open(&path).unwrap(); // second open must not re-run migrations
        assert_eq!(schema_version(&c).unwrap(), latest_version());
    }

    #[test]
    fn fts_follows_asset_rows() {
        let c = open_in_memory().unwrap();
        c.execute(
            "INSERT INTO asset (kind,name,description,environment,file_path,sha256,created_at,updated_at)
             VALUES ('sfx','Porte grinçante','vieille porte en bois','e','/x.ogg','abc',0,0)",
            [],
        )
        .unwrap();
        let n: i64 = c
            .query_row(
                "SELECT count(*) FROM asset_fts WHERE asset_fts MATCH 'grincante'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "remove_diacritics must fold accents");
        c.execute("UPDATE asset SET name='Door creak' WHERE sha256='abc'", [])
            .unwrap();
        let n: i64 = c
            .query_row(
                "SELECT count(*) FROM asset_fts WHERE asset_fts MATCH 'creak'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn lock_resources_are_constrained() {
        let c = open_in_memory().unwrap();
        let bad = c.execute(
            "INSERT INTO lock (resource,holder_label,owner_pid,owner_starttime,acquired_at,expires_at,max_until)
             VALUES ('printer','x',1,1,0,0,0)",
            [],
        );
        assert!(bad.is_err());
    }
}

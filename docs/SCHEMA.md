# Database schema

SQLite file: `~/.local/share/rovibe/rovibe.db`, WAL mode, `foreign_keys = ON`, 5 s busy timeout.
Migrations live in `crates/rovibe-core/src/db.rs` (`MIGRATIONS`) and are applied in order on every open;
`PRAGMA user_version` records how many ran. A released migration is never edited: new ones are appended.

| Table | Purpose | Phase |
|---|---|---|
| `game` | Game registry: slug, name, environment, `folder_name` (the `{game}` of folder templates), per-game folder overrides (JSON), repo, universe/place ids, world file, notes | 1 |
| `journal` | Every action on games, Studio, locks and uploads: time, actor (`user`, `system`, `agent:<id>`), action, JSON detail | 1 |
| `agent` | Agent sessions (Claude Code background sessions): game, task, state, waiting reason, last message | 4 |
| `lock`, `lock_queue` | `studio` / `gpu` locks: one row per holder (several when `[locks] studio_holders` / `gpu_holders` > 1, migration 18), owner pid + `/proc` start time, expiry, hard cap, systemd timer unit; FIFO queue | 2, 18 |
| `studio_session`, `world_backup` | What Studio has open and for whom (`holder`: who held the studio lock, migration 12; `owner_pid` + `owner_starttime`: that lock's owner, so each holder has its own place, migration 18); timestamped world backups | 2, 12, 18 |
| `asset`, `asset_fts`, `asset_game`, `asset_upload` | Asset library (files live in the environment's library folders), FTS5 index kept in sync by triggers, links to games, Roblox uploads and permission state; mood, verdict, version of, who described it, reuse count (migration 22) | 3, 22 |
| `asset_vec`, `asset_tool` | Vectors of the assets for search by meaning; generation tools seen making assets (the guard watches them) | 22 |
| `generation_override` | "Generate anyway" tickets of the anti-regeneration barrier | 3 |
| `gateway_instance` | MCP servers started by `rovibe gateway` (pid + start time, VRAM), used by `liberer_vram` | 3 |
| `memory_note`, `memory_fts`, `memory_link` | Index of the game memory vault (the Markdown files are the source of truth): one row per note with its front matter and body, file mtime and size; FTS5 over title, tags and body (triggers); wikilinks with their resolved target (`dst`, NULL when no note matches yet) | 5 |
| `memory_vec` | Vectors of search by meaning (notes and archive passages) | 21 |
| `memory_archive`, `memory_archive_fts` | Session transcripts of `_equipe/*/archives/` and `_commun/archives/` (environment, path, employee, game, session, text), FTS5 for `memory_recall` | 19 |
| `agent_outbox` | Messages the Discord orchestrator gave a Claude Code background agent while it was working, delivered when its turn ends ([DISCORD.md](DISCORD.md)) | 13 |
| `stat_point`, `annotation`, `stat_fetch` | Daily Open Cloud analytics values per game, metric, day and breakdown (`AcquisitionSource=Search`…) with their status (empty, `Projected` or `NotStatisticallySignificant`); chart annotations; the last fetch of each game and the series that failed | 6 |

Migration 4 (phase 3) adds `asset.stored` (`0` = file indexed in place in a game folder, never deleted by
RoVibe; `1` = copy owned by the library), an index on `asset.kind`, and makes `(asset_id, roblox_asset_id)` unique
in `asset_upload`.

Migration 5 (phase 4) adds `agent.backend` (`claude-bg` or `tmux`), `agent.handle` (what `claude attach` or
`tmux attach-session -t` take) and `agent.model`, makes agent names unique, and indexes `agent.game_id`.
`agent.claude_session_id` is recorded by the first hook of the session (hooks name the agent with `--agent <id>`).

Migration 6 (phase 5) adds the memory index. `memory_note.path` is the note's path in the vault without `.md`
(unique per environment); `files` and `assets` are JSON arrays; `generated` marks notes written by the module scan.
Notes are re-read when their mtime or size changes; `rovibe memory sync --rebuild` drops and rebuilds an
environment's rows.

Migration 7 (phase 6) adds `annotation.note` (the memory note it is about), `annotation.author` and
`annotation.created_at`, an index on `annotation.game_id`, and `stat_fetch` (`fetched_at`, number of points,
`errors` as a JSON object metric → message). `stat_point` keeps the latest value of each day: a fetch replaces the
days it reads again. Funnels are stored as one snapshot of the last 28 days per fetch day.

Migration 19 (memory v2) adds `agent.employee` (the `_equipe/` folder of the employee the agent works as),
`memory_note.status` (`outdated` for replaced facts), `reads`, `recalls` and `last_used` (how often a note is read
or recalled), and the archive index. Employees themselves are files, not rows.

Migration 20 (the team) adds `agent.mission` (the `missions/<id>` folder of the employee that the session works
on) and `agent.legacy`, set on every agent of the old one-agent-per-task list (no employee). The window deletes
those once (`rovibe agent retire-old`): the Team page replaces that list.

Migration 21 (search by meaning) adds `memory_vec`: one vector per memory note or archive passage (`source`,
`ref_id`, byte range `start`/`end` of the archive), keyed by a hash of the embedded text and by model
(`embeddinggemma@256`), stored as little-endian `f32` ([MEMORY.md](MEMORY.md#search-by-meaning)).

Migration 22 (the asset reserve) adds to `asset`: `mood`, `verdict` (`kept`, `review`, `rejected`), `variant_of`,
`described_by` (`agent`, `user`, `auto` = guessed by the inventory; existing descriptions become `user`),
`auto_tried_at`, `uses` and `last_used_at`. The word index is rebuilt with the mood. `asset_vec` holds one vector per
asset (same model key as `memory_vec`), `asset_tool` the MCP tools seen making assets ([ASSETS.md](ASSETS.md)).

Migration 25 (employees talk to each other) adds `team_message`: one row per message, with its answer, the sessions on
both sides, and how each half was handed over; `agent.colleague_turn` marks a turn started by a colleague
([TEAM.md](TEAM.md#employees-talk-to-each-other)). Migration 26 adds `agent.permission_mode`, the mode a session was
last seen in: waking it keeps it. Migration 27 adds `game.owner_type` (`user`, `group`), `owner_id` and `owner_at`: who
owns the game on Roblox and when Roblox said it ([CLOUD.md](CLOUD.md#whose-assets)).

The exact columns are in the migration source; `sqlite3 ~/.local/share/rovibe/rovibe.db .schema` prints them.

Configuration is not in the database: environments, agent settings, the Studio launcher and gateway servers are in
`~/.config/rovibe/config.toml`. API keys are in neither (system keyring, or a mode-600 file: [STATS.md](STATS.md)).

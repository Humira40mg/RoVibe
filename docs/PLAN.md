# RoVibe — Plan (phase 0)

> Status: **approved on 2026-12-05** (decisions in §11). Phase 1 done, waiting for validation before phase 2.
> Working name in the original brief was "Atelier"; the project is now called **RoVibe** (binary `rovibe`).

RoVibe is a local, keyboard-first control room for solo Roblox development driven by several Claude Code agents.
One window holds the agents' terminals, the shared Studio/GPU locks, a personal asset library, game stats and the
MCP servers. Target machine: Arch Linux, Qtile, 16 GB RAM, 8 GB VRAM (laptop GPU).

Hard constraints carried over from the brief:

- Native GUI (no Electron, Tauri or webview), **< ~150 MB RSS idle** for the window, a few MB for the CLI and MCP server.
- **Only the human can publish to players.** No agent-reachable path may produce a `Published` place version.
- No permanent daemon unless justified. No aggressive polling. Nothing redraws or polls when hidden.
- Never invent an API: every external API used below was checked against current official docs (links in §12).
  Items still marked **TO VERIFY** need a real test on the machine and are scheduled in a phase.

---

## 1. What exploration found

### 1.1 The machine

| Item | Finding | Consequence |
|---|---|---|
| **mcpctl** (the author's local MCP gateway, Rust, ~2.4 kLOC, ratatui) | TUI + CLI (`list`, `enable`, `disable`, `run`, `passerelle`) + **gateway** (`mcpctl serve`). The gateway exposes every manifest-declared MCP as `<mcp>__<tool>`, starts servers on first call, stops them after N idle minutes, and has 4 meta tools: `lister_mcp`, `demarrer_mcp`, `arreter_mcp`, `logs_mcp`. Every tool call goes through `Gateway::call_tool` (`src/gateway.rs`). The git repo has no commit yet. | mcpctl stays untouched. RoVibe ships **its own gateway** (`rovibe gateway`), a separate version of this design integrated in the app, compatible with the same `manifest.json` format (§6.4). |
| `liberer_vram` | **Not an mcpctl tool.** It is a tool of the `voix` server only. `sfx-gen` has `unload_model`, `yue2` is one-shot. Each Claude session runs its **own** gateway, so `arreter_mcp` only stops that session's children. | RoVibe's gateway records every server instance it starts in its DB, so a global "free VRAM" (`rovibe gateway free-vram`) can stop every GPU-heavy instance across all sessions (§6.4). |
| mcpctl servers | `sfx-gen` (Stable Audio 3, ~6 GB), `voix` (Qwen3-TTS, ~5 GB), `yue2` (songs, ~5.3 GB), plus non-GPU servers. `roblox-studio` and `blender` are **direct** (connected to Claude without the gateway). | Generation through `blender__generate_3d` and Studio `generate_mesh` bypasses the gateway: a Claude Code `PreToolUse` hook covers them (§6.3). |
| Games | `~/Roblox/` (an external drive) holds 5 game folders. They are **asset/work folders**: no Rojo project, no Git repo. One game already keeps an `asset_ids.json` with uploaded Roblox IDs; another has Blender generator scripts and FBX exports. | `repo_path` must be optional in the game registry; Rojo is supported but not required. A bulk importer (`rovibe assets import <dir>`) seeds the library from these folders and existing ID files. |
| TuxBlox | Installed **only as a user Flatpak**: `net.tuxblox.TuxBlox` 3.12.15.3 (`~/.tuxblox` does not exist). The official docs only describe the script install in `~/.tuxblox`. | Launcher command = `flatpak run net.tuxblox.TuxBlox --open-file …` (configurable). Where `studio-mcp` lives inside the Flatpak, and whether the sandbox can read the worlds folder: **TO VERIFY** in phase 2. |
| `~/.claude` | Claude Code 2.1.145. `~/.claude/agents` **does not exist yet** (the checker / playtester / 3D artist / audio sub-agents of the brief are still to be written); one skill exists (`sfx-generation`). | Sub-agent definitions become a small deliverable of phase 4. Hooks are installed by `rovibe setup hooks`. |
| Toolchain | `tmux` and `gh` installed. **Not installed:** rojo, rokit, wally, selene, stylua, lune. Session type: **X11** (Qtile). | Rojo stays optional; `rovibe game add` detects it when present. X11 keeps notifications and window behaviour simple. |
| GUI libraries | `gtk4` 4.24.2, `libadwaita` 1.10.0, `gstreamer` 1.28.9 installed. **`vte4` is missing.** | Run `sudo pacman -S vte4` before phase 1. |

### 1.2 Verified external facts (and corrections to the brief)

- **Studio MCP** (official, create.roblox.com/docs/studio/mcp): every tool takes `studio_id`; `list_roblox_studios`
  returns name, Studio instance id and place id (local files: name only). **`save_place` = File › Save**: for a local
  `.rbxl/.rbxlx` it writes the file, for a cloud place it creates a new *saved* cloud version; it **never publishes**.
  It fails on a never-saved place. No open/close/switch tool exists. → answers the brief's "TO VERIFY".
- **TuxBlox launcher** (tuxblox.net/docs/advanced/command-line/launcher): `--launch-studio`, `--open-file <path>`
  (`.rbxl/.rbxlx/.rbxm/.rbxmx`), `roblox-studio:…` links, plus `--watch-launch studio` (stays alive while Studio runs —
  useful to know when Studio exited). Studio MCP under TuxBlox: `claude mcp add roblox-studio --scope user -- ~/.tuxblox/studio-mcp`
  (no `~` expansion in most clients). Studio must already be open with a place loaded.
- **Place publishing** (verified phase 7): `PATCH https://apis.roblox.com/assets/v1/assets/{placeId}`, multipart with
  a `request` part `{"assetId","assetType":"Place","published":false|true}` and the file as `fileContent`
  (`application/octet-stream` for `.rbxl`, `application/xml` for `.rbxlx`), header `x-api-key`; it returns an
  operation polled at `GET /assets/v1/operations/{id}` until `response.revisionId`. The older
  `POST /universes/v1/{u}/places/{p}/versions?versionType=` endpoint is marked beta and is not used. **Permissions
  are split**: universe-places *write* saves without publishing, universe *publish* publishes; keys must be created
  from a user account (group keys cannot). Places containing EditableImage, EditableMesh, PartOperation (unions),
  SurfaceAppearance or BaseWrap
  **cannot** be uploaded through Open Cloud — `rovibe` must detect and report this instead of failing silently
  (phase 7: Roblox's error message is shown as is; see `docs/PUBLISH.md`).
- **Analytics Query API**: `POST https://apis.roblox.com/analytics-query-api/v1/universes/{id}/metrics`, scope
  `universe.analytics:read`, async operations (`202` + `path`, poll until `done`). Each data point has a `status`:
  `Valid`, `Projected` or `NotStatisticallySignificant`. History: **1468 days** for engagement/retention/RFY,
  28 days for performance. Exact metric names: see §7.
- **Asset permissions**: the official privacy page documents granting a universe through Creator Dashboard only;
  no Open Cloud grant endpoint is documented. **TO VERIFY** in phase 3 (check the Open Cloud reference again; until
  then RoVibe tracks the permission state and opens the right Creator Dashboard page).
- **Claude Code background sessions** (code.claude.com/docs/en/agent-view): `claude --bg "<prompt>"` starts a session
  run by Claude Code's own supervisor; `claude agents --json [--all] [--cwd <path>]` lists them with `id`, `cwd`,
  `state` (`working`, `blocked`, `done`, `failed`, `stopped`) and `waitingFor`; `claude attach <id>`, `claude logs`,
  `claude stop`, `claude respawn`. Dispatched sessions move to their own git worktree under `.claude/worktrees/`
  before editing. Sessions survive the terminal being closed.
- **Claude Code hooks**: `Notification` (matchers incl. `permission_prompt`, `idle_prompt`, `agent_needs_input`,
  `agent_completed`), `Stop` (has `last_assistant_message`), `SessionStart`, `SessionEnd`, `PreToolUse`; stdin JSON
  always carries `session_id`, `cwd`, `hook_event_name`. Exit code 2 blocks a `PreToolUse` call and feeds stderr back.

---

## 2. Toolkit comparison and recommendation

The deciding criterion is the quality of embedded terminals.

| | **GTK4 + libadwaita + VTE** | egui (+ egui_term) | iced (+ iced_term) | Slint |
|---|---|---|---|---|
| Embedded terminal | **VTE**, the engine of GNOME Terminal/Ptyxis: full xterm/VT compatibility, true colour, mouse, IME, hyperlinks, search, selection, scrollback on disk, a11y. Battle-tested for 20 years. | `egui_term` wraps `alacritty_terminal`: good emulation, but rendering, IME, selection and links are thin, single maintainer. | `iced_term` (alacritty_terminal): young, same gaps. | No terminal widget: would have to be written. |
| Idle CPU | Retained mode, redraws only on change; GTK stops frame clock when unmapped. | Immediate mode; fine in reactive mode but every terminal output triggers a full repaint. | Retained-ish, OK. | Retained, very good. |
| Audio | GStreamer (`gstreamer-rs`, playbin), loaded lazily. | Needs rodio/cpal. | rodio/cpal. | rodio/cpal. |
| Images / galleries | `GridView` with recycled rows + `gdk::Texture`, native. | Manual. | Manual. | Good. |
| Charts | Cairo drawing on `DrawingArea` (own ~500 lines; no plotting dep). | egui_plot (good). | plotters backend. | Manual. |
| Tiling WM / keyboard | Single resizable window, shortcuts, `GtkShortcutController`, command palette easy. | OK. | OK. | OK. |
| Expected idle RSS* | ~45–70 MB empty window, +5–10 MB per VTE terminal (scrollback is on disk). | ~30–50 MB (wgpu) | ~40–60 MB (wgpu) | ~25–40 MB |

\*Estimates from public measurements. Phase 1 measured numbers are in `docs/MEASUREMENTS.md`. Phase 1 builds the same minimal prototype
(window + 1 terminal) in GTK4/VTE and egui/egui_term, measures RSS/PSS with 0, 1 and 3 terminals, and records the
numbers in `docs/MEASUREMENTS.md` before going further.

**Recommendation: GTK4 + libadwaita + VTE (`gtk4` 0.11, `libadwaita` 0.9, `vte4` 0.10).** (Phase 1 note: plain
`gtk4-rs` turned out simple enough for this window, so `relm4` is not used; one dependency less.)
VTE is the only option whose terminal is as good as a dedicated terminal emulator, which is where you spend your day;
the RAM difference with egui is a few tens of MB and fits the 150 MB budget. Renderer: default GL renderer; if idle
RSS is too high on the NVIDIA driver, `GSK_RENDERER=cairo` is a measured fallback.

---

## 3. Architecture

### 3.1 Cargo workspace

```
rovibe/
├── crates/
│   ├── rovibe-core/      # DB, migrations, config, games, locks, assets, stats, studio. No GUI dep.
│   ├── rovibe-mcp/       # MCP server (rmcp 3.x, stdio) + the RoVibe gateway — thin layers over rovibe-core
│   ├── rovibe-cli/       # binary `rovibe`: all subcommands + `rovibe mcp`. No GUI dep.
│   └── rovibe-gtk/       # binary `rovibe-app`: the window (gtk4, libadwaita, vte4, gstreamer)
├── docs/
└── packaging/            # .desktop, icon, systemd user units, PKGBUILD
```

**Two binaries**, so the CLI and MCP server never link GTK: `rovibe` (CLI + MCP, target < 5 MB RSS) and
`rovibe-app` (window). `rovibe` with no argument `exec`s `rovibe-app`. A CI test runs `ldd target/release/rovibe`
and fails if `libgtk`, `libadwaita`, `libvte`, `libgstreamer` or `libwayland` appears.

Main dependencies (kept minimal): `rusqlite` (bundled, FTS5), `serde`/`toml`/`serde_json`, `clap`, `rmcp` 3.x
(server + client features), `ureq` (blocking HTTP, rustls) rather than reqwest/tokio in the CLI, `sha2`,
`directories`, `notify-rust` (desktop notifications over D-Bus, no GTK), `secret-service`/`keyring` for API keys.
The GUI adds `gtk4`, `libadwaita`, `vte4`, `gstreamer`. Release profile: `lto = true`,
`codegen-units = 1`, `panic = "abort"`, `strip = true` (same as mcpctl).

### 3.2 No daemon: how time-based actions happen

Coordination between processes goes through **SQLite in WAL mode** (`~/.local/share/rovibe/rovibe.db`) with
`BEGIN IMMEDIATE` transactions; every CLI/MCP call first runs `reap()` (expire locks, recover dead owners).

The one thing that needs a clock is "kill Studio when the lock expires, even if nobody calls RoVibe".
Instead of a daemon, **`lock acquire` schedules a transient systemd user timer**:
`systemd-run --user --unit rovibe-lock-<id> --on-active=<ttl> rovibe lock reap`. `lock renew` and `lock release`
re-arm or cancel it (`systemctl --user stop rovibe-lock-<id>.timer`). Zero resident process, exact timing, survives
RoVibe being closed. When the window is open it also reaps on its 1-second status-bar tick (only while visible).

### 3.3 Environments: where things are saved (validated 2026-12-05)

An **environment** is the place on disk where RoVibe saves your work: a root folder plus the subfolders used for
code, assets, worlds, backups, captures and exports. You choose them in the UI with a folder picker
(`GtkFileDialog`) and switch the active environment from the sidebar header. Games belong to an environment.
This is separate from MCP servers (§3.5) and from agent launch settings (below).

```toml
[[environment]]
name = "roblox"
root = "~/Roblox"

[environment.folders]        # relative to root (or absolute); {game} is expanded
game     = "{game}"           # a game's own folder (existing folders are adopted as they are)
code     = "{game}/code"      # Rojo/Git repo when there is one
worlds   = "{game}/worlds"    # world.rbxl and scratch copies
backups  = "{game}/worlds/backups"
captures = "{game}/captures"
exports  = "{game}/exports"
library  = "_library"         # shared asset library of this environment

[environment.library_kinds]  # subfolders of `library`, one per asset kind
model = "models"; sfx = "sfx"; music = "music"; voice = "voices"
texture = "textures"; image = "images"; vfx = "vfx"; animation = "animations"
```

- The asset library stores files **in the environment's library folders with readable names**
  (`_library/sfx/door-creak-01.ogg`), not in a hidden store; the DB keeps a SHA-256 per file to deduplicate.
  Previews go to `_library/.previews/`.
- Every folder is editable per game (e.g. a game whose code lives in `~/Documents/GitHub/my-game`).
- CLI: `rovibe env add|list|show|use`, `rovibe env set-folder <env> <key> <path>`, `rovibe game add --env <env>`.
- Agent launch settings (Claude args, model, extra env vars) are a simple `[agents]` section with per-game
  overrides — not part of environments.

### 3.4 Window layout (mock-up)

```
┌ RoVibe ─ env: roblox ▾ ───────────────────────────────────────────────── Ctrl+K palette ┐
│ GAMES               │ [Agents] [Assets] [Stats] [Studio & locks] [MCP Control]          │
│ ▾ boat-game         │ ┌ boat-ui ● ┬ boat-sfx ◐ ┬ rhythm-1 ✓ ┐                          │
│    ● boat-ui        │ │ claude (VTE terminal, attached to background session)          │
│    ◐ boat-sfx  🔒S  │ │ > _                                                            │
│ ▾ rhythm-game       │ │                                                                │
│    ✓ rhythm-1       │ │                                                                │
│ ▸ factory-game      │ │                                                                │
│ ▸ survival-game     │ └────────────────────────────────────────────────────────────────┘
│ + game   + agent    │  split: Ctrl+Shift+E / O     next/prev: Ctrl+Tab / Alt+1..9      │
├─────────────────────┴──────────────────────────────────────────────────────────────────┤
│ Studio: boat-sfx (boat-game) 11:42 left │ GPU: free │ queue: rhythm-1→studio │ VRAM 6.7/8 │
└────────────────────────────────────────────────────────────────────────────────────────┘
● working  ◐ waiting for me  ✓ done  ✗ blocked/failed      🔒S holds Studio  🔒G holds GPU
```

Dark libadwaita theme. Everything reachable by keyboard: `Ctrl+K` command palette (fuzzy, lists every action),
`Alt+1..9` agents, `Ctrl+1..5` tabs, `/` search in the gallery. Hidden tabs are unmapped: no redraw, no query.


### 3.5 Adding an MCP server from a folder (requested on 2026-12-05)

In the MCP Control tab, **"Add MCP server…"** opens a folder picker; the same exists as
`rovibe mcp-servers add <folder> [--name N] [--mode dispo|auto|direct]`.

1. If the folder has a `manifest.json` (same format as mcpctl), RoVibe validates it and shows it.
2. Otherwise RoVibe detects the project type and pre-fills a manifest for you to review:
   Python (`pyproject.toml` with an `mcp` dependency and a script entry point, or a `server.py` using `FastMCP`;
   command taken from `.venv/bin/…`), Node (`package.json` `bin`/`main` with `@modelcontextprotocol/sdk`),
   Rust (`Cargo.toml` with `rmcp`; command = the release binary). Name, env vars and VRAM estimate are editable.
   Nothing is guessed silently: unknown layouts open the manifest editor empty.
3. **Test before saving**: RoVibe starts the server once, runs `initialize` + `tools/list` with a 30 s timeout,
   shows the tool list (or the stderr if it fails), then stops it.
4. On confirmation it writes `manifest.json` into the folder and registers the folder in RoVibe's own gateway
   config (`[[mcp_server]]` in `config.toml`), with its mode (`dispo`, `auto`, `direct`). The server then appears in
   `rovibe gateway` like the others. Your existing mcpctl is not touched.
5. Removing a server from the UI only unregisters the folder; files are never deleted.

---

## 4. Database schema (SQLite, WAL, `PRAGMA user_version` migrations)

```sql
-- environments live in config.toml, games reference them by name
CREATE TABLE game (
  id INTEGER PRIMARY KEY, slug TEXT UNIQUE NOT NULL, name TEXT NOT NULL,
  environment TEXT NOT NULL,       -- environment name from config.toml (§3.3)
  folder_name TEXT NOT NULL,       -- the {game} part of the environment's folder templates
  folders TEXT,                    -- JSON overrides of the environment's folders for this game
  repo_path TEXT,                 -- optional Git/Rojo repo
  folder_path TEXT,               -- work folder (e.g. ~/Roblox/<game>)
  universe_id INTEGER, place_id INTEGER,
  world_path TEXT,                -- persistent world.rbxl (outside Git)
  notes TEXT, created_at INTEGER NOT NULL
);

CREATE TABLE agent (
  id INTEGER PRIMARY KEY, game_id INTEGER REFERENCES game(id),
  claude_session_id TEXT UNIQUE,  -- from `claude --bg` / hooks
  name TEXT, task TEXT, environment TEXT, cwd TEXT, worktree TEXT,
  state TEXT NOT NULL,            -- working | waiting | done | blocked | failed | stopped
  waiting_for TEXT, last_message TEXT,
  started_at INTEGER, updated_at INTEGER, ended_at INTEGER
);

CREATE TABLE lock (
  resource TEXT PRIMARY KEY CHECK (resource IN ('studio','gpu')),
  holder_agent INTEGER REFERENCES agent(id), holder_label TEXT NOT NULL,
  game_id INTEGER REFERENCES game(id),
  owner_pid INTEGER NOT NULL, owner_starttime INTEGER NOT NULL, -- /proc/<pid>/stat field 22, defeats pid reuse
  acquired_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, max_until INTEGER NOT NULL,
  timer_unit TEXT
);
CREATE TABLE lock_queue (
  id INTEGER PRIMARY KEY, resource TEXT NOT NULL, holder_label TEXT NOT NULL,
  holder_agent INTEGER, game_id INTEGER, owner_pid INTEGER, owner_starttime INTEGER,
  ttl_s INTEGER NOT NULL, enqueued_at INTEGER NOT NULL
);

CREATE TABLE studio_session (     -- what Studio has open right now, and for whom
  id INTEGER PRIMARY KEY, game_id INTEGER, kind TEXT CHECK (kind IN ('world','scratch','cloud')),
  file_path TEXT, studio_id TEXT, opened_at INTEGER, closed_at INTEGER, outcome TEXT
);
CREATE TABLE world_backup (
  id INTEGER PRIMARY KEY, game_id INTEGER NOT NULL, path TEXT NOT NULL,
  size_bytes INTEGER, sha256 TEXT, created_at INTEGER NOT NULL
);

CREATE TABLE asset (
  id INTEGER PRIMARY KEY, kind TEXT NOT NULL CHECK (kind IN
    ('model','sfx','music','voice','texture','image','vfx','animation')),
  name TEXT NOT NULL, description TEXT, keywords TEXT, style TEXT,
  environment TEXT NOT NULL,      -- the library it belongs to
  file_path TEXT NOT NULL,        -- file in the environment's library folder (source of truth)
  sha256 TEXT UNIQUE NOT NULL, original_path TEXT,
  preview_paths TEXT,             -- JSON list: thumbnails (multi-angle for 3D) or waveform PNG
  duration_ms INTEGER, polycount INTEGER, width INTEGER, height INTEGER,
  recipe TEXT,                    -- JSON: params/script/source file to recreate (VFX, animation, generations)
  license TEXT, origin_tool TEXT, origin_prompt TEXT, origin_seed TEXT,
  created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
);
CREATE VIRTUAL TABLE asset_fts USING fts5(
  name, description, keywords, style, origin_prompt, content='asset', content_rowid='id',
  tokenize = 'unicode61 remove_diacritics 2'
);                                -- + triggers to keep it in sync; an `asset_vec` table can be added later
CREATE TABLE asset_game (asset_id INTEGER, game_id INTEGER, PRIMARY KEY (asset_id, game_id));
CREATE TABLE asset_upload (
  id INTEGER PRIMARY KEY, asset_id INTEGER NOT NULL, game_id INTEGER, universe_id INTEGER,
  roblox_asset_id INTEGER NOT NULL,
  permission TEXT CHECK (permission IN ('unknown','granted','pending','not_needed')),
  uploaded_at INTEGER
);
CREATE TABLE generation_override (  -- "generate anyway" tickets for the anti-regeneration barrier
  id INTEGER PRIMARY KEY, tool TEXT, query TEXT, justification TEXT NOT NULL,
  agent TEXT, created_at INTEGER, used_at INTEGER
);

CREATE TABLE stat_point (
  game_id INTEGER, metric TEXT, day TEXT,       -- day = 'YYYY-MM-DD' UTC
  breakdown TEXT NOT NULL DEFAULT '',           -- e.g. 'AcquisitionSource=Home' or ''
  value REAL, status TEXT,                      -- Valid | Projected | NotStatisticallySignificant | NULL
  fetched_at INTEGER, PRIMARY KEY (game_id, metric, day, breakdown)
);
CREATE TABLE annotation (
  id INTEGER PRIMARY KEY, game_id INTEGER, day TEXT NOT NULL,
  kind TEXT CHECK (kind IN ('publish','ad_campaign','thumbnail','update','other')), text TEXT
);

CREATE TABLE journal (            -- every agent action on Studio, locks, uploads
  id INTEGER PRIMARY KEY, at INTEGER NOT NULL, actor TEXT NOT NULL,  -- 'agent:<id>' | 'user' | 'system'
  game_id INTEGER, action TEXT NOT NULL, detail TEXT  -- JSON
);
```

Files: `~/.local/share/rovibe/{rovibe.db, assets/<sha[0:2]>/<sha>.<ext>, previews/, worlds/<game>/world.rbxl,
worlds/<game>/backups/, scratch/}`. Config: `~/.config/rovibe/config.toml` (no secrets). Secrets: system keyring
(Secret Service), fallback `~/.config/rovibe/secrets.toml` created `0600` and refused if permissions are wider.

---

## 5. Agents

**Recommendation: use Claude Code's native background sessions instead of tmux.** Since the brief was written,
Claude Code gained exactly what tmux was going to provide:

- `rovibe agent start --game X --task "…" [--env E]` runs `claude --bg` in the game's repo/folder with the
  environment's args and env vars (`ROVIBE_GAME`, `ROVIBE_AGENT`). Claude's supervisor keeps the session alive
  when RoVibe closes, and moves it to its own worktree under `.claude/worktrees/` before editing — which covers
  "worktree if another agent already works on that game" for Git repos.
- The embedded VTE terminal runs `claude attach <id>`. Closing a tab only detaches. Reopening RoVibe re-attaches.
- States: Claude Code hooks call `rovibe agent hook` (reads the hook JSON on stdin, updates the `agent` row in
  < 5 ms): `SessionStart` → working, `Notification` (`permission_prompt`, `idle_prompt`, `agent_needs_input`) →
  waiting + desktop notification, `Stop` → done (keeps `last_assistant_message` as the one-line summary),
  `SessionEnd` → stopped. The window reconciles with `claude agents --json` only when the Agents tab or sidebar is
  visible, at most every 10 s, and on focus.
- Fallback kept behind a config switch: plain `claude` inside a `tmux` session (`tmux new -d`, VTE runs
  `tmux attach`), for the day the background-session interface changes (its on-disk files are documented as unstable,
  so RoVibe only uses the CLI and the hooks).

Hooks are installed by `rovibe setup hooks` into `~/.claude/settings.json` (merged, backed up first, idempotent).
TO VERIFY in phase 4: worktree behaviour on games without a Git repo, and what `claude --bg` does with `--model` and
`--permission-mode`.

---

## 6. Locks, studio-switch, asset library

### 6.1 Locks (`studio`, `gpu`)

`rovibe lock acquire <res> --game X --ttl 15m [--wait 10m]`, `renew [--ttl]`, `release`, `status`, `break` (user only,
from the UI or with `--i-am-human` on a TTY). Rules:

- FIFO queue; `acquire --wait` blocks (sleeping on a short back-off, not busy-polling) until first in line.
- Owner = the agent's `rovibe mcp` process (it lives exactly as long as the Claude session); recorded as
  pid + `/proc` start time. A dead owner is reaped on the next call or by the window.
- Hard cap per lock (`max_until`, default 60 min) even with renewals, so a looping agent cannot keep Studio forever.
- Expiry of `studio`: `save_place` attempt (10 s timeout) → `SIGTERM` to the Studio process tree → `SIGKILL`
  after 15 s. Expiry of `gpu`: `rovibe gateway free-vram` (§6.4).
- Every transition is written to `journal` and shown in the status bar.
- Several holders (added 2026-12-16): `[locks] studio_holders` / `gpu_holders` (default 1, up to 8, set in the window
  or `rovibe lock holders`). One `lock` row per holder; each studio holder has its own Studio window and session
  (`studio_session.owner_*`), and two never open the same world (docs/STUDIO.md).

### 6.2 `studio switch`

`rovibe studio switch --game X (--world | --scratch | --cloud [--version N])`, also an MCP tool returning `studio_id`:

1. Check the caller holds `studio`.
2. Ask the Studio MCP what is open: RoVibe is itself an **MCP client** of `studio-mcp` (rmcp client over stdio,
   spawned on demand, closed afterwards). If another place is open: `save_place`, then close Studio.
3. Open the target with the configured launcher (`flatpak run net.tuxblox.TuxBlox --open-file <path>` —
   TO VERIFY; `--scratch` first copies `world.rbxl` to `scratch/<game>-<ts>.rbxl`, deleted on release).
4. Poll `list_roblox_studios` with back-off (max 120 s) until the expected place name/place id shows up;
   if Studio lands on the start page or the wrong place, retry once, then fail with a clear message.
5. Return `studio_id`.

End of the world owner's session (`lock release` or expiry): `save_place`, timestamped backup (keep N = 10),
**size check (warn at 80 MB, refuse upload over 100 MB)**, Open Cloud class check (§1.2), then upload as
**Saved** if the game has an agent API key.

Cloud variant (`--cloud`): `roblox-studio:1+task:EditPlace+universeId:U+placeId:P` passed to the launcher (verified
on 2026-12-05: Studio opens the place in Edit mode in ~16 s and reports its place and universe ids; revisions are not
supported until verified).

Verified on the target laptop (2026-12-05): the launcher's sandbox sees only the home folder, so files elsewhere
are passed with flatpak `--file-forwarding` (`@@ path @@`, as TuxBlox's `.desktop` files do); opening a world takes
~15 s; Studio reports only the file name of the open place; `save_place` returns a text summary followed by a JSON
item; an imported place builds with `rojo build` (Rojo 7.7); Studio's processes run `RobloxStudioBeta.exe` (matched as a whole argument, never as a substring); transient
user timers work.

### 6.3 Asset library and the anti-regeneration barrier

- Import copies the file into the content-addressed store (dedup by SHA-256), generates the mandatory preview
  (audio: waveform PNG decoded in Rust with `symphonia`; images: downscaled PNG; 3D: Blender headless renders from
  4 angles with Workbench/CPU so it never needs the GPU lock), and indexes text in FTS5.
- Search: FTS5 `bm25` over name/description/keywords/style/generation prompt + filters (kind, style, duration range,
  game). No embeddings now; an optional `asset_vec` table can be added later without schema changes elsewhere.
- Gallery: `GridView` with recycled cells; thumbnails decoded on demand into an LRU cache bounded in bytes
  (default 48 MB). Detail pane: big preview, GStreamer playback with waveform and cursor, edit fields, link to game,
  copy Roblox asset ID, delete. Room is left for a 3D viewer later.
- `rovibe assets backup <file.tar.zst>` / `restore` (DB snapshot via `VACUUM INTO` + asset files). Phase 7 adds
  `rovibe backup now|list|restore|timer`: database, `config.toml` and memory vaults (libraries on request), pruned
  automatic archives, a daily timer, and a safety archive before every restore (`docs/BACKUP.md`).

**Where the barrier lives — decision (2026-12-05): inside RoVibe's own gateway (§6.4), plus a Claude Code hook for
the two direct servers.**

- Every generation tool exposed by `rovibe gateway` (`sfx-gen__generate_sfx`, `voix__generer`, `yue2__*`, …; the list
  of generator tools is configurable per server) goes through one `call_tool` function. For those tools the gateway
  (a) adds `force: bool` and `justification: string` to the exposed schema, (b) searches the library in-process before
  forwarding, (c) if close candidates exist and `force` is not set, returns them as the tool result instead of
  generating, (d) strips `force`/`justification` before forwarding, (e) after success registers the output files in
  the library with tool, prompt, seed and the justification.
- `blender__generate_3d` and Studio `generate_mesh`/`generate_material` are direct MCPs and bypass the gateway.
  A `PreToolUse` hook (matcher on those tool names) runs `rovibe assets guard`; to generate anyway the agent calls the
  RoVibe MCP tool `assets_override(query, justification)`, which records a ticket valid for one call / 10 minutes.

### 6.4 RoVibe gateway (separate from mcpctl)

Decision (2026-12-05): **leave the existing mcpctl as it is and build a separate gateway integrated in RoVibe.**
`rovibe gateway` is part of the `rovibe` binary (no GUI libraries) and reuses mcpctl's proven design:

- one MCP connection per Claude session, servers exposed as `<server>__<tool>` (64-char limit with hash suffix);
- servers declared by `manifest.json` (same format as mcpctl, so existing manifests work unchanged), registered
  in `config.toml` (`[[mcp_server]] folder = …, mode = "dispo"|"auto"|"direct"`), or added from a folder (§3.5);
- started on first call, stopped after N idle minutes, tool lists cached on disk so nothing has to run to list them;
- meta tools: `lister_mcp`, `demarrer_mcp`, `arreter_mcp`, `logs_mcp`, plus **`liberer_vram`** (global: every
  instance is recorded in the DB with pid + start time, so it can stop GPU-heavy servers of all sessions);
- the anti-regeneration barrier and auto-registration of generations built in (§6.3), and GPU-heavy servers
  require the `gpu` lock (acquired automatically on start, released when they stop);
- stderr of each server captured to `~/.local/state/rovibe/logs/<server>.log` (rotation at 5 MB).

`rovibe setup mcp` registers `rovibe` (tools) and `rovibe-gateway` in Claude Code. Switching your sessions from
mcpctl to the RoVibe gateway is your call: RoVibe shows the command but never removes mcpctl from your Claude config.

### 6.5 Importing a legacy Studio project (requested on 2026-12-05)

Games built directly in Studio (no Rojo, no TypeScript) can be brought in **without touching the original**:

1. **Source.** A local `.rbxl` / `.rbxlx`. A cloud-only place must first be saved to a file from Studio
   (File > Save to File, or `save_place` on a place opened from disk). Open Cloud has an asset-delivery endpoint
   (`asset-delivery-api/v1/assetId/{id}`) but it is not documented for place files and their versions: TO VERIFY in
   phase 2, and not relied on.
2. **Mechanical extraction** — `rovibe game import-place <file> --name "<Game>" [--env E]`, pure Rust with
   `rbx_binary` / `rbx_xml` 3.0 (rbx-dom, the library Rojo itself uses): every `Script` / `LocalScript` /
   `ModuleScript` becomes `.server.luau` / `.client.luau` / `.luau` under `code/src/<Service>/…`, nested scripts
   become `init.*.luau` folders, and a `default.project.json` maps the services. Everything that is not code (parts,
   terrain, models, UI) stays in `worlds/world.rbxl`, a copy of the original with its scripts emptied, so Rojo
   syncs code on top of it. The original file is copied read-only to `worlds/backups/original-<ts>.rbxl`.
   Script properties that a file cannot express (`Disabled`/`Enabled`, `RunContext`, attributes, tags) go into
   `*.meta.json`. A report lists what was not handled (name clashes, scripts inside packages, linked sources).
3. **Restructure by an agent, on the copy.** RoVibe starts an agent in the new `code/` folder with a generated
   task: tidy the layout into `ReplicatedStorage/Shared`, `ServerScriptService/Server`,
   `StarterPlayerScripts/Client`, add `--!strict` and types where safe, remove dead code, keep behaviour identical,
   commit step by step in a fresh git repo, and run the game in Studio (via `studio switch --scratch`) to check
   for errors. No conversion to TypeScript: the game stays in **Luau**.
4. **Language per game.** `game.language = "luau" | "roblox-ts"` (new column, `luau` for imported games).
   The user has no TypeScript skill yet, so RoVibe **ships one**: `templates/skills/roblox-ts/SKILL.md`
   (project layout, `rbxtsc`, `@rbxts/*` packages, Rojo mapping, what does not translate from Luau), written from
   the roblox-ts documentation, and a matching `templates/skills/luau-rojo/SKILL.md`. Skills are installed
   **per project**, never in `~/.claude/skills`:
   - a `roblox-ts` game gets `.claude/skills/roblox-ts/` and its tooling (`package.json`, `tsconfig.json`,
     `rbxtsc -w` task);
   - a `luau` game gets `.claude/skills/luau-rojo/` and a `CLAUDE.md` line "Luau only, managed with Rojo; never
     roblox-ts, npm or `.ts` files". The TypeScript skill simply does not exist there.
   - Safety net for skills installed elsewhere later (user scope or plugins): config lists them
     (`[agents] typescript_skills`, `typescript_plugins`) and the Luau game's `.claude/settings.json` gets
     `skillOverrides: { "<skill>": "off" }` plus a deny rule `Skill(<skill>)`, or
     `enabledPlugins: { "<plugin>@<marketplace>": false }` for a plugin (`skillOverrides` does not reach plugins).
   - `rovibe game set-language <game> luau|roblox-ts` rewrites these files; RoVibe only touches files it wrote
     (marked with a header) and shows a diff for anything else.

Phase: extraction (step 2) and the per-game language files (step 4) land in phase 2 next to `studio switch`,
because the scratch copy is needed to test the result; the agent task (step 3) uses `agent start` from phase 4,
and can be run by hand before that.

### 6.6 Game memory: a linked knowledge vault (requested on 2026-12-05)

Long-term memory shared by every agent and every game, so "copy the shop from that other game" can be answered
by looking things up instead of guessing.

- **Storage: a plain Markdown vault, Obsidian-compatible.** `<environment root>/_memory/` (a folder key like the
  others): one folder per game plus `_shared/`. One note per *system* (shop, data saving, round loop…),
  *module*, *asset set*, *decision* or *lesson*, with YAML front matter (`game`, `kind`, `files`, `assets`,
  `tags`, `updated`) and `[[wikilinks]]` between notes. Open the folder as a vault in Obsidian and its graph view,
  backlinks and search work as-is; RoVibe does not need Obsidian installed or running.
- **Index in RoVibe:** the vault is indexed into SQLite (`memory_note` + FTS5, `memory_link` for links and
  backlinks), refreshed on file change (mtime scan on each call, inotify in the window). Notes stay the source of
  truth; the index can be rebuilt at any time.
- **MCP tools for agents:** `memory_search(query, game?, kind?)`, `memory_read(note)` (with outgoing links and
  backlinks), `memory_related(note, depth?)` (graph neighbourhood), `memory_write(note, …)` (create/update with the
  required front matter; the agent's label and date are recorded; deleting stays a user action).
  Agent instructions: search memory before building a system; record what was built, where, and why when done.
- **Seeding without effort:**
  - `import-place` (§6.5) and a scan of existing Rojo projects write one note per script module with its
    `require()` graph as links: a real dependency map of each game, kept up to date by `rovibe memory scan`.
  - The asset library (§6.3) links assets to the games and notes that use them.
  - Stats annotations (§7) link to the update note they describe.
- **In the window:** a "Memory" page with search, the note, its links and backlinks, and a small graph of the
  neighbourhood (GTK drawing, no web view). "Open in Obsidian" uses the `obsidian://open?vault=…&file=…` link.
- **Optional Obsidian integration:** when the official Obsidian CLI (desktop 1.12+, needs the app running) is
  present, RoVibe can use it to open notes; nothing depends on it.
- **Not a neural network:** the "graph" is links between notes, as in Obsidian. Semantic search with local
  embeddings is possible later (needs a small local model and the `gpu` lock), and is off by default.

What it opens up: reuse of whole systems across games with their dependencies and assets; spotting the same
system written twice and proposing a shared package; lessons recorded once and seen by every agent (pitfalls,
API limits); linking updates to their effect on retention; a briefing injected at the start of every agent
session (`SessionStart` hook: the game's index note and recent decisions).

---

## 7. Stats

Daily fetch by a **systemd user timer** (`rovibe-stats.timer`, `OnCalendar=daily`, `Persistent=true`) running
`rovibe stats fetch --all`; also on window start if the last fetch is older than 24 h. No resident process.
Each fetch re-queries the last 35 days (values can move from `Projected` to `Valid`) and upserts into `stat_point`.

Indicators per game and per day (names verified on create.roblox.com/docs/cloud/guides/analytics/metrics):

| Dashboard tile | Metric(s) | Notes |
|---|---|---|
| Home bounce rate | `RFYDuration0To60`, `RFYDuration61To180` | already rates; RFY metrics only break down by `AgeGroupV2`, `Gender` |
| Home play-through rate | `RFYPlayThroughRate` | |
| Retention D1 / D7 / D30 | `ForwardD1Retention`, `ForwardD7Retention`, `ForwardD30Retention` | breakdown by `AcquisitionSource` available |
| Avg playtime per DAU | `AveragePlayTimeMinutesPerDAU` | |
| Avg session length | `AverageSessionLengthMinutes` | |
| DAU | `DailyActiveUsers` | |
| Traffic sources | `DailyActiveUsers` with `breakdown: ["AcquisitionSource"]`; funnel: `UniqueUsersWithPlaySessions` by `FunnelSource` | dimension values fetched once via `/dimension-values` |
| Extra RFY depth | `RFYD1Playtime`, `RFYD2To7PlayDays`, `RFYD8To28PlayDays` | optional |

Also fetched: the game's own events (`CustomEventCount` and `CustomEventSumValue` by `CustomEventName`, daily), the
economy (`EconomyTransactionAmount` by `FlowType` and `CurrencyType`), and funnels (`FunnelStepCompletionRate` by
`FunnelName` and `FunnelStep`, granularity `None`, stored as a snapshot of the last 28 days).

API (verified 2026-12-05 on create.roblox.com/docs/cloud/guides/analytics): `POST
https://apis.roblox.com/analytics-query-api/v1/universes/{id}/metrics` with `x-api-key`, body `{metric, granularity,
startTime, endTime, breakdown?, filter?, limit?}`; answer `response.values[].{breakdowns[], dataPoints[].{time, value,
status?}}`, or `202` with `done: false` and a `path` to poll with `GET`. `429` code `3000` = data-point budget
exceeded (RoVibe retries with a shorter range).

TO VERIFY on a real game: which `AcquisitionSource` values come back, real history depth served for a young game,
and the data-point budget for a 35-day × N-metric fetch.

### 7.1 Instrumentation template (requested on 2026-12-05)

Roblox only records custom events, funnels, economy and progression when the game logs them with
`AnalyticsService` (server side, published games only; not in Studio). Every game gets the same small server module,
added by RoVibe (`rovibe stats instrument`, offered at game creation and after `import-place`):

- `ServerScriptService/RoVibe/Stats` (Luau; a roblox-ts version for TS games): `Stats.event(player, name, value?,
  fields?)`, `Stats.onboarding(player, stepName)`, `Stats.funnel(player, funnel, sessionId, stepName)`,
  `Stats.earn` / `Stats.spend` (economy), `Stats.progress(player, path, level, status)`. Event names and funnel steps
  are declared in one table at the top (Roblox allows 100 custom event names: names are stable, variations go in
  custom fields); an undeclared name is refused with a warning. In Studio, calls are printed instead of sent.
- `ServerScriptService/RoVibe/StatsAuto.server`: starts the onboarding funnel (step 1 on `PlayerAdded`).
- What Roblox measures natively (retention, playtime, sessions, revenue, acquisition funnel) is not logged again.
- Each game's agents set its funnel steps and events; a short guide (`docs/INSTRUMENT.md`, also given to agents as
  a skill) says where to call what, and asks them to record what is measured in the game memory (§6.6). Updates
  recorded as memory notes (`kind: update`) become chart annotations.
- Optional: values a game saves itself in a DataStore can be read with a separate read-only key
  (`universe-datastores.objects:read`), limited to 300 requests/minute per game; off by default.

Values with status `Projected` are drawn dashed/hollow, `NotStatisticallySignificant` greyed with a "too few players"
tooltip. Annotations (publish, ad campaign, thumbnail change…) are vertical markers on every chart. Screen per game:
big tiles with 7-day and 28-day deltas, Cairo line charts with hover details, a one-sentence tooltip per indicator;
an overview screen compares all games. MCP `stats_summary(game)` returns ~10 lines of text.

> **Since December 2026** the Stats page shows only RoVibe's live stats ([LIVE.md](LIVE.md)): the Open Cloud
> analytics read-back above (fetch, daily timer, `stats_summary`) was removed, Roblox's own numbers being on the
> Creator Hub. Every live number opens a chart over 24 h to 90 days against the period before, D30 retention was
> added, and RoVibe keeps each game's Live module up to date ([STATS.md](STATS.md)).

API keys: one per purpose, never in the repo, the config or the DB (Secret Service through `secret-tool` when
available, otherwise a `0600` file in RoVibe's data folder) — `analytics` (`universe.analytics:read`), `agent-save`
(`universe-places:write`, also used by the publish dialog, see §8).

---

## 8. The publishing rule (only the human publishes)

Defence in depth, each layer tested:

1. **Code**: `rovibe-core` exposes `places::publish_saved(game, file)` only; uploads are generic over a
   `VersionKind` whose only implementation in core is `Saved` (`published: false`). The `Live` kind
   (`published: true`) lives **only in `rovibe-gtk`**, which `rovibe` (CLI + MCP) does not depend on.
2. **Credentials** (changed 2026-12): one `agent-save` key (universe-places *write*). Roblox's place publishing
   endpoint (`versionType=Published`) accepts that permission alone, so a separate passphrase-encrypted
   `live-publish` key protected nothing extra and was dropped; the publish dialog uses the same key.
3. **UI**: publishing is a keyboard action in the window (`Ctrl+Shift+P` on the selected game), with a dialog
   you confirm with one click, or a button the owner presses on Discord, which the bot passes to the window that
   started it (docs/PUBLISH.md); the world is backed up first and the publish journaled.
4. **Tests** (`tests/no_agent_publish.rs`): `cargo tree -p rovibe-cli` does not contain `rovibe-gtk`; neither the
   core/CLI/MCP sources nor the `rovibe` binary contain `"published":true` or `versionType=Published`; no CLI
   subcommand or MCP tool publishes or accepts a version type; `publish_saved` sends `"published":false`
   (checked against a local mock server).

Honest limit: agents run as your user and have a shell, so code alone cannot stop an agent from writing its own
`curl` call. Layer 2 is what closes that door: no unencrypted publish-scoped key exists on disk.

---

## 9. CLI and MCP surface

Every command supports `--json`. Exit code ≠ 0 on error, message on stderr.

```
rovibe                                   # opens the window (exec rovibe-app)
rovibe setup [hooks|timers|mcp]          # install Claude hooks, systemd units, register `rovibe mcp` in Claude Code
rovibe env add|list|show|use|set-folder
rovibe game add|list|show|edit           # --repo --folder --universe --place --world
rovibe agent start|list|attach|stop|status|hook
rovibe lock acquire|renew|release|status|break|reap
rovibe studio switch|status|close        rovibe world backup|list|restore|size
rovibe backup now|list|restore|timer
rovibe assets search|get|import|register|register-generation|guard|link|mark-uploaded|edit|rm|backup|restore
rovibe stats fetch|show|summary|annotate
rovibe publish-saved --game X [--file F] # Saved only
rovibe mcp-servers list|add|remove|test  # gateway servers, add from a folder
rovibe gateway [free-vram|status]         # the RoVibe MCP gateway (stdio)
rovibe journal [--game X] [--since 1d]
rovibe mcp                               # MCP server on stdio
```

MCP tools (server `rovibe`, rmcp 3.x, stdio). Planned names and arguments:

| Tool | Arguments | Returns |
|---|---|---|
| `game_list` / `game_show` | `game?` | registry rows |
| `lock_acquire` | `resource`, `game`, `ttl_minutes`, `wait_minutes?` | holder, expiry, queue position |
| `lock_renew` / `lock_release` / `lock_status` | `resource` | state |
| `studio_switch` | `game`, `target: world\|scratch\|cloud`, `version?` | `studio_id`, place name |
| `world_backup` | `game` | backup path, size, warnings |
| `publish_saved` | `game` | revision id (Saved) |
| `assets_search` | `query`, `kind?`, `style?`, `min_ms?`, `max_ms?`, `game?`, `limit?` | candidates with preview paths |
| `assets_get` | `id` | full record |
| `assets_register` | `file`, `kind`, `name`, `description`, `keywords`, `style?`, `license?`, `origin_*?`, `recipe?` | id |
| `assets_link_to_game` | `id`, `game` | ok |
| `assets_mark_uploaded` | `id`, `game`, `roblox_asset_id`, `permission?` | ok |
| `assets_override` | `query`, `justification` | ticket |
| `stats_summary` | `game`, `days?` | short text |
| `agent_status` | `state`, `note?` | ok (agents can report "blocked") |

Docs to produce: `docs/SCHEMA.md`, `docs/MCP_TOOLS.md` (with examples), `docs/ADD_GAME.md`, `docs/ADD_AGENT.md`,
`docs/VOICE.md`, `docs/MEASUREMENTS.md`.

---

## 10. Phases

Each phase ends with passing tests, a short demo of the commands, RSS measurements (window with 0/1/3 terminals,
`rovibe mcp` idle) and a stop for your validation.

1. **Foundation** — measured GTK4/VTE vs egui prototype; Cargo workspace; config with environments; SQLite +
   migrations; game registry (`game add/list/show`, importing the existing game folders); window layout (sidebar,
   tabs, status bar, palette) with one working VTE terminal; minimal `rovibe mcp` (`game_list`); `ldd` test.
   Requires `vte4` (`sudo pacman -S vte4`).
2. **Locks and studio-switch** — locks, queue, transient timers, reaping, Studio kill; RoVibe as Studio MCP client;
   `studio switch` for world/scratch/cloud; world backups and size checks; legacy place import (§6.5 steps 2 and 4). Real TuxBlox tests and the answers to every
   TO VERIFY of §1 and §6.2.
3. **Asset library** — store, previews, FTS5 search, MCP tools, gallery with playback, backup/restore, bulk import of
   existing folders and `asset_ids.json`; then the RoVibe gateway (§6.4) with the barrier and auto-registration, and
   the `PreToolUse` hook for direct MCPs.
4. **Agents** — `agent start` via `claude --bg`, VTE attach, hooks, states in sidebar, notifications, reconnect on
   restart, tmux fallback.
5. **Game memory** — the Markdown vault, its index, MCP tools, module/require scan, Memory page and graph,
   Obsidian links, `SessionStart` briefing (§6.6).
6. **Stats** — Open Cloud client, daily timer, history, tiles, charts with annotations and status styling,
   overview, `stats_summary`.
7. **Finishing** (done 2026-12-06) — `publish-saved` and the protected live publish dialog + `no_agent_publish` tests; MCP Control
   screen for the RoVibe gateway (servers, start/stop, logs, free VRAM, **add a server from a folder** §3.5); backups; documentation; voice (document
   Claude Code `/voice` on Linux; optional push-to-talk with local `whisper.cpp`, off by default).

---

## 11. Decisions (validated on 2026-12-05)

1. Agents run as **Claude Code background sessions** (`claude --bg` / `claude attach`), with tmux as a fallback switch. ✅
2. Lock expiry through **transient systemd user timers**, no daemon. ✅
3. Anti-regeneration barrier: **in a separate gateway integrated in RoVibe** (§6.4) rather than in the existing
   mcpctl, plus a `PreToolUse` hook for `blender` and `roblox-studio`. ✅ (changed from the proposal)
4. ~~Live-publish key encrypted with a passphrase~~: replaced by one confirmation with the save key (user's
   choice, 2026-12). ✅
5. **Environments = where things are saved** (root + subfolders for code, assets, worlds…), see §3.3; adding MCP
   servers from a folder is a separate feature (§3.5). ✅ (clarified)

---

## 12. Sources checked (2026-12-05)

- Studio MCP: https://create.roblox.com/docs/studio/mcp
- Place publishing: https://create.roblox.com/docs/cloud/guides/usage-place-publishing ·
  https://create.roblox.com/docs/reference/cloud/universes-api
- Analytics: https://create.roblox.com/docs/cloud/guides/analytics · https://create.roblox.com/docs/cloud/guides/analytics/metrics
- Asset privacy: https://create.roblox.com/docs/projects/assets/privacy
- TuxBlox: https://tuxblox.net/docs/advanced/command-line/launcher · https://tuxblox.net/docs/using-tuxblox/studio-mcp ·
  https://tuxblox.net/docs/getting-started/installing-tuxblox
- Obsidian CLI: https://obsidian.md/cli
- Claude Code: https://code.claude.com/docs/en/agent-view · https://code.claude.com/docs/en/hooks ·
  https://code.claude.com/docs/en/skills (skillOverrides) · https://code.claude.com/docs/en/settings
- rbx-dom (rbx_binary / rbx_xml 3.0.1, rbx_dom_weak 4.2.0 on crates.io, 2026-12-05) ·
  https://create.roblox.com/docs/cloud/reference/domains/assetdelivery
- Crate versions from crates.io on 2026-12-05: gtk4 0.11.5, libadwaita 0.9.2, vte4 0.10.0, relm4 0.11.0,
  rusqlite 0.43.0, rmcp 3.12.1, gstreamer 0.25.4, clap 4.6.10.

# Measurements

Reproduce with `scripts/measure.sh` (X11 session, `xdotool`). It starts the window, opens 0, 1 and 3 terminals
with Ctrl+Shift+T, prints RSS and PSS (`/proc/<pid>/smaps_rollup`), the idle CPU over 10 s, and the idle memory of
`rovibe mcp`. PSS splits shared libraries between the processes using them, so it is the fairer number.

```bash
cargo build --release
scripts/measure.sh                                            # RoVibe, default GTK renderer
GSK_RENDERER=cairo CLI_BIN=none scripts/measure.sh            # RoVibe, Cairo renderer
(cd proto/egui-term && cargo build --release)
CLI_BIN=none scripts/measure.sh proto/egui-term/target/release/egui-term egui-term
```

## Phase 1 — cloud container (2026-12-05)

Ubuntu 24.04, Xvfb, **software OpenGL (llvmpipe), no GPU**, GTK 4.14, libadwaita 1.5, VTE 0.76, release builds.
Software GL inflates the GL numbers; the numbers that matter are the ones from the target machine (below).

| | 0 terminals | 1 terminal | 3 terminals | idle CPU / 10 s | window shown |
|---|---|---|---|---|---|
| RoVibe, GTK default renderer (GL) | 174.5 MB PSS (196.9 RSS) | 183.5 (206.5) | 184.1 (207.1) | 20 ms | 252 ms |
| RoVibe, `GSK_RENDERER=cairo` | **99.1 MB PSS** (122.1 RSS) | 106.0 (131.0) | 106.1 (131.0) | 10 ms | < 100 ms |
| egui + egui_term prototype (glow) | 87.1 MB PSS (109.7 RSS) | 87.1 (109.7) | 89.8 (112.6) | 0 ms | 65 ms |
| `rovibe mcp`, idle | **4.0 MB PSS** (5.9 RSS) | | | | |

Binary sizes: `rovibe` 4.9 MB, `rovibe-app` 3.0 MB (stripped, LTO).
`ldd rovibe` shows no GUI library (checked by `crates/rovibe-cli/tests/no_gui_libs.rs`).

Reading:

- Each extra VTE terminal costs ~0.3 MB once the first one is loaded (~7–9 MB for the first: VTE's fonts and
  caches). Scrollback lives in VTE's compressed on-disk buffer, not in RAM.
- The egui prototype is ~10 MB lighter than RoVibe with Cairo, but its terminal widget is the weak point:
  `egui_term` 0.1.0 (April 2025, pinned to egui 0.31) says itself that it "does not provide full terminal features";
  there is no IME, no accessibility, limited selection and no search. VTE is the GNOME Terminal engine.
  The toolkit decision stays GTK4 + VTE (plan §2).
- On the cloud machine the GL renderer costs ~75 MB more than Cairo. If it is the same on the NVIDIA laptop,
  RoVibe will default to Cairo, which is plenty for a UI made of text and lists.

## Phase 1 — target machine (2026-12-05)

Arch Linux, Qtile on X11, NVIDIA RTX 4070 Laptop (driver 620.73), GTK 4.24.2, libadwaita 1.10.0, VTE 0.84.2,
release build of commit 6a54f59 (`scripts/measure.sh` without xdotool: one start per terminal count).
Idle CPU is measured with 3 terminals open.

| Renderer | 0 terminals | 1 terminal | 3 terminals | idle CPU / 10 s |
|---|---|---|---|---|
| GTK default (GL) | 152.8 MB RSS (112.1 PSS) | 157.7 (116.3) | 158.4 (116.8) | 390 ms (~4 % of a core) |
| **`GSK_RENDERER=cairo`** | **141.9 MB RSS (101.0 PSS)** | 143.7 (102.5) | **144.7 (103.1)** | **20 ms** |
| `GSK_RENDERER=ngl` | 155.5 MB RSS (114.7 PSS) | 158.2 (116.8) | 158.5 (116.9) | 610 ms |

- `rovibe mcp` idle: **6.3 MB RSS, 3.9 MB PSS**.
- Window created after 160–200 ms whatever the renderer (time until the window manager lists it).
- Build from scratch: 1 min 28 s; binaries `rovibe` 5.0 MB, `rovibe-app` 3.0 MB; all 16 tests pass.

**Decision:** RoVibe now defaults to the Cairo renderer (`GSK_RENDERER=cairo` unless you set the variable yourself).
It meets the < 150 MB target with 3 terminals and keeps idle CPU near zero; the GL renderers burn 20–30 times more
CPU at idle (the blinking cursor costs a full GL frame) for no visible benefit in a text UI.

## Phase 2 — target laptop (2026-12-05)

Release build, Cairo renderer (default), `scripts/measure.sh` without xdotool (terminals opened at start through
`ROVIBE_OPEN_TERMINALS`), Studio page included.

| | 0 terminals | 1 terminal | 3 terminals | idle CPU / 10 s |
|---|---|---|---|---|
| RoVibe window | 74.5 MB PSS (149.2 RSS) | 73.9 (149.1) | 74.8 (150.0) | 0 ms |
| `rovibe mcp`, idle (now with the lock and Studio tools) | 5.6 MB PSS (8.0 RSS) | | | |

Other timings on the laptop: release build 2 min 24 s; full test suite 34 tests passing; opening a 186 KB world
in Studio through `studio switch` 15.7 s; importing a 4.8 MB place 0.55 s (39 scripts extracted).
The window adds no periodic wake-up while no lock is held (database changes arrive through inotify), and one
refresh every 30 s while a lock is held.

## Phase 3 — target laptop (2026-12-05)

Release build (1 min 44 s), Cairo renderer, a library of 1 332 real assets indexed in place from five game folders
(654 images, 224 textures, 195 models, 102 sound effects, 81 music tracks, 75 voices, 1 animation).

| | RSS | PSS |
|---|---|---|
| Window, Agents page shown (the Assets page loads nothing until it is shown) | 145.2 MB | 83.8 MB |
| Window, Assets page shown (500 tiles, thumbnails cached at cell size, 16 MB cap) | 167.2 MB | 105.4 MB |
| … after a search and selecting a voice | 182.3 MB | 116.2 MB |
| … after pressing Play once (GStreamer is loaded on the first play only) | 211.5 MB | 146.9 MB |
| `scripts/measure.sh`, empty library, 0 / 1 / 3 terminals | 151.7 / 155.0 / 155.6 MB | 86.8 / 89.0 / 89.7 MB |
| `rovibe mcp`, idle (now with the asset tools) | 9.2 MB | 6.8 MB |
| `rovibe gateway`, idle, no server running | 11.2 MB | 8.5 MB |

Idle CPU of the window: 0 ms over 10 s. Before the lazy loading and cell-size thumbnails, the Assets page cost
214 MB RSS / 153 MB PSS with the same library.

Other timings: indexing the five folders 15.8–20.9 s in total (waveforms and thumbnails included; database
856 KB, previews 32 MB); a search 3–4 ms; a 3D preview with Blender (Workbench, CPU) about 1.1 s per model
(3.9 s for the first); starting a generator server through the gateway 0.65–1.2 s; the barrier answers in 1 ms;
`liberer_vram` stops a server in 0.2 s; backup of the database and previews 0.57 s (26 MB), restore 0.09 s.

## Phase 4 — target laptop (2026-12-05)

Release build (1 min 47 s), Claude Code 2.1.145, haiku agents in a temporary RoVibe home.

| | RSS | PSS |
|---|---|---|
| Window with 5 agents in the sidebar and one session open in a tab | 175.5 MB | 124.6 MB |
| The tab's `claude attach` process | 145.3 MB | 102.9 MB |
| One background session (Claude Code itself) | 299.9 MB | 205.4 MB |
| The whole agent tree (session, pty host, the user's global MCP servers, `rovibe mcp`) | | 334 MB |
| Claude Code's background daemon (once, shared) / each pre-started spare session | | 127 / ~150 MB |

Timings: `rovibe agent start` 5.7–6.0 s (15.9 s when Claude's daemon starts cold); a one-line task from start to
`done` 11.3 s; `rovibe agent stop` 0.7 s; the status hook 1.5 ms on average (1.1–2.0 ms over 20 runs).
A real generated sound effect through the gateway (2 s, small model): 14.4 s the first time (10.5 s loading the
model, 1.7 s generating, 1.7 GB of VRAM), registered with its waveform; the same request again is refused with the
existing asset in 0.2 s; `liberer_vram` gives the VRAM back in 2.0 s.

Closing a session's tab or the window leaves the agent running; most of an agent's memory is Claude Code's, not
RoVibe's, so open sessions in tabs only when you need them.

## Phase 5 — target laptop (2026-12-05)

Release build (1 min 55 s). A real place built in Studio (`.rbxl`, 39 scripts extracted, 98 left in the world)
imported into a temporary RoVibe home.

| | RSS | PSS |
|---|---|---|
| Window on the Memory page, a note open with its graph (43 notes in the vault) | 153 MB | 107 MB |
| `rovibe mcp`, idle (memory tools included) | 10.8 MB | 8.4 MB |

Timings: `game import-place` including the module map 0.52 s (39 module notes, 43 require links, all checked
against the 47 `require` lines of the source); a rescan with nothing changed 5 ms; `memory sync --rebuild` 13 ms;
the `SessionStart` hook with its briefing 3.4 ms. A real haiku agent received the briefing as `SessionStart`
context and called `memory_search` on its own.

## Phase 6 — target laptop (2026-12-06)

Release build (2 min 00 s). The same real place imported into a temporary RoVibe home, with the Stats module added
on import; a real experience's analytics read with a user-owned Open Cloud key.

| | RSS | PSS |
|---|---|---|
| Window on the Stats page, no data | 150 MB | 106 MB |
| Window on the Stats page, a year of a real game's analytics stored | 150 MB | 104 MB |

Timings: `stats fetch --days 365` 10 s for 16 series (3,821 values; the filter-only series first list their values
with `dimension-values`); a refused key is explained after one extra call (key introspection). The generated project
builds with Rojo 7.7 (`RoVibe/Stats` ModuleScript and `RoVibe/StatsAuto` Script in ServerScriptService); a second
`stats instrument` writes nothing.

## Phase 7 — target laptop (2026-12-06)

Release build (2 min 04 s); `cargo test --all` passes. Temporary RoVibe home, nothing published (the Roblox API
base pointed at a closed local port).

| | RSS | PSS |
|---|---|---|
| Window on the MCP Control page, 2 servers registered | 149 MB | 104 MB |

Timings: `mcp-servers test` on RoVibe's own MCP server (20 tools) 5 ms, on a small Python server 14 ms;
`backup now` 8 ms, `backup restore` 21 ms (including the safety archive) for a small home. Free GPU memory is read
from `nvidia-smi` (8 GB card).

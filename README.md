# RoVibe

**A lightweight native control room for solo Roblox developers who build with several AI coding agents.**

RoVibe puts everything a multi-agent Roblox workflow needs into one keyboard-driven window on Linux:

- **Agents** — launch Claude Code agents on your games and work in their real, embedded terminals (VTE).
  Agents keep running when the window is closed; reopen RoVibe and you are back in their terminals.
- **Studio & GPU locks** — one Roblox Studio and one GPU, shared fairly: FIFO queue, time limits,
  automatic recovery of locks held by dead or stuck agents.
- **`studio switch`** — brings Studio onto the right place (persistent world, throw-away scratch copy,
  or a cloud revision) for the agent holding the Studio lock.
- **Asset library (the reserve)** — your personal Toolbox: 3D models, SFX, music, voices, textures, VFX and
  animation recipes, with previews, in-app playback, and search by words and by meaning. What agents' tools make
  is added with its prompt and described; files found in the games' folders are indexed and described in the
  background; generation tools check the library first, so agents reuse what you already have.
- **Game memory** — an Obsidian-compatible Markdown vault of each game's systems, script modules (with their
  `require` graph), decisions and lessons, written by you and by agents. Agents search it (by words, and by
  meaning with a local model) before building something and are briefed from it when they start.
- **Context documents** — give a game its game design document, story, art direction or references when you
  add it (or later from its menu): its agents get the list when they start and read what their task needs.
- **Game design interview** — no game design document yet? Answer guided questions (typed or dictated) with an AI
  game designer that proposes options, flags vague or incoherent answers with better ones, and writes a complete
  document for the game's agents ([`docs/GDD.md`](docs/GDD.md)).
- **Game stats** — **live stats** computed by RoVibe from what the games send (players online, sessions, new
  players, playtime, bounce, D1/D7/D30 retention, funnels, events, economy; seconds behind instead of a day), where
  every number opens its chart over 24 hours to 90 days against the period before, with annotations; and a Stats
  module added to every game (kept up to date by RoVibe) so that its agents can measure its onboarding funnel,
  events and economy. Roblox's own analytics stay on the Creator Hub.
- **Players' feedback** — bug reports and suggestions sent from the game, read in RoVibe and answered with an
  optional reward; agents can summarise, sort and answer them for you, so you never have to read players' words
  yourself ([`docs/FEEDBACK.md`](docs/FEEDBACK.md)).
- **Publishing stays human** — agents can only upload *Saved* versions that players never see.
  Publishing to players is a deliberate, confirmed action in the UI.
- **Nothing is overwritten silently** — the world file is each game's only source; before any upload RoVibe
  compares it with the place on Roblox and refuses to erase work that exists only there.

## Design goals

- Native GTK4 + libadwaita UI written in Rust. No Electron, no webview.
- Under ~150 MB RAM for the idle window; a few MB for the CLI and the MCP server.
- No resident daemon: processes coordinate through SQLite (WAL); timed actions use transient systemd user timers.
- Everything the UI does is also available from the command line with `--json` output, and to agents through an
  MCP server (`rovibe mcp`).
- Built for tiling window managers: one resizable window, fully usable from the keyboard.

## Status

**All seven phases of the plan are done**: 1 (foundation), 2 (locks and Studio), 3 (assets and gateway), 4 (agents),
5 (game memory), 6 (stats) and 7 (finishing):
- environments, game registry, SQLite with migrations, the `rovibe` CLI (`--json` everywhere), the window with its
  layout, command palette and embedded terminals;
- Studio and GPU locks shared by agents (FIFO queue, expiry, hard cap, freed when the agent's session ends or
  stops using Studio for a few minutes),
  `studio switch` to open a game's world, a scratch copy or the cloud place, world backups and size checks;
- import of places built directly in Studio as Luau/Rojo projects, with per-game language (Luau or roblox-ts) and
  the matching agent skill;
- the asset library (dedup, previews, full-text search, Roblox ids, backups, gallery with playback) and
  `rovibe gateway`, which serves local MCP servers on demand, shares the GPU, and stops agents from generating
  what already exists;
- other agent CLIs: Codex, OpenCode or your own profile can run agents too, in tmux, with RoVibe's MCP tools and
  the brief ([`docs/AGENT_CLIS.md`](docs/AGENT_CLIS.md));
- agents: Claude Code background sessions started per game, their state in the sidebar (working, waiting for you,
  done, failed) from Claude Code hooks, sessions opened in tabs, desktop notifications, four sub-agents
  (checker, playtester, 3D artist, audio) and bundled skills for VFX and animation, map building and Blender
  ([`docs/ADD_AGENT.md`](docs/ADD_AGENT.md#bundled-skills));
- checks: agents hear about the type and lint errors they add as they edit (luau-lsp, selene, StyLua, Rojo),
  cannot stop while they broke something, run play tests with scenarios, read Studio's errors with the file and line,
  and capture saved camera views; each mission says what must pass ([`docs/CHECKS.md`](docs/CHECKS.md));
- videos: an employee films your games in Studio without their music but with their sound effects, and cuts
  presentation videos on the beat of the music you choose; they remember your feedback
  ([`docs/VIDEO.md`](docs/VIDEO.md));
- the game map: what each game's code and world hold (scripts and their modules, remotes and whether the server
  checks them, saved data, tags and attributes) and the problems they show, in every agent's briefing, plus a world
  check without Studio and the Roblox API at hand ([`docs/GAME_MAP.md`](docs/GAME_MAP.md));
- the window in four groups (Office, Game, Resources, Workshop), a **Today** page (the day in plain words: who
  worked, what passed, what was published, and what each employee's sessions cost in time and tokens) and a
  **Health** page (everything RoVibe relies on, from Claude Code and the code checkers to the Studio plugin, Blender,
  search by meaning and free space, each with a light and an install button when RoVibe can fix it;
  `rovibe health` prints the same);
- RoVibe's Studio plugin: multiplayer play tests (2 to 8 players), the world's differences before and after an
  agent's change, and an "Ask your team" panel in Studio that gives an employee a mission about what you selected;
  agents also attack their own remotes with bad input ([`docs/STUDIO_PLUGIN.md`](docs/STUDIO_PLUGIN.md));
- the library: every agent skill (RoVibe's, added from GitHub, per game, your own) as a book on a shelf, lent to
  every employee unless you take it back, retouched or written by an employee and accepted by you, with its history
  ([`docs/LIBRARY.md`](docs/LIBRARY.md));
- game memory: a Markdown vault (Obsidian-compatible) indexed in SQLite with full-text search, links and backlinks,
  a module map of each game's code, MCP tools for agents, a briefing at the start of each agent session, and a
  Memory page with a map of each game's notes (an emoji per note, click one to read it);
- stats: live numbers read through Open Cloud (MemoryStore queue and a data store record the games keep), API keys
  in the desktop keyring, a Stats page with graded tiles, charts over time for every number, funnels and a comparison
  of all games, the `live_summary` tool for agents, and the RoVibe Stats module (Luau or roblox-ts) with its agent
  skill, whose Live part RoVibe updates in every game;
- the window in English, French, Spanish, Brazilian Portuguese or German (menu › Settings, English by default;
  [`docs/LANGUAGES.md`](docs/LANGUAGES.md));
- a shared headless Blender: agents model and render in their own scene and see the images, a Blender page in the
  window shows every render and turns around library models ("View in 3D" on the Assets page); it starts with the
  window and stops when idle ([`docs/BLENDER.md`](docs/BLENDER.md));
- the game's page on Roblox (optional `agent-cloud` key, created with one button): agents read it in one call, change
  thumbnails, events, texts, passes and more through Open Cloud, and run Luau tests in the cloud
  ([`docs/CLOUD.md`](docs/CLOUD.md));
- publishing: agents upload *saved* versions only (`rovibe publish-saved`, MCP `publish_saved`); publishing to
  players is a confirmed action in the window, with the same key ([`docs/PUBLISH.md`](docs/PUBLISH.md));
- MCP Control: the gateway's servers, their state, tools and logs, stop and free VRAM, and adding a server from a
  folder (project detection, a test run, manifest written on save);
- backups: `rovibe backup now` (database, config, game memory, optionally the asset libraries), a daily timer,
  pruning, and a restore that first saves what it replaces ([`docs/BACKUP.md`](docs/BACKUP.md));
- voice: Claude Code's `/voice` in agent sessions, and an optional local push-to-talk with whisper.cpp; with
  it, a microphone in every text field of the window and in the Studio plugin's panel; employees' replies read
  aloud by a small local voice (Piper), installed in one click ([`docs/VOICE.md`](docs/VOICE.md));
- a Discord bot of your own (outgoing connections only, answers its owner alone): an orchestrator you talk to
  from anywhere runs your agents and reports when they finish, and slash commands talk straight to one of
  them, show their work, accept missions and publish a game after you confirm
  ([`docs/DISCORD.md`](docs/DISCORD.md)).

The roadmap is in [`docs/PLAN.md`](docs/PLAN.md); measurements are in [`docs/MEASUREMENTS.md`](docs/MEASUREMENTS.md).

## Install

RoVibe drives Roblox Studio through [TuxBlox](https://tuxblox.net), which is a **dependency**: install TuxBlox,
open Roblox Studio with it once, install [Claude Code](https://claude.com/claude-code), then:

```bash
scripts/install.sh
```

It builds and installs RoVibe in `~/.local` (no root), installs the code checkers agents use when they are missing
(luau-lsp, selene, StyLua, Rojo) and the Roblox API types, and puts RoVibe's plugin in TuxBlox's Roblox Studio. It
does not install TuxBlox. `--no-tools`, `--no-plugin`, `--plugins-dir <folder>` and `--uninstall` are explained by
`scripts/install.sh --help`. At the end it prints `rovibe health`: what RoVibe found and what is missing.

## Build

Requirements: Rust 1.85+, GTK 4.14+, libadwaita 1.5+, VTE 0.76+ (GTK4 build).

```bash
# Arch Linux
sudo pacman -S gtk4 libadwaita vte4
# Debian / Ubuntu
sudo apt install libgtk-4-dev libadwaita-1-dev libvte-2.91-gtk4-dev

scripts/install-local.sh            # builds, installs in ~/.local (binaries, launcher, icon), no root
scripts/install-local.sh --uninstall
```

On Arch Linux, a package can be built instead (`rovibe-git`, the latest commit of `main`):

```bash
cd packaging/arch && makepkg -si    # installs /usr/bin/rovibe, /usr/bin/rovibe-app, the launcher and the icon
```

Either way RoVibe appears in application launchers (Rofi `drun`, desktop menus) as **RoVibe**.

`rovibe` (CLI + MCP server) never links a GUI library; `rovibe-app` is the window. `rovibe` alone opens the window.

Optional, for searching the memory by meaning: [Ollama](https://ollama.com/download) with Google's EmbeddingGemma
model (runs locally on the CPU, about 600 MB). Once Ollama is running, `rovibe memory semantic --setup` downloads
the model and indexes the memory; without it, memory search works by words alone
([`docs/MEMORY.md`](docs/MEMORY.md#search-by-meaning)). Git is used to version the memory vault.

## Quick start

```bash
rovibe env add roblox ~/Roblox       # where code, assets and worlds are saved
rovibe game import ~/Roblox          # every subfolder becomes a game
rovibe game edit my-game --link https://www.roblox.com/games/456/My-Game   # its place + universe ids
rovibe                               # open the window
rovibe account set MyRobloxName      # your avatar in the window (default: the owner of your API key)
claude mcp add --scope user rovibe -- "$(command -v rovibe)" mcp   # give agents the RoVibe tools

rovibe lock acquire studio --game my-game --wait 10m   # take Studio (agents use the MCP tools)
rovibe studio switch --game my-game --world            # open its world in Studio, get the studio_id
rovibe lock release studio                             # save, back up the world, free Studio
rovibe game import-place ~/old.rbxl --name "Old Game"  # Studio place → Luau/Rojo project

rovibe assets import ~/Roblox/my-game                  # index a game's sounds, images, models (in place)
rovibe assets search cannon fire --kind sfx
rovibe mcp-servers add ~/mcp/sfx-gen --generators generate_sfx --kind sfx
claude mcp add --scope user rovibe-gateway -- "$(command -v rovibe)" gateway

rovibe agent start --game my-game --task "Add a daily reward"   # a Claude Code background session
rovibe agent list                                              # working / waiting / done / failed
rovibe agent attach my-game-1                                  # open it (it keeps running when you leave)

rovibe game docs my-game --add ~/GDD.md ~/art.pdf   # context documents its agents read
rovibe gdd status my-game                          # the game design interview (window: game menu)
rovibe memory scan --game my-game                  # one note per script module, with its require links
rovibe memory search daily reward                  # systems, decisions, lessons of every game
rovibe memory write "Daily Rewards" --game my-game --kind system --body "7-day streak, DataStore Rewards…"

rovibe stats key set live                          # paste an Open Cloud key for live stats (docs/LIVE.md)
rovibe live chart --game my-game --metric d30 --range 90d   # one number over time
rovibe stats annotate --game my-game --kind update --text "New map"
rovibe stats instrument --game my-game             # add the Stats and Live modules (funnels, events, economy)
rovibe live watch --game my-game                   # real-time numbers in the terminal (the window reads them too)
rovibe feedback list --game my-game --summaries    # players' feedback, as agents summarised it
```

See [`docs/ADD_GAME.md`](docs/ADD_GAME.md), [`docs/STUDIO.md`](docs/STUDIO.md), [`docs/ASSETS.md`](docs/ASSETS.md),
[`docs/GATEWAY.md`](docs/GATEWAY.md), [`docs/ADD_AGENT.md`](docs/ADD_AGENT.md), [`docs/MEMORY.md`](docs/MEMORY.md), [`docs/TEAM.md`](docs/TEAM.md),
[`docs/STATS.md`](docs/STATS.md), [`docs/LIVE.md`](docs/LIVE.md), [`docs/FEEDBACK.md`](docs/FEEDBACK.md), [`docs/INSTRUMENT.md`](docs/INSTRUMENT.md) and [`docs/MCP_TOOLS.md`](docs/MCP_TOOLS.md).

## Keyboard

| Keys | Action |
|---|---|
| Ctrl+Shift+K | command palette |
| Ctrl+Shift+A | new agent on the selected game |
| Ctrl+Shift+T / Ctrl+Shift+W | open a shell in the selected game's folder / close the tab (an agent keeps running) |
| Alt+1…9, Ctrl+PgUp / PgDn | switch terminal |
| Ctrl+Shift+G | every open session side by side (tiles in a resizable grid, in each game's colour) / back to tabs |
| Ctrl+Shift+←↑→↓ | go to the neighbouring tile (tabs: previous / next tab) |
| Alt+Shift+←↑→↓ | swap the tile with its neighbour (tabs: move the tab); or drag a tile by its title bar, or Ctrl+drag it, onto another |
| Ctrl+Shift+E | equal sizes for the tiles again |
| Ctrl+1…4 | the four groups: Office (Team, Today), Game (Stats, Memory), Resources (Library, Assets, Blender), Workshop (Studio & locks, MCP Control, Health); each group opens on the page you left it on (the terminals are the Team page's Screens) |
| Ctrl+Shift+C / Ctrl+Shift+V | copy / paste in the terminal |
| Ctrl++ / Ctrl+- / Ctrl+0 | terminal zoom |
| Ctrl+Shift+N | add or import a game |
| Ctrl+Shift+Q | quit |

On AZERTY keyboards the digit shortcuts also work without Shift (Alt+&, Alt+é…).
Shortcuts that a terminal program would need (Ctrl+K, Ctrl+W, Ctrl+T…) are left to the terminal.

## Target platform

Arch Linux (other distributions should work). Required: Roblox Studio through [TuxBlox](https://tuxblox.net) and
the Claude Code CLI. Optional: mcpctl (a local MCP gateway) for generation servers, Ollama for search by meaning,
Blender for 3D work.

## License

[MIT](LICENSE). The window ships two fonts, Fraunces and Nunito, under the SIL Open Font License 1.1
(`crates/rovibe-gtk/fonts/`).

# RoVibe

**A lightweight native control room for solo Roblox developers who build with several AI coding agents.**

RoVibe puts everything a multi-agent Roblox workflow needs into one keyboard-driven window on Linux:

- **Agents** — launch Claude Code agents on your games and work in their real, embedded terminals (VTE).
  Agents keep running when the window is closed; reopen RoVibe and you are back in their terminals.
- **Studio & GPU locks** — one Roblox Studio and one GPU, shared fairly: FIFO queue, time limits,
  automatic recovery of locks held by dead or stuck agents.
- **`studio switch`** — brings Studio onto the right place (persistent world, throw-away scratch copy,
  or a cloud revision) for the agent holding the Studio lock.
- **Asset library** — your personal Toolbox: 3D models, SFX, music, voices, textures, VFX and animation
  recipes, with previews, in-app playback and full-text search. Generation tools check the library first,
  so agents reuse what you already have instead of regenerating it.
- **Game stats** — your own history of Roblox Open Cloud analytics (home bounce rate, D1/D7/D30 retention,
  playtime, traffic sources) with annotated charts.
- **Publishing stays human** — agents can only upload *Saved* versions that players never see.
  Publishing to players is a deliberate, confirmed action in the UI.

## Design goals

- Native GTK4 + libadwaita UI written in Rust. No Electron, no webview.
- Under ~150 MB RAM for the idle window; a few MB for the CLI and the MCP server.
- No resident daemon: processes coordinate through SQLite (WAL); timed actions use transient systemd user timers.
- Everything the UI does is also available from the command line with `--json` output, and to agents through an
  MCP server (`rovibe mcp`).
- Built for tiling window managers: one resizable window, fully usable from the keyboard.

## Status

🚧 **Planning.** The architecture, database schema, CLI/MCP surface and phased roadmap are in
[`docs/PLAN.md`](docs/PLAN.md). Implementation starts once the plan is approved.

## Target platform

Arch Linux (other distributions should work), Roblox Studio through [TuxBlox](https://tuxblox.net),
Claude Code CLI, and optionally mcpctl (a local MCP gateway) for generation servers.

## License

To be decided.

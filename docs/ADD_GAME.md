# Adding environments and games

## 1. Create an environment

An environment is where RoVibe saves your work. It has a root folder and subfolder templates:

| Folder | Default template | Holds |
|---|---|---|
| `game` | `{game}` | the game's own folder |
| `code` | `{game}/code` | Git / Rojo repository (overridden by `--repo`) |
| `worlds` | `{game}/worlds` | `world.rbxl` and scratch copies |
| `backups` | `{game}/worlds/backups` | timestamped world backups |
| `captures` | `{game}/captures` | screenshots and videos |
| `exports` | `{game}/exports` | files exported for Roblox |
| `library` | `_library` | the environment's shared asset library (`sfx/`, `models/`, `music/`…) |
| `memory` | `_memory` | the environment's game memory, an Obsidian-compatible vault ([MEMORY.md](MEMORY.md)) |

```bash
rovibe env add roblox ~/Roblox          # the first environment becomes the active one
rovibe env set-folder roblox code '{game}/src'
rovibe env set-folder roblox captures /mnt/big-disk/captures/{game}   # absolute paths are allowed
rovibe env list
rovibe env use roblox
```

In the window: menu › **New environment…** (folder picker), and the environment selector at the top left.

## 2. Register games

```bash
rovibe game import ~/Roblox                      # every subfolder becomes a game (names starting with _ or . are skipped)
rovibe game add "Boat Game" --universe 1234567 --place 7654321
rovibe game add "Old Game" --folder /elsewhere/old-game   # adopt an existing folder outside the root
rovibe game edit boat-game --repo ~/code/boat-game --folder captures=/mnt/captures/boat
rovibe game show boat-game
rovibe game list --json
```

In the window: **+ Game** (Ctrl+Shift+N) or menu › **Import games from a folder…**.

The **universe id** (the experience id shown on create.roblox.com, not the place id) is what the Stats page reads
analytics for ([STATS.md](STATS.md)); `studio switch --cloud` needs both ids. A game imported from a
Studio place gets the RoVibe Stats module in its code ([INSTRUMENT.md](INSTRUMENT.md)).

Removing a game (`rovibe game rm <game> --yes`) only removes it from the registry; files are never deleted.

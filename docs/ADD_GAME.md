# Adding environments and games

## 1. Create an environment

An environment is where RoVibe saves your work. It has a root folder and subfolder templates:

| Folder | Default template | Holds |
|---|---|---|
| `game` | `{game}` | the game's own folder |
| `code` | `{game}/code` | Git / Rojo repository (overridden by `--repo`) |
| `docs` | `{game}/docs` | the game's context documents for its agents (see below) |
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

## 2. Add a game

In the window, **+ Game** (Ctrl+Shift+N), the **Add a game…** button of an empty sidebar, or menu ›
**Add or import a game…** asks where the game is today:

| Path | What you give | What RoVibe does |
|---|---|---|
| **A game already on Roblox** | its link, optionally a place file | reads the place and universe ids from the link; with a place file, imports it as below |
| **A place file (.rbxl / .rbxlx)** | a place saved from Studio (File › Save to File As…), optionally the link | `game import-place`: scripts → a Luau/Rojo project in the code folder, the rest → the world file |
| **Folders I already have** | a game's folder, or a folder holding several games | adopts the folder (creates only what is missing); several games → one game per subfolder |
| **A new game** | a name | creates the game's folders |

Nothing you already have is moved, changed or published: a place file is copied, folders are adopted in place.

Every path also takes **context documents** (optional): a game design document, the story, art direction,
references… They are copied into the game's `docs` folder (the originals stay where they are).

No game design document yet? **A new game** offers the [game design interview](GDD.md) (on by default): guided
questions with an AI game designer, ending in `docs/GDD.md`. Any game can start or resume it from its menu
(**Game design document…**).

### Context documents

The files of a game's `docs` folder (subfolders included, hidden files left out) are its context documents.
When one of its agents starts (or after `/clear` or a compaction), it is told about them next to the game memory
briefing: the path of each document, its size and, for text, its first line, with the instruction to read the
ones its task needs before planning and to ask you when the game and a document disagree. Agents may read the
folder without a permission prompt (it is added to their `additionalDirectories`), and `game_show` lists the
documents too. Markdown, plain text, PDF and images are read as they are; a Word or OpenDocument file is
flagged, a PDF or Markdown copy works better.

Add or take documents away when you add the game, or later from its menu (**Context documents…**, also in
**Edit, link, import its code…**): **+** or drop files on the list, the bin icon to take one away. A document
taken away moves to `.rovibe-removed/` in the docs folder; nothing is deleted. You can also put files in the
folder yourself. Agents already running learn about new documents at their next start.

```bash
rovibe game add "Boat Game" --doc ~/GDD.md --doc ~/art-bible.pdf
rovibe game import-place ~/boat.rbxl --name "Boat Game" --doc ~/GDD.md
rovibe game docs boat-game                        # list
rovibe game docs boat-game --add ~/story.md ~/refs/   # files or folders, copied
rovibe game docs boat-game --rm story.md          # moved to docs/.rovibe-removed/
rovibe env set-folder roblox docs '{game}/design' # another folder for every game of the environment
```

**A link brings the game's IDs, not its code.** Roblox does not hand out a game's files without a key, so a game
added from its link alone starts with an empty code folder. For agents to see every script (server included)
and the map, save a copy from Studio (open the game, then File › Save to File As… `.rbxl`) and import it: when
adding the game, or later from its menu.

Links and IDs RoVibe understands: the game's page (`roblox.com/games/<place>/…`), a Creator Hub page
(`create.roblox.com/…/experiences/<universe>/…`, with or without `/places/<place>`), a place ID or an experience
(universe) ID. What the text does not hold is looked up on Roblox's public endpoints, no key needed:
`apis.roblox.com/universes/v1/places/<place>/universe` (a place's universe; `{"universeId": null}` when the
number is no place) and `develop.roblox.com/v1/universes/<universe>` (its `rootPlaceId`, private games too).
A Creator Hub link with `/places/<place>` holds both IDs and needs no lookup.

### Managing a game

Each game in the sidebar has a menu (**⋯**, or a right-click): **Edit, link, import its code…** (name, Roblox
link, game folder, context documents, and importing a place file into a game that has no code yet),
**Game design document…** ([the interview](GDD.md)), **Context documents…**, **Open its folder**, **New
shell in its folder** and **Remove from RoVibe…** (asks first; the game's files are never deleted, and it can be
added again).

The same from the command line:

```bash
rovibe game add "Boat Game" --link https://www.roblox.com/games/7654321/Boat-Game
rovibe game import-place ~/boat.rbxl --name "Boat Game" --link https://www.roblox.com/games/7654321/Boat-Game
rovibe game import-place ~/boat.rbxl --into boat-game   # a game added before with its link only
rovibe game rm boat-game --yes                   # remove from RoVibe (files are kept)
rovibe game import ~/Roblox                      # every subfolder becomes a game (names starting with _ or . are skipped)
rovibe game add "Boat Game" --universe 1234567 --place 7654321   # ids instead of a link
rovibe game add "Old Game" --folder /elsewhere/old-game   # adopt an existing folder outside the root
rovibe game edit boat-game --repo ~/code/boat-game --folder captures=/mnt/captures/boat
rovibe game show boat-game
rovibe game list --json
```

The **universe id** (the experience id shown on create.roblox.com, not the place id) is what the Stats page reads
analytics for ([STATS.md](STATS.md)); `studio switch --cloud` needs both ids. A game imported from a
Studio place gets the RoVibe Stats module in its code ([INSTRUMENT.md](INSTRUMENT.md)).

Removing a game (`rovibe game rm <game> --yes`) only removes it from the registry; files are never deleted.

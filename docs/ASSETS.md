# Asset library (the reserve)

Every sound, music, voice, texture, image and 3D model you or your agents make or reuse lives in one library.
Agents search it (by words and by meaning) before generating anything, so nothing is paid for or generated twice.
Each asset has a card: name, description, keywords, style, mood, verdict, the games that use it and its Roblox ids.

How an asset gets there, and how agents find it:

1. **Capture**: when an agent's MCP tool makes a file (a path in the call or its answer, written in the last
   15 minutes), RoVibe adds it where it is, with the tool, prompt and seed, links it to the agent's game, and asks
   the agent to describe it (`assets_describe`).
2. **Scan**: after agents' sessions, the games' folders are searched for asset files the library does not have yet
   (made by a script, by hand, by Blender…); they are indexed where they are.
3. **Inventory**: assets nobody described get a guessed description from a small Claude model that looks at their
   previews. Guessed cards wait on the Assets page's "To read again" shelf until you read them.
4. **Search**: words and meaning, mixed (`assets_search`); rejected assets are never offered.
5. **Guard**: a generation tool asked for something close to an existing asset is refused with the list; the agent
   takes one (`assets_use`) or explains why none fits (`assets_override`).

The bundled `asset-reserve` skill (a book of the Library) teaches agents this routine. In the window, the Assets
page is the reserve; in the office, its shelf hangs in the break room (boxes, reuse count, a red badge for
descriptions to read again) and opens the page.

## Where files go

- `rovibe assets import <file>` **copies** the file into the environment's library:
  `<root>/_library/<kind folder>/<readable-name>.<ext>` (`sfx/`, `music/`, `voices/`, `textures/`, `images/`,
  `models/`, `vfx/`, `animations/`; see `library_kinds` in `config.toml`).
- `rovibe assets import <folder>` **indexes the files where they are** (nothing is copied, nothing is ever deleted
  there). Add `--copy` to copy them into the library instead.
- The same content is never stored twice (SHA-256). Importing a copy of a known file returns the existing asset.
- Previews go to `<root>/_library/.previews/`: a waveform PNG for audio (decoded in Rust), a downscaled PNG for
  images, and for 3D (FBX, OBJ, glTF, STL, DAE, .blend) a 2×2 sheet rendered by Blender in the background with the
  Workbench engine on the CPU (`--previews-3d`, or later with `rovibe assets previews --3d`; a few seconds per model).

Kinds are guessed from the file type, the folder names (`music`, `voices`, `sfx`, `icons`, `skybox`, …) and the
duration (audio of a minute or more is music). `rovibe assets edit <id> --kind …` corrects a guess.

A generator's companion JSON next to a file (`x.wav.json` or `x.json` with `prompt` / `seed`) is read on import.

Each library copy gets a card file next to it, `x.wav.fiche.json` (name, description, keywords, style, mood,
verdict, origin, games, Roblox ids): indexing the library folder again (another machine, a lost database) brings the
cards back. Files indexed in place get none: RoVibe never writes into the games' folders.

### Cards

| Field | What | Who fills it |
| --- | --- | --- |
| `description` | One concrete sentence on what it looks or sounds like and what it is for | The agent (`assets_describe`), you, or the inventory (marked `auto`) |
| `keywords` | Search words, in your language and in English; folder names are added on scan | Same |
| `style` | A short name per art direction, lowercase with dashes (`Cartoon Pirate` → `cartoon-pirate`). `assets_styles` lists those in use, so a game keeps one list | Same |
| `mood` | Sounds and music: feeling (`épique, tendu`) | Same |
| `verdict` | `kept`, `review` (another look), `rejected` (never offered again, hidden from searches) | Agents after a test, you |
| `variant_of` | The asset this one is a new version of | Agents, you |
| `described_by` | `agent`, `user`, or `auto` (guessed, to read again) | RoVibe |
| `uses` | Times an agent took it instead of making a new one | `assets_use` |

### Roblox ids: `asset_ids*.json`

When a folder holds `asset_ids.json` (`{"<key>": <roblox asset id>, …}`), each key is matched to the file of that
folder whose name is `<key>` or ends with `_<key>` / `-<key>`. `asset_ids_<suffix>.json` matches `<key>_<suffix>`.
Matched ids are recorded as uploads (permission `unknown`); keys that match no single file are listed, never
guessed.

## Search

`rovibe assets search wooden door creak --kind sfx --max-s 3` (or the `assets_search` MCP tool, or the Assets page)
searches names, descriptions, keywords, style, mood, generation prompts and folder names with SQLite FTS5: accents
and plurals are folded, results are ranked by how many of your words they contain (`coverage`), then by BM25.

When search by meaning is on (`[memory] semantic`, a local embedding server: [MEMORY.md](MEMORY.md#search-by-meaning)),
each card also has a vector, and the two rankings are mixed (reciprocal rank fusion): "explosion de canon" finds
"cannon blast" (`similarity`). Vectors are computed in the background (with the memory's, and by the inventory);
when the server does not answer, search falls back to words. The Assets page shows the word results at once and
adds the meaning results a moment later.

Rejected assets are left out (`--rejected`, `include_rejected` to see them); `--to-review` lists the guessed cards
and those marked `review`.

## Capture of what agents' tools make

Agents started by RoVibe (Claude Code) have a `PostToolUse` hook on MCP tools, `rovibe assets capture`: asset files
named in the call's arguments or answer (absolute paths, `~/…`, `file://…`, or relative to the session's folder),
written in the last 15 minutes, are indexed where they are (`origin_tool`, `origin_prompt` from the argument that
describes the request, `origin_seed`), linked to the agent's game, journaled (`assets.captured`); the agent is told
their ids and asked to describe them. RoVibe's own tools are left out. `[assets] capture = false` turns it off.

The tool is remembered as a generation tool (`rovibe assets tools`, table `asset_tool`): from then on the guard
watches it too, with the argument that held the prompt (`[assets] learn_tools`). Voice tools are not guarded: each
line of dialogue is new.

## Scan of the games' folders

`rovibe assets scan [--game G] [--dry-run]` searches each game's folder (and its code folder) for asset files the
library does not have: they are indexed where they are, linked to the game, with their folder names as keywords;
`asset_ids*.json` files are read. Saves (`worlds`, `backups`), screenshots (`captures`), the memory vault, the
context documents, `.previews`, hidden folders and package folders (`Packages`, `node_modules`…) are skipped, and
files above 1 GB. Known paths are not read again; a file that moved keeps its card (same content). Nothing is
copied, moved or deleted.

## Inventory: guessed descriptions

`rovibe assets describe` gives the assets nobody described (added more than 10 minutes ago: the agent that made one
describes it first) a name, description, keywords, style and mood, 8 per call of a small Claude model
(`[assets] describe_model`, `haiku` by default; it uses your Claude Code login). The model looks at the preview of
images, textures and 3D models; sounds are described from their name, folders, prompt and duration (nothing listens
to them), so stay general when that is all there is. It may only read the files it is given: no shell, no writing,
no web, no MCP server, none of your hooks; RoVibe checks its JSON answer and writes the cards (`described_by =
auto`). Existing words are never replaced: a name only when it came from the file name, keywords are added. A
failed or skipped asset is tried again a week later. `--dry-run` prints the instructions without calling the model.

`rovibe assets inventory [--game G]` runs scan, descriptions and vectors in a row; it starts by itself after
agents' turns (at most every 5 minutes, one at a time, `[assets] scan`, `auto_describe`), and from the Assets page's
"Inventory" button.

Guessed cards show "guessed" on the page; open one, correct it if needed and press "Right, save" (or
`rovibe assets edit <id> --confirm`).

## The anti-regeneration barrier

- **Through `rovibe gateway`** ([GATEWAY.md](GATEWAY.md)): the tools you declare as generators get two extra
  arguments, `force` and `justification`. Before forwarding a call, the gateway searches the library with the
  call's prompt; if assets cover at least 60 % of its words (`assets.min_coverage`), they are returned instead
  of generating. With `force=true` and a justification the call goes through, and the files it produced are
  registered in the library with the tool, prompt, seed and justification.
- **Direct MCP servers** (not behind the gateway, e.g. a Blender or Studio MCP server): a Claude Code
  `PreToolUse` hook runs `rovibe assets guard`. `rovibe assets hook-config` prints the settings to add (to a
  project's `.claude/settings.json` or your user settings). The watched tools are `assets.guarded_tools` in
  `config.toml` (by default the end of the names `generate_3d`, `generate_mesh`, `generate_material`). When close
  assets exist, the call is denied with the list; the agent can then reuse one, or call `assets_override` with a
  justification: that ticket lets one call through within 10 minutes. Every refusal and override is journaled.
  In agents' sessions the hook runs before every MCP tool, so that it also watches the tools seen making assets
  (above); `rovibe setup hooks` keeps the configured names only.
- An asset is offered when it covers `assets.min_coverage` of the request's words, or is at least
  `assets.min_similarity` (0.62) close in meaning. Rejected assets are never offered.

## Commands

```bash
rovibe assets search [words…] [--kind K] [--style S] [--min-s N] [--max-s N] [--game G] [--limit N]
                     [--rejected] [--to-review] [--words]
rovibe assets get <id>
rovibe assets import <files or folders…> [--kind --name --description --keywords --style --license --game]
                                         [--copy | --in-place] [--previews-3d]
rovibe assets register <file> --name … --description …          # one file, copied
rovibe assets register-generation <file> --tool T --prompt P --seed S --justification J
rovibe assets edit <id> [--name --description --keywords --style --mood --license --kind]   # "" clears a field
                        [--verdict kept|review|rejected] [--variant-of N] [--by agent|user|auto] [--confirm]
rovibe assets use <id> [--game G]          # taken from the library: counted, linked to the game
rovibe assets styles [--game G]
rovibe assets scan [--game G] [--dry-run]
rovibe assets describe [--dry-run]
rovibe assets inventory [--game G] [--quiet]
rovibe assets capture --agent N            # PostToolUse hook (reads the hook JSON on stdin)
rovibe assets tools                        # generation tools seen making assets
rovibe assets stats [--days 30]            # reused against new
rovibe assets link <id> <game> [--unlink]
rovibe assets mark-uploaded <id> <roblox id> [--game G] [--permission unknown|granted|pending|not_needed]
rovibe assets rm <id> [--delete-file]      # forgets it; only a library copy can be deleted, never an indexed file
rovibe assets previews [--all] [--kind K] [--id N] [--3d]
rovibe assets override --justification "…" [--tool generate_3d] [--query "…"]
rovibe assets guard                        # PreToolUse hook (reads the hook JSON on stdin)
rovibe assets hook-config
rovibe assets backup <file.tar.zst>
rovibe assets restore <file.tar.zst> --yes # close the window first
```

## Backups

`rovibe assets backup` writes a `.tar.zst` with a snapshot of the database (`VACUUM INTO`, safe while agents work)
and the library folder of every environment. Files indexed in place are not included: they stay in your game
folders. `restore` keeps the previous database next to the new one (`rovibe.db.before-restore-<time>`) and writes
library files back into the environments of the same name.

## Settings (`[assets]` in `config.toml`)

| Key | Default | |
| --- | --- | --- |
| `min_coverage` | `0.6` | Share of the request's words an asset must match to be offered instead of generating |
| `min_similarity` | `0.62` | Closeness in meaning from which an asset is offered (search by meaning on) |
| `candidates` | `5` | Assets offered by a refusal |
| `override_min` | `10` | Lifetime of an `assets_override` ticket, minutes |
| `capture` | `true` | Add what agents' MCP tools make |
| `learn_tools` | `true` | Guard the tools seen making assets |
| `scan` | `true` | Scan the games' folders after agents' sessions |
| `auto_describe` | `true` | Guess descriptions of what nobody described |
| `describe_model` | `haiku` | Model of those guesses |
| `guarded_tools` | 3D / mesh / material tools | Tools always guarded, by the end of their name |

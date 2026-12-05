# Asset library

Every sound, music, voice, texture, image and 3D model you or your agents make or reuse lives in one library per
environment. Agents search it before generating anything, so nothing is paid for or generated twice.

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

### Roblox ids: `asset_ids*.json`

When a folder holds `asset_ids.json` (`{"<key>": <roblox asset id>, …}`), each key is matched to the file of that
folder whose name is `<key>` or ends with `_<key>` / `-<key>`. `asset_ids_<suffix>.json` matches `<key>_<suffix>`.
Matched ids are recorded as uploads (permission `unknown`); keys that match no single file are listed, never
guessed.

## Search

`rovibe assets search wooden door creak --kind sfx --max-s 3` (or the `assets_search` MCP tool, or the Assets page)
searches names, descriptions, keywords, style and generation prompts with SQLite FTS5: accents and plurals are
folded, results are ranked by how many of your words they contain (`coverage`), then by BM25.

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

## Commands

```bash
rovibe assets search [words…] [--kind K] [--style S] [--min-s N] [--max-s N] [--game G] [--limit N]
rovibe assets get <id>
rovibe assets import <files or folders…> [--kind --name --description --keywords --style --license --game]
                                         [--copy | --in-place] [--previews-3d]
rovibe assets register <file> --name … --description …          # one file, copied
rovibe assets register-generation <file> --tool T --prompt P --seed S --justification J
rovibe assets edit <id> [--name --description --keywords --style --license --kind]   # "" clears a field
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

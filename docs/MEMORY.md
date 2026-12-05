# Game memory

Long-term memory shared by every agent and every game: what each game's systems do, where their code is, what was
decided and why, and what went wrong. Agents search it before building something ("copy the shop from that other
game" becomes a lookup) and get a short briefing from it when they start.

## The vault

The memory is a folder of plain Markdown notes, `<environment root>/_memory/` by default (folder key `memory`,
shared by the environment's games like `library`):

```
_memory/
  _shared/                     notes about every game (lessons, conventions)
  boat-race/
    Boat Race.md               the game's index note (RoVibe keeps its list of notes up to date)
    Modules.md                 the module map written by `rovibe memory scan`
    Daily Rewards.md           a system
    Skins sold for Robux only.md   a decision
    modules/
      Rewards.md               one note per script module, with its require/import links
  .rovibe-history/             previous versions of replaced or removed notes
```

It is an [Obsidian](https://obsidian.md) vault as-is: open the folder in Obsidian (**Open folder as vault**) and its
graph view, backlinks and search work. Obsidian is never needed: RoVibe reads and writes the files itself.

A note is Markdown with YAML front matter:

```markdown
---
game: boat-race
kind: system
tags: [economy, retention]
files: [src/server/Rewards.luau]
assets: [12, 40]
updated: 2026-12-05
by: agent:boat-race-1
---

Streak of 7 days stored in the DataStore `Rewards`; day 7 gives a boat skin.
Code: [[boat-race/modules/Rewards|Rewards]] uses [[boat-race/modules/Data|Data]]. Prices come from [[Economy]].
```

| Field | Meaning |
|---|---|
| `game` | Game slug; none for `_shared/` notes |
| `kind` | `system` (how a feature works), `module` (a script module), `asset-set`, `decision` (what was chosen and why), `lesson` (a pitfall), `update` (what changed in a release), `index`, `note` |
| `tags`, `files`, `assets` | Free tags; source files relative to the game's code folder; asset ids of the library |
| `updated`, `by` | Set by RoVibe on each write: date, and `user` or `agent:<name>` |

Links are `[[Title]]`, `[[folder/Title]]` or `[[path|label]]`, resolved like Obsidian does (exact path, then a
note with that title in the same folder, the same game, then anywhere). Edit notes freely in Obsidian or any editor:
RoVibe re-reads changed files (by modification time) on every call. Notes are the source of truth; the SQLite index
(`memory_note`, `memory_fts`, `memory_link`) can be rebuilt at any time with `rovibe memory sync --rebuild`.

## Module map

`rovibe memory scan --game <game>` (or `--all`) reads the game's code folder and writes one note per script module
under `<game>/modules/`, linked to the modules it requires (Luau `require(...)`, following `local` aliases) or
imports (roblox-ts / TypeScript relative imports), plus `<game>/Modules.md` listing them by folder. Text you add
below the scan block of a module note is kept on every rescan; a module that disappeared is removed from the vault
when nobody wrote in its note, otherwise kept and marked `missing: true`.

`rovibe game import-place` runs the scan after extracting a place's scripts (`[memory] scan_on_import`).

## Agents

- **MCP tools** of `rovibe mcp`: `memory_search`, `memory_read`, `memory_related`, `memory_write`
  (see [MCP_TOOLS.md](MCP_TOOLS.md)). The server instructions ask agents to search memory before building a system
  and to record what they built, where and why. Deleting notes stays a user action.
- **Briefing:** when a session started by RoVibe begins (or after `/clear` or a compaction), the `SessionStart`
  hook adds the game's index note and its latest decisions and lessons (`[memory] briefing_chars`, 3000 by default)
  to the agent's context. `rovibe memory briefing --game <game>` shows it.

## Command line

```bash
rovibe memory search daily reward                 # every game; --game, --kind, --limit
rovibe memory show "Daily Rewards"                # text, links, backlinks, assets
rovibe memory related boat-race/modules/Data --depth 2
rovibe memory write "Daily Rewards" --game boat-race --kind system --tags economy --body "…"   # or text on stdin
rovibe memory write "Daily Rewards" --game boat-race --append --body "## 2026-12-06\nDay 7 now gives 500 coins."
rovibe memory rm boat-race/Old --yes              # moves it to .rovibe-history
rovibe memory scan --all
rovibe memory briefing --game boat-race
rovibe memory path                                # where the vault is
```

## In the window

The **Memory** page (Ctrl+3): search with kind and game filters, the note with its links shown by label and
clickable, links and backlinks, a graph of the note's neighbourhood (click a node to open it), **Open in Obsidian**
(`obsidian://open?vault=…&file=…`), open the file in your editor, open the vault folder, and **Map the code**
(the module scan). The page re-reads the vault when it is shown, when the window gets the focus, and when files
change.

## Configuration

```toml
[memory]
briefing = true          # SessionStart briefing for agents started by RoVibe
briefing_chars = 3000
scan_on_import = true    # module map after `game import-place`
```

Move the vault with `rovibe env set-folder <env> memory /path/to/vault`.

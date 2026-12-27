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
  _equipe/                     the team: one folder per employee (see "Employees" below)
  _commun/                     what agents without an employee write (archives, Claude's own memory)
  _toi/PREFERENCES.md          how you like things done, for every agent (yours to edit)
  .rovibe-history/             previous versions of replaced or removed notes
  .git/                        every change, with its author (`[memory] git`)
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
| `kind` | `system` (how a feature works), `module` (a script module), `asset-set`, `decision` (what was chosen and why), `lesson` (a pitfall), `update` (what changed in a release), `index`, `note`; in team folders also `profile`, `playbook`, `report`, `mission`, `relay`, `preference` |
| `status`, `replaces`, `superseded_by`, `valid_from`, `valid_until` | Dated facts: a note written with `replaces` keeps the old one, marked `status: outdated` with the date and its successor (see below) |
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

- **MCP tools** of `rovibe mcp`: `memory_search`, `memory_read`, `memory_related`, `memory_write`,
  `memory_recall`, and for employees `carnet_add`, `carnet_edit`, `carnet_remove`, `carnet_vote`
  (see [MCP_TOOLS.md](MCP_TOOLS.md)). The server instructions ask agents to search memory before building a system
  and to record what they built, where and why. Deleting notes stays a user action.
- **Briefing:** when a session started by RoVibe begins (or after `/clear` or a compaction), the `SessionStart`
  hook adds the game's index note and its latest decisions and lessons (`[memory] briefing_chars`, 3000 by default)
  to the agent's context. `rovibe memory briefing --game <game>` shows it.

## Facts that change

A fact is never overwritten in place when it stops being true. Write the new note with `replaces` (MCP
`memory_write`, or `rovibe memory write … --replaces "Old title"`): the old note stays, gets `status: outdated`,
`valid_until` and `superseded_by`, and no longer comes up in searches, briefings or recalls
(`memory_search { include_outdated: true }` or `rovibe memory search --include-outdated` still finds it). The new
note gets `replaces` and `valid_from`. Agents can tell what was true when, instead of trusting a stale note.

## History and undo

The vault is a git repository (`[memory] git = true`). Every write by RoVibe or an agent is one commit
(`Note updated: boat-race/Shop (agent:lea)`); edits you make in Obsidian are committed with the next one.
Archives, `.rovibe-history/` and Obsidian's workspace files are ignored.

```bash
rovibe memory log                       # the latest changes; or one file / folder: rovibe memory log _equipe/lea
rovibe memory undo 3f2a9c1              # reverts one change (a new commit: nothing is lost)
```

## Employees

An employee is an agent that lasts: it has a name, the CLI it runs on, what you expect from it, and a folder it
learns in. Every agent RoVibe starts for an employee reads that folder; agents started without one use `_commun/`.

```
_equipe/lea/
  PROFIL.md          front matter: name, cli, model, specialty, traits, games, rights, learning (auto|ask), hired;
                     body: what you expect from them, in your words (the agent never edits it)
  CARNET.md          their playbook: short rules learned from you, one bullet each
  MEMORY.md          their own index, which Claude Code loads at start (its auto memory is pointed here)
  notes/             their notes
  rapports/          one report per day of work, <day>-seance.md (read / unread; see TEAM.md)
  missions/<date>-<slug>/MISSION.md, RELAIS.md
  archives/          their sessions, word for word (not in git)
_equipe/.anciens/    employees you let go (their folder is kept; `rehire` brings it back)
```

- **Playbook (CARNET.md).** A bullet is one rule, with an id, date, source and counters:
  `- Always test in Studio before saying it is done <!-- c3 · 2026-12-16 · session · +2 -0 -->`. Agents add, edit,
  remove and vote on bullets with the `carnet_*` tools, one bullet at a time, never by rewriting the file (the
  rewrite-everything approach slowly loses detail). With `learning: ask` the bullets an agent adds are marked
  `proposed` and only count once you accept them (`rovibe team carnet lea --accept c4`). Every change is a git
  commit, so any of them can be undone. Above `[memory] carnet_max` bullets the agent is asked to merge some.
- **Claude Code's own memory** is pointed into the vault (`autoMemoryDirectory` in the session settings): the
  employee's folder, or `_commun/`. Nothing is written to `~/.claude/projects/…/memory` any more.
- **Rights** (`rights` in the profile, `rovibe team edit lea --rights studio,publish`): `studio` and `assets` let
  the employee use those tools without asking you (without them, Claude Code asks, as for any agent); `publish`
  (`publish_saved`) and `cloud` (the `cloud_*` actions) are refused to an employee who does not have them, by
  Claude Code's permission rules and by RoVibe's MCP server (so Codex, OpenCode and Antigravity too).

## The memory cycle of a session

| When | What | Needs the agent? |
|---|---|---|
| Start (`SessionStart`, also after `/clear` or a compaction) | Briefing: who they are, what you expect, their playbook, your preferences, then the game's index, decisions and lessons (`briefing_chars`) | No |
| Each message (`UserPromptSubmit`) | Recall: the 3 to 5 notes that best match the message (`recall_max`), same game first, as a short list of paths; outdated notes, profiles and playbooks are left out | No |
| Before a compaction (`PreCompact`) | The session so far is archived, and Claude is told what to keep in its summary (goal, decisions, files, your corrections). A session on a mission also writes its handover note (`RELAIS.md`), which the briefing after the compaction brings back ([TEAM.md](TEAM.md)) | No |
| End of a turn (`Stop`) | The session is archived (at most every 10 minutes) | No |
| End of the session (`SessionEnd`) | Archived, and the mission's handover note updated; a coffee break starts if one is due, or the report of the day | No |

Codex and OpenCode have no hooks: they get the employee's briefing in their first message.

**Archives** are the session transcripts in plain text (your messages, the agent's answers, the files it touched),
indexed for search. They keep what summaries lose. `rovibe memory recall shop price` or the MCP tool
`memory_recall` finds passages; an employee only searches its own and `_commun/` unless given another.

## Coffee break

After `coffee_after_sessions` sessions and at least `coffee_min_hours` since the last one, the employee's last
`SessionEnd` starts a background run of `claude -p` (`coffee_model`, Haiku by default) that reads its new
archives and:

1. adds to its playbook the rules you taught it (with the `carnet_*` tools);
2. writes the game facts it learned as notes (with `replaces` when a fact changed);
3. keeps its `MEMORY.md` index short and up to date.

Once a week it also tidies: merges duplicate bullets, removes ones voted harmful, flags notes that contradict
each other. It can only read and write the vault: no shell, no web, no Studio. It stops after 20 minutes
and commits (its summary is the commit's text). `rovibe team pause-cafe lea --dry-run` shows what it would run.

The break is also when the **report of the day** is written, for you, by the same model but in a call of its own that
only reads the conversations and has no tool. It has its own rhythm: see [TEAM.md](TEAM.md#reports).

## Search by meaning

Word search misses a note that says "Robux price of the golden skin" when an agent asks "how much does the gold boat
cost". So searches (`memory_search`, `memory_recall`, the notes added to each message) also look for notes and
archive passages close in **meaning**, and mix both lists (reciprocal rank fusion: what both find comes first).
For the notes added to a message, a note found only by meaning must be close enough (`semantic_min`, cosine 0.5).
The asset library's cards are searched by meaning the same way, with the same model ([ASSETS.md](ASSETS.md#search)).

The meaning comes from a small embedding model run on your machine by [Ollama](https://ollama.com): Google's
**EmbeddingGemma** (300 M parameters, multilingual, about 600 MB in Ollama, runs on the CPU). Nothing leaves the
machine. Setup, once:

```bash
# install Ollama (https://ollama.com/download), then:
rovibe memory semantic --setup      # downloads the model into Ollama and embeds the vault
rovibe memory semantic              # status: server, model, vectors, waiting
```

Any OpenAI-compatible server works too (`embed_api = "openai"`: llama.cpp's `llama-server --embedding`, LM Studio).
Vectors are cut to `embed_dims` numbers (256 by default; EmbeddingGemma is trained for 768, 512, 256 and 128) and
kept in the database (`memory_vec`), one per note and one per archive passage (about 1 500 characters of whole
messages). A note or passage is embedded again only when its text changes. After agent turns, RoVibe starts
`rovibe memory embed` in the background (at most every two minutes, never two at once); a search only embeds its
own words (a few tens of milliseconds once the model is loaded; Ollama keeps it 30 minutes).

When Ollama is not running, or the model is missing, or `semantic = false`, every search uses words alone,
silently.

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
rovibe memory recall shop price --employee lea    # past sessions, word for word
rovibe memory log; rovibe memory undo <change>
rovibe memory semantic [--setup]; rovibe memory embed

rovibe team hire Lea --expect "Builds the shops and checks the prices with me" --cli claude --trait careful
rovibe team list; rovibe team show lea; rovibe team edit lea --learning ask
rovibe team carnet lea                            # --add "…", --edit c3 --text "…", --remove c3, --accept c3
rovibe team reports lea --unread                  # or a report file to read (marks it read)
rovibe team missions lea --new --title "Shop v2" --game boat-race --done-when "Prices tested in Studio"
rovibe team fire lea; rovibe team rehire lea
rovibe team pause-cafe lea --dry-run              # --report: only the report of the day; --due: what is due
rovibe team preferences                           # opens _toi/PREFERENCES.md
rovibe agent start --employee lea --game boat-race --task "…"
```

## In the window

The **Memory** page (Game group, Ctrl+2) has three views:

- **Every game** (the squares button, or "All games"): one card per game, with how many systems, decisions, lessons,
  scripts… its memory holds and its latest note.
- **Map**: the notes of a game as points, tied by their links; the game is in the middle of what nothing else ties
  together (dotted lines). A point has the colour of its kind and an emoji for its subject. Click a point to read its
  note beside the map, with its links; drag to move a point or the map, scroll to zoom. The buttons at the top show or
  hide a kind; the team's reports and missions are hidden at first, and so are the script modules of a game with more
  than 60. A search leaves only the matching points lit (Enter opens the best one). At most 400 points: the most linked.
- **List**: the same notes as cards, with a filter by kind.

An open note has **Open in Obsidian** (`obsidian://open?vault=…&file=…`) and a button for your editor. The ⋮ menu maps
the code (the module scan) and opens the vault folder. The page re-reads the vault when it is shown, when the window
gets the focus, and when files change.

**Emojis.** While a game's map is open, a small model (`icons_model`, Haiku by default) picks an emoji for each note
that has none, from its title and first line, 60 notes per call; a note is asked about once. Click the emoji of an open
note to choose another one: your choice is never replaced. They are kept in `_memory/.rovibe-icons.json`, not in the
notes. `rovibe memory icons --game <game>` does the same from a terminal, `--note "Shop" --emoji 🛒` sets one. With
`icons = false` each kind keeps its own emoji.

## Configuration

```toml
[memory]
briefing = true          # SessionStart briefing for agents started by RoVibe
briefing_chars = 3000
scan_on_import = true    # module map after `game import-place`
git = true               # version the vault with git
recall = true            # notes matching each message (UserPromptSubmit)
recall_max = 5
archives = true          # keep session transcripts
coffee = true            # background consolidation per employee
coffee_model = "haiku"
coffee_after_sessions = 3
coffee_min_hours = 12
reports = true           # one report per employee and day of work
report_after_min = 30    # written once they have been quiet this long, or when the session ends
carnet_max = 60          # playbook bullets before the agent is asked to merge some
semantic = true          # search by meaning too, when the embedding server answers
embed_url = "http://127.0.0.1:11434"
embed_api = "ollama"     # or "openai" (/v1/embeddings)
embed_model = "embeddinggemma"
embed_dims = 256         # changing it embeds everything again
semantic_min = 0.5       # how close a note found only by meaning must be to come with a message
icons = true             # let a small model pick the notes' emojis on the Memory page's map
icons_model = "haiku"
```

Move the vault with `rovibe env set-folder <env> memory /path/to/vault`.

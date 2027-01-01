# MCP tools

`rovibe mcp` is an MCP server on stdin/stdout for agents (official Rust SDK `rmcp`, single-threaded runtime,
~4 MB PSS idle). Register it once for every Claude Code project:

```bash
claude mcp add --scope user rovibe -- /full/path/to/rovibe mcp
```

(Use the full path: most MCP clients do not expand `~`.)

No tool can publish a place to players. That rule is enforced in code and tested (plan §8).

## Games

### `game_list`

Lists registered games. Argument: `environment` (optional).

```json
// call
{ "name": "game_list", "arguments": {} }
// result (text)
[ { "slug": "boat-game", "name": "Boat Game", "environment": "roblox", "universe_id": 1234567, "place_id": 7654321 } ]
```

### `game_show`

One game with its resolved folders and its context documents (game design, story… given by the user, see
[ADD_GAME.md](ADD_GAME.md#context-documents)). Argument: `game` (slug, id or exact name).

```json
{ "name": "game_show", "arguments": { "game": "boat-game" } }
```
```json
{
  "game": { "slug": "boat-game", "name": "Boat Game", "environment": "roblox", "universe_id": 1234567, "...": "..." },
  "folders": {
    "game": "/home/you/Roblox/Boat Game",
    "code": "/home/you/Roblox/Boat Game/code",
    "docs": "/home/you/Roblox/Boat Game/docs",
    "worlds": "/home/you/Roblox/Boat Game/worlds",
    "backups": "/home/you/Roblox/Boat Game/worlds/backups",
    "captures": "/home/you/Roblox/Boat Game/captures",
    "exports": "/home/you/Roblox/Boat Game/exports",
    "library": "/home/you/Roblox/_library"
  },
  "docs": [
    { "name": "GDD.md", "path": "/home/you/Roblox/Boat Game/docs/GDD.md", "bytes": 18234, "modified": 1765450000, "readable": true }
  ]
}
```

An unknown game returns a tool error (`isError: true`) with a message telling the agent to run `rovibe game list`.

## Locks

The owner of a lock taken through MCP is the agent's `rovibe mcp` process: it lives exactly as long as the Claude
Code session, so a session that ends frees its locks. Locks expire after `ttl_minutes` (default 15) unless renewed,
and never live past the hard cap (default 60 min after acquisition). A Claude Code agent's `studio` lock is also
released after `[locks] studio_idle_min` minutes (default 5) without a Studio tool call (Studio stays open, the place
is saved); the lock then carries `idle_s` and `last_used_at`. The user can let several hold a lock at once
(`[locks] studio_holders`, `gpu_holders`, 1 by default): each studio holder then works in its own Studio window, and
`queued` answers list every holder in `held_by`. See [STUDIO.md](STUDIO.md).

### `lock_acquire`

Arguments: `resource` (`studio` or `gpu`), `game` (optional), `ttl_minutes` (optional), `wait_seconds` (optional,
max 1800: wait in the FIFO queue).

```json
{ "name": "lock_acquire", "arguments": { "resource": "studio", "game": "boat-game", "wait_seconds": 600 } }
```
```json
{ "outcome": "acquired", "lock": { "resource": "studio", "holder_label": "agent:1234", "expires_at": 1796476500, "max_until": 1796479200, "...": "..." } }
```
Other outcomes: `already_held` (nothing changed), `queued` with `position` and `held_by` (when the wait ran out).

### `lock_renew`, `lock_release`, `lock_status`

`lock_renew { resource, ttl_minutes? }` extends your lock up to the hard cap. `lock_release { resource }` frees it;
releasing `studio` saves the open place (File > Save, never a publish), backs up the game's world and reports its
size (`ok`, `warn` above 80 MB, `too_big` above 100 MB). A session on the cloud place is never saved (its save
report says `NotSaved`). `lock_status {}` lists holders and the queue, `holders_allowed` (how many may hold
`studio` and `gpu` at once), and `studio_open` (game, kind, `studio_id`): what your Studio shows now.

## Studio

### `studio_switch`

You must hold `studio`. Arguments: `game`, `target` (`world` default: where all work on the place is done;
`scratch`; `cloud`: only to upload assets or test, since uploads rebuild the place from the world and erase work
done there; the answer then carries a `warning`). Opening the world first puts the code folder's scripts into it.

```json
{ "name": "studio_switch", "arguments": { "game": "boat-game", "target": "scratch" } }
```
```json
{ "studio_id": "…", "name": "boat-game-20261205-130000.rbxl", "kind": "scratch", "file": "/home/you/Roblox/Boat Game/worlds/scratch/boat-game-20261205-130000.rbxl", "reused": false }
```

Pass `studio_id` to every Studio MCP tool. What was open is saved first; if a save needs the user (a place never
saved, a playtest running…), nothing is closed and the tool returns an error to relay.

### `studio_test`

You must hold `studio` and have a session open (`studio_switch`). Puts the code folder's scripts into the open
place (`sync_code`, default true; never into the cloud place), starts a play test, runs a scenario (`scenario`: a
file of the code folder's `tests/`, such as `buy` for `tests/buy.scenario.luau`; or `code`) or plays for `seconds`
(default 10), reads the server's and the client's errors, takes a screenshot (`capture`, default true) and stops
the play test. A scenario runs on the server; it fails by raising an error or returning
`{ ok = false, message = "…" }`. The answer starts with `passed` or `failed`, lists the problems with
`file:line` in your code folder when known, and carries the screenshot. The report is kept in
`captures/tests/<date>-<name>/`. See [`CHECKS.md`](CHECKS.md).

```json
{ "name": "studio_test", "arguments": { "scenario": "buy" } }
```

### `studio_errors`

Errors and warnings in Studio's Output since your last call (`all: true` for everything), grouped and counted, with
`file:line` in your code folder when the script comes from it. Needs the studio lock and an open session.

### `studio_views`

Named camera views per game, in `captures/views.json`. `action`: `list`; `save` with `name` (the current Studio
camera, or `position` and `look_at`); `remove` with `name`; `capture` (all views, or `names`, at most 8) into
`captures/views/<date>/`. Each view comes back as one image with its previous capture on the left ("before",
with its date) and the new one on the right ("after"), also kept as `compare-<view>.jpg`; `compare: false` sends
the new picture alone. `labels: true` writes the names of the biggest things each view sees on the picture.

```json
{ "name": "studio_views", "arguments": { "action": "save", "name": "shop", "position": [10, 8, 20], "look_at": [0, 2, 0] } }
```

### `studio_film`

`{ frames?, every_ms?, play?, code?, warmup?, sync_code? }`. Films the game as one picture an agent reads in a
look: starts a play test (or films the Edit view with `play: false`), takes `frames` screenshots (default 8, 3 to
12) every `every_ms` (default 500, 100 to 5000), stops, and returns one sheet with the frames numbered in the
corner and their real time underneath. `code` runs once filming starts, on the server (in `task.spawn`, so it
may wait): what you want to see happen. Frames and sheet are kept in `captures/film/<date>/`. Needs the studio
lock and an open session.

```json
{ "name": "studio_film", "arguments": { "frames": 6, "every_ms": 300, "code": "workspace.Door.Open:Fire()" } }
```

### `studio_angles`

`{ target?, angles?, labels? }`. The selection in Studio (or `target`, a path such as `Workspace.Boat`) from the
front, the side, above and three-quarter (or the `angles` you list), framed to fit, in one picture with its size
in studs. `labels` (default true) writes the names of its biggest parts on the pictures. The camera goes back
where it was; the pictures are kept in `captures/angles/<date>/`.

### `studio_perf`

`{ seconds?, sync_code? }`. Starts a play test and measures for `seconds` (default 20, 5 to 60) the server
(heartbeat, physics steps, memory by kind, instances, moving parts, contacts, network) and for at most 10 s the
player's client (frame time, render CPU and GPU, draw calls, triangles, memory), then stops. The answer lists the
numbers, what is too heavy, and what got more than 20 % worse since the last measure of this game, kept in
`captures/perf/` (`last.json` is the reference). Studio on a computer is faster than a phone: compare measures with
each other. Needs the studio lock and an open session.

### `studio_ui_check`

`{ wait?, sync_code? }`. Starts a play test, waits `wait` seconds (default 2) after the player spawns, reads every
visible element of the player's screen and reports, with each element's path: text that doesn't fit, texts written over
each other (unless a panel in front hides one of them), text too small to read (under 12 px, or 1/60 of the screen's short
side: 18 px at 1080p), elements partly off the screen, buttons smaller than 44 px (too small for a finger), buttons under Roblox's top bar when the
screen ignores the inset, and buttons that cover each other. Returns a screenshot; everything is kept in
`captures/ui/<date>-<game>/`. Needs the studio lock and an open session.

### `studio_fuzz_remotes`

`{ only?, sync_code? }`. In a play test, the player's client sends every `RemoteEvent` and `RemoteFunction` (or those
whose path contains a word of `only`; at most 40) the input a cheater would: nothing, NaN, infinities, negative and
huge numbers, a 60 kB string, deep tables, wrong types, instances. After each remote RoVibe reads the server's
Output: the answer lists the remotes whose handler errors (with `file:line`) or whose `RemoteFunction` never
answers, and the ones that held. Kept in `captures/fuzz/`. Needs the studio lock and an open session.

### `studio_multiplayer_test`

`{ why, players?, scenario? | code?, timeout?, sync_code? }`. Asks the user first, with `why`, and waits for their
answer ([how](STUDIO_PLUGIN.md#you-allow-each-test)): refused or unanswered, it returns an error and nothing runs.
Through RoVibe's Studio plugin
([`STUDIO_PLUGIN.md`](STUDIO_PLUGIN.md)): a test with `players` Studio clients (2 by default, 1 to 8), the
scenario running on the server once every player has a character. Returns passed or failed, how many joined, and
the server's errors with `file:line`, and a picture of each player's path seen from above (start circle, end
square, deaths marked; `captures/tests/<date>-multiplayer-paths.png`); counts as the `playtest` proof. Needs the studio lock, an open session and
the plugin connected.

### `studio_world_diff`

`{ action, name? }`. Through the plugin: `snapshot` remembers the open place, `diff` lists the instances added,
removed and changed since (position, size, look, physics, source, ui, text, value, attributes, tags), up to 300
of each.

## Videos

Only for employees whose specialty is video editing (the tools are not listed for the others). See
[VIDEO.md](VIDEO.md).

- `video_project` `{ game?, title?, format?, video?, import?, name?, about? }`: starts a video (`title`), adds a clip
  the user recorded (`import`), or tells where the video stands: its music with the energy of each bar, its takes,
  its versions.
- `video_music` `{ game?, video?, all?, choose?, file?, user_said? }`: the game's musics to propose; then sets the one
  the user chose (`choose` an asset, or `file`). Refused without `user_said`, the user's words.
- `video_shoot` `{ video?, name, about?, seconds?, code?, client_code?, camera?, interface?, you_play?, warmup?, mute?,
  keep?, sync_code? }`: films Studio's view during a play test, without the game's music and with its sound effects.
  Needs the studio lock and an open session.
- `video_montage` `{ game?, video?, shots?, start_bar?, music_db?, sfx_db?, logo? }`: cuts the shots on the beats, mixes
  the sounds and makes a new version.

## Code checks

### `code_check`

Checks a game's Rojo project with `luau-lsp` (types), `selene` (lint), `stylua` (format) and `rojo build`, the
ones installed. Arguments: `game` (default: yours), `files` (default: the whole project), `checks`. Needs no lock.
Answers the errors and warnings with `file:line`, and which checks were skipped and why. See
[`CHECKS.md`](CHECKS.md).

```json
{ "name": "code_check", "arguments": { "files": ["src/server/Shop.server.luau"], "checks": ["types", "lint"] } }
```

### `game_map`

The game map, built from the Rojo project, the Luau code and the world file, without Studio or AI: scripts and what
they require, remotes (who fires, who listens, whether the server checks the client's values), DataStore and
MemoryStore names, tags and attributes (with the objects that carry them), and the problems this shows. Arguments:
`game` (default: yours), `section` (`scripts`, `remotes`, `data`, `tags`, `attributes`, `problems`), `filter`.
Without them: the one-page summary agents also get at the start of each session. See [`GAME_MAP.md`](GAME_MAP.md).

### `place_lint`

Checks the game's world file without Studio: unanchored parts that will fall, scripts where they never run, scripts
living only in the world, empty asset ids, parts too large, too many shadow lights, streaming off on a big map.
Argument: `game`. Needs no lock.

### `roblox_api`

Looks up Roblox's API dump: `query` is a class (`Humanoid`), a member (`Humanoid.MoveTo`), an enum
(`Enum.Material.Wood`) or a member name alone. Answers the signature, deprecation (and the replacement when known),
plugin-only security, enum items, or the close names when nothing matches.

```json
{ "name": "roblox_api", "arguments": { "query": "Humanoid:MoveTo" } }
```
```text
Humanoid:MoveTo(location: Vector3, part: Instance = nil) -> nil (Function)
```

## Assets

Search before making anything and take what fits (`assets_use`); what your MCP tools make is added for you, then
describe it (`assets_describe`); record Roblox ids after uploading (uploading an asset is not publishing a game).
See [ASSETS.md](ASSETS.md); the bundled `asset-reserve` skill teaches agents the routine.

### `assets_search`

`query?`, `kind?` (`model`, `sfx`, `music`, `voice`, `texture`, `image`, `vfx`, `animation`), `style?`,
`min_ms?`, `max_ms?`, `game?`, `limit?` (10, max 50), `include_rejected?`. Words and meaning: `coverage` is the share
of the query's words found, `similarity` (when search by meaning is on) the closeness in meaning.

```json
{ "name": "assets_search", "arguments": { "query": "wooden door creak", "kind": "sfx", "max_ms": 3000 } }
```
```json
[ { "id": 12, "kind": "sfx", "name": "Door creak", "file": "/home/you/Roblox/_library/sfx/door-creak.wav",
    "previews": ["~/Roblox/_library/.previews/3f/3f…png"], "duration_ms": 1800, "roblox_asset_ids": [1234567890],
    "style": "cartoon-pirate", "mood": "creepy", "games": ["boat-game"], "reused": 3, "coverage": 1.0,
    "similarity": 0.83 } ]
```

### `assets_use`, `assets_describe`, `assets_styles`

`assets_use { id, game? }`: take an asset instead of making one: links it to the game (default: the agent's), counts
the reuse, returns its file and Roblox ids. Rejected assets are refused.
`assets_describe { id, description?, name?, keywords?, style?, mood?, verdict?, variant_of? }`: fill in the card
(`verdict`: `kept`, `review`, `rejected`; a rejected asset is never offered again). `assets_styles { game? }`: the
styles in use, most used first. All three are allowed without asking.

### `assets_get`, `assets_register`, `assets_link_to_game`, `assets_mark_uploaded`

`assets_get { id }` returns the full record. `assets_register { file, name, description, kind?, keywords?, style?,
license?, origin_tool?, origin_prompt?, origin_seed?, recipe?, game? }` copies the file into the library (same
content → the existing asset, `outcome: "duplicate"`). `assets_link_to_game { id, game }`.
`assets_mark_uploaded { id, game, roblox_asset_id, permission? }`.

### `assets_override`

`{ query, justification, tool? }`: when a generation was refused because similar assets exist and none fits.
Returns a ticket that lets one call of that tool through within 10 minutes. The justification is journaled and
shown to the user.

## Agents

### `agent_status`

`{ state, note? }` with `state` = `waiting` (needs the user: a decision, a login, a file), `blocked` (stuck on
something outside the agent's control), `working` or `done`. Shown next to the agent in the sidebar; `waiting` and
`blocked` also raise a desktop notification. Only for sessions started by RoVibe (`ROVIBE_AGENT_ID` set): others get
an error. Hooks set the state on their own; this tool is for what hooks cannot see. See [ADD_AGENT.md](ADD_AGENT.md).

```json
{ "state": "waiting", "note": "Needs the Open Cloud key to upload the new sounds" }
```

### Orchestrator tools (`rovibe mcp --orchestrator`)

Only the Discord bot's orchestrator gets this server, never an agent: `agents_overview`, `agent_read`,
`agent_start`, `agent_send`, `agent_stop`. None publishes to players. See [DISCORD.md](DISCORD.md#how-it-works).

## Memory

The game memory vault ([MEMORY.md](MEMORY.md)). Searches cover every game unless one is given: reusing a system
from another game is the point. Notes are referred to by title or by path (`boat-race/Daily Rewards`,
`boat-race/modules/Data`).

### `memory_search`

With words, it also finds notes close in meaning when search by meaning is set up
([MEMORY.md](MEMORY.md#search-by-meaning)); `memory_recall` does the same over the archives.

`{ query?, game?, kind?, limit?, include_outdated? }` (limit 10 by default, 50 at most). Without words: the latest notes. Index notes
only come up when `kind` is `index`.

```json
[{ "path": "boat-race/Daily Rewards", "title": "Daily Rewards", "game": "boat-race", "kind": "system",
   "updated": "2026-12-05", "tags": ["economy"], "snippet": "«Streak» of 7 days stored in the DataStore…" }]
```

### `memory_read`

`{ note }`: the note's Markdown body, `game`, `kind`, `tags`, `files`, `updated`, `by`, `links` (and `unresolved`
link targets that have no note yet), `backlinks`, and the `assets` it uses (id, name, kind).

### `memory_related`

`{ note, depth? }` (1 to 3, default 1): `nodes` (note refs with their `distance`) and `edges` (`[from, to]` paths),
at most 60 nodes.

### `memory_write`

`{ note, game?, kind?, body, append?, tags?, files?, assets? }`. `game` defaults to the agent's own game
(`ROVIBE_GAME`); `_shared` writes a note for every game. An existing note of the same game with that title is
updated (`append` adds the text at the end); the previous version is kept in the vault's `.rovibe-history/`. The
author (`agent:<name>`) and date are recorded in the front matter. Returns `{ path, file, created, previous }`.
`replaces` (a note's title or path) records a fact that changed: the old note is kept, marked outdated, and
leaves searches; the answer then has `replaced`. There is no delete tool: removing notes is a user action.

### `memory_recall`

`{ query, employee?, game?, limit? }` (8 passages by default): searches past sessions word for word (the
archives). An employee's agent searches its own archives and `_commun/` unless `employee` names another.

### `carnet_add`, `carnet_edit`, `carnet_remove`, `carnet_vote`

Employees only (`ROVIBE_EMPLOYEE`): the agent's playbook, one bullet at a time. `carnet_add { text, source? }`
(one short rule, 400 characters at most, duplicates ignored; marked `proposed` when the profile says
`learning: ask`), `carnet_edit { id, text }`, `carnet_remove { id }`, `carnet_vote { id, useful }`. Each returns the
bullet, the number of bullets and `over_limit` (merge some). See [MEMORY.md](MEMORY.md#employees).

### `team_list`, `team_message`

Employees only. `team_list` gives the colleagues (`slug`, `name`, `specialty`, `games`, `state`, `works_on`) and
`late_answers` (answers that came after the previous session ended). `team_message { to, message, expect_answer?,
wait_minutes? }` writes to one, waking them when they are on a break, and returns the answer (it waits 10 minutes by default, 30
at most, 0 not at all; a later answer comes by itself). `team_message { answer_to, message }` answers a question. See
[TEAM.md](TEAM.md#employees-talk-to-each-other).

`assets_get` also lists the memory notes that use the asset (`memory_notes`).

## Gateway tools

`rovibe gateway` serves other MCP servers' tools as `<server>__<tool>`, plus `lister_mcp`, `demarrer_mcp`,
`arreter_mcp`, `logs_mcp` and `liberer_vram`. Generator tools gain `force` and `justification` arguments and may
answer `structuredContent.status = "existing_assets_found"` with `candidates` instead of generating. See
[GATEWAY.md](GATEWAY.md).

## Stats

### `live_summary`

`{ game? }`. Today's live numbers, computed by RoVibe from what the game's servers send ([LIVE.md](LIVE.md)),
seconds old: players online and peak, players and new players today, sessions, session length, playtime per
player, bounce, D1/D7/D30 so far and for the last full day, today's funnels, events and currencies. Reads the queue
first when nobody did in the last 30 s. Allowed without a prompt.

```
Live stats of « Boat Race » (today since local midnight):
- Online now: 14 on 2 server(s); peak today 31
- Players today: 212 (87 new); sessions: 260
- Session length: 11 min 40 s; playtime per player: 14 min 02 s
- Bounce (new players gone within 60 s): 18.4 % of 76
- D1: 21.3 % (17/80) yesterday's new players back today; last full day 24.1 % (21/87)
- Funnel Onboarding: Joined 87 (100 %) → FirstRace 61 (70 %) → FirstUpgrade 30 (34 %)
```

### `live_errors`

`{ game?, hours? }`. The errors players hit on the game's live servers over the last `hours` (default 24), grouped by
message and script, counted, with `file:line` in the code folder when the map knows the script. Needs the Live
module version 5 or later (it counts `ScriptContext.Error` on the server; client errors are not sent). Allowed
without a prompt.

## Players' feedback

What players send through the game's Feedback module ([FEEDBACK.md](FEEDBACK.md)). The three tools are allowed
without a prompt; with `stats.feedback_agent_replies = "draft"`, `feedback_reply` keeps the reply as a draft for
the developer.

### `feedback_list`

`{ game?, status?, kind?, limit? }`. Feedback newest first (`status`: `untriaged`, `open` (default), `new`, `read`,
`replied`, `ignored`, `drafts`, `all`), with counts, the rewards the game declared and whether replies are sent or
drafted. Reads the live stats first when nobody did in the last 30 s.

### `feedback_triage`

`{ id, summary?, category?, priority?, note?, status? }`. A neutral one-line summary the developer reads instead of
the player's words, a topic, a priority (1 urgent .. 3 low), what to do; `status: "ignored"` for spam or insults.

### `feedback_reply`

`{ id, text, reward?, amount? }`. A reply (at most 500 characters) and an optional reward from the game's list (at
most its `max`). Written to the player's data store entry; their server hands it over on their next visit.

## Places

### `publish_saved`

Refused to an employee without the `publish` right ([MEMORY.md](MEMORY.md#employees)).

`game?` (defaults to the agent's game), `file?` (a `.rbxl`/`.rbxlx`; defaults to the game's world file, with the
game's Rojo code merged in: see [PUBLISH.md](PUBLISH.md#what-is-sent-the-world-with-its-code)). A place without
any script is refused. Needs the studio lock (RoVibe saves the world in Studio first); refused while another agent
of the game is working, and while the place on Roblox holds work the world lacks (see `cloud_check`). Uploads the
place as a new **saved** version of the game's cloud place, which players never see, and returns the revision
number with the check's result (`cloud`).
Needs the `agent-save` key (universe-places, write). Claude Code asks the user before each call. Publishing to
players is done by the user in the window; no tool can do it. See [PUBLISH.md](PUBLISH.md).

```json
{ "game": "boat-race", "place_id": 7654321, "file": "/home/you/.local/state/rovibe/uploads/boat-race.rbxl", "size_bytes": 4182733, "scripts": 102, "code": "/home/you/Roblox/Boat Race/code/default.project.json", "world": "/home/you/Roblox/Boat Race/worlds/world.rbxl", "reused": false, "version": "42", "published": false }
```

### `cloud_check`

`game?`. Read only, pre-allowed. Whether the place on Roblox holds work the world file does not have (versions saved
outside RoVibe, what they add or change, Studio sessions on the cloud place): `blocked`, `summary`, `foreign`,
`lost` (`path`, `class`, `kind` added|script|changed|terrain, `instances`), `notes`. See
[PUBLISH.md](PUBLISH.md#the-world-is-the-only-source).

## Cloud actions (optional `agent-cloud` key)

An employee needs the `cloud` right ([MEMORY.md](MEMORY.md#employees)): without it these tools are refused, except
`cloud_api_find`, which only searches Roblox's documentation. With it they run without a question,
except `cloud_api_change`, asked every time. `game?` defaults to the agent's game. See
[CLOUD.md](CLOUD.md) for the key and Roblox's limits.

| Tool | Arguments | Does |
|---|---|---|
| `cloud_overview` | | The game's page in one answer: `game` (texts, devices, links), `audience`, `page_thumbnails`, `home_thumbnails`, `events`, `passes`, `products`, `badges`, `news`, `to_improve`, and `not_read` (what the key may not read) |
| `cloud_luau_run` | `script`, `place_version?`, `timeout_seconds?` (1–300, default 60) | Runs Luau on the place in a headless server; returns `state`, `results`, `error`, `logs` |
| `cloud_events_list` | `include_past?` | The game's events (id, title, times, visibility, categories) |
| `cloud_event_save` | `event_id?`, `title`, `subtitle`, `description`, `start_time`, `end_time`, `visibility`, `categories`, `tagline`, `place_id`, `images` | Creates an event (private by default) or changes the given fields of one |
| `cloud_event_delete` | `event_id` | Deletes an event |
| `cloud_thumbnails_list` | | The game page's thumbnails, in order |
| `cloud_thumbnail_add` | `file`, `alt_text?`, `position?` | Uploads an image and adds it to the thumbnails |
| `cloud_thumbnails_set` | `assets` | Keeps only these images, in this order |
| `cloud_icon_set` | `file?` or `asset?` | Sets the game icon |
| `cloud_home_thumbnails` | | Thumbnails of Roblox's Home page: ids, images, which are active, moderation, the running test |
| `cloud_home_thumbnails_set` | `files?`, `keep?`, `new_test?` | Uploads images and shows them on the Home page with those kept (5 at most) |
| `cloud_api_find` | `query?`, `group?`, `operation?` | Finds an operation of Open Cloud, or gives one in full (parameters, body, level) |
| `cloud_api_read` | `operation`, `params?`, `body?` | Calls a `read` operation on the game |
| `cloud_api_change` | `operation`, `params?`, `body?`, `files?` | Calls a `change` operation; asked each time |

## Blender (RoVibe's headless Blender)

One shared `blender -b` process, started on demand (or with the window) and stopped after `[blender] idle_minutes`
without a request. Each agent works in its own scene (named after the agent), so agents never see each other's
objects; requests run one at a time. Renders also appear on the window's Blender page. See [BLENDER.md](BLENDER.md).
`blender_scene`, `blender_check`, `blender_render`, `blender_show`, `blender_view_asset`, `blender_import` and `blender_reset` are
pre-allowed;
`blender_run` and `blender_export` ask the user (permission mode permitting).

| Tool | Arguments | Does |
|---|---|---|
| `blender_run` | `code` | Runs Blender Python in the agent's scene (`bpy`, `scene`, `Vector`, `math` defined); returns what it prints and `result` |
| `blender_scene` | | Objects of the scene: type, transform, dimensions, polygons, materials |
| `blender_check` | `max_tris?` | The model's numbers against Roblox's limits (triangles per mesh and in all, materials, UVs, non-manifold edges, loose vertices, empty faces, bone influences, textures, unapplied scale, size in metres and studs, origin), with `ok` and a list of problems: a few hundred tokens, before any render |
| `blender_render` | `views?`, `size?`, `engine?`, `yaw?`, `pitch?` | Renders the scene, framed on its objects, and returns the images (MCP image content) |
| `blender_show` | `files`, `label?` | Puts images the agent made (VFX textures, flipbooks, QA sheets) on the Blender page, in its scene's history, and returns them |
| `blender_view_asset` | `asset_id`, `views?` | Renders a 3D model of the asset library alone (iso and front by default) and returns the images |
| `blender_import` | `file?` or `asset_id?`, `clear?` | Imports a model (.fbx, .obj, .glb/.gltf, .stl, .dae, .usd, .blend) into the scene |
| `blender_export` | `file` | Saves the scene as .glb/.gltf, .fbx, .obj or .blend |
| `blender_reset` | | Empties the scene |

Views: `iso` (default), `front`, `back`, `right`, `left`, `top`, `iso_back`, or `camera` (the scene's camera).
`assets_search` and `assets_get` mark 3D models with `see_in_3d`, pointing agents to `blender_view_asset`.

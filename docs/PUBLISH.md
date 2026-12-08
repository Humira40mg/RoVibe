# Publishing places

RoVibe separates two things Roblox can do with a place file:

| | Who | How | Players see it |
|---|---|---|---|
| **Saved version** | agents, you | `rovibe publish-saved`, MCP `publish_saved` | no |
| **Published version** | you only | the publish dialog in the window (`Ctrl+Shift+P`) | yes |

A saved version is a new revision of the cloud place that you can open in Studio, compare, or publish later from
Studio or from RoVibe. It never reaches players.

Saved versions go through the Open Cloud Assets API: `PATCH https://apis.roblox.com/assets/v1/assets/{placeId}`
(multipart: a `request` part `{"assetId", "assetType": "Place", "published": false}` and the place file as
`fileContent`), then RoVibe polls the returned operation until Roblox gives the revision number. Publishing uses
Roblox's place publishing endpoint, `POST https://apis.roblox.com/universes/v1/{universeId}/places/{placeId}/versions?versionType=Published`
with the place file as the body, which answers the new `versionNumber`.

## The key

One key does both: `agent-save`, created from **your own account** (Creator Dashboard › Open Cloud › API Keys),
even for group games (group keys cannot upload or publish places), with the API system **universe-places**,
operation **write**, restricted to the experiences it is for. Add it from the window (menu › API keys… › Saved
versions) or with `ROVIBE_KEY_AGENT_SAVE` for a one-off run. It is stored in the desktop keyring (or a `0600` file).

To let RoVibe check the place on Roblox before each upload (see [below](#the-world-is-the-only-source)), add two
more permissions to the same key: **asset**, operation **read** (lists the place's versions) and **legacy-asset**,
operation **manage** (downloads a version to compare it). Without them uploads still work, with a weaker check.
`[sync] key` names another key if you prefer to keep them apart.

`universe-places:write` is all the place publishing endpoint asks for, so this key can technically publish: what
keeps agents to Saved versions is RoVibe's code and your confirmation, not the key (see below). Earlier versions of
RoVibe asked for a second, passphrase-encrypted `live-publish` key; it is no longer used, and a leftover
`<data dir>/keys/live-publish.enc` can be deleted.

## Saved versions (agents)

```bash
rovibe publish-saved --game boat-race                 # the game's world file, with its code
rovibe publish-saved --game boat-race --file my.rbxlx # another .rbxl/.rbxlx, sent as it is
rovibe publish-saved --game boat-race --overwrite-cloud     # you only: erase work found only on Roblox
rovibe publish-saved --game boat-race --while-agents-work   # you only: send while agents of the game are working
```

An agent's `publish_saved` needs the **studio lock**: RoVibe saves the world in Studio (when it has it open) before
reading it, and nobody else changes it meanwhile. It is refused while **another agent of the game is working** or
holds the studio lock, since an upload takes the whole code folder and world, their unfinished work included (the
refusal is journaled as `place.saved_refused`). Agents cannot pass `--overwrite-cloud` or `--while-agents-work`.

The game needs a cloud `place_id` (`rovibe game edit boat-race --place …`). Files over the size limit are refused
before upload.

## What is sent: the world with its code

A game whose code is a Rojo project (`<code>/default.project.json`, as `rovibe game import-place` makes) keeps its
scripts in `code/src/` and a world file without them: Rojo puts them back while you work in Studio. So the world
file alone is never sent. Every upload, saved or published, first assembles the place:

1. `rojo build` of the code project (`[studio] rojo`, default `rojo` on the PATH; for roblox-ts, compile first);
2. merged onto the world file the way `rojo serve` syncs: an instance of the code replaces the one at the same
   place (same name; any script class for a script), everything Rojo does not know stays as it is in the world;
3. checked: a place **without any script is refused**, with nothing sent (this check also applies to `--file`).

The assembled place is written to `<state dir>/uploads/<game>.rbxl`; the world file itself is not changed. While
neither the world file nor the code folder changed (sizes and modification times; `.git`, `node_modules` and
hidden folders are skipped), the next upload of the same game reuses it without running Rojo again. The result
(`scripts`, `code`, `reused`) is in the journal entry and in `--json`.

A game without a Rojo project is sent from its world file as it is, still checked for scripts. Each upload is written to the journal (`place.saved` or `place.saved_failed`, with the agent's name).

The MCP tool `publish_saved` is not pre-allowed in agent settings: Claude Code asks you before each call.

## The world is the only source

Every upload rebuilds the place on Roblox from the world file and the code folder. Whatever exists only in the
place on Roblox (built in a Studio session opened on the cloud place, or saved there by hand) is erased by the
next upload. So before each upload, saved or published, RoVibe looks for such work (`[sync] check`, on by default):

1. **Versions RoVibe did not make.** The journal holds the version number of every upload RoVibe made. Roblox lists
   the place's versions (Assets API, `asset:read`); any version after RoVibe's last one (or after one you accepted,
   below) was saved from somewhere else.
2. **What they hold.** RoVibe downloads its own last version and the newest one (`legacy-asset:manage`; kept under
   `<state dir>/cloud/<game>/`) and compares them with the place it is about to send: instances added on Roblox
   since its last upload (reported at the highest one, with how many instances it holds), scripts and properties
   changed there (moved, resized…), terrain edits, that the place to send does not have. Work the world has since
   received too is not reported, and neither is what the world deleted on purpose. On a 10 MB place this takes about
   a second and a half.
3. **Without a key that can read versions**, the Studio sessions RoVibe opened on the cloud place since its last
   upload stand in for them (`studio_session`, with who held the studio lock).

If work would be lost, the upload is **refused** and the error lists it, for example:

```
Refused: the place on Roblox has work the world file does not have. 9 versions (v43–v51) were saved on Roblox
since RoVibe's v42 (Studio on the cloud place), and 3 of their changes are not in the world file
Only in the cloud:
  - ReplicatedStorage/Assets/BoatSkins (Folder, 752 instances) added in the cloud
  - Workspace/Map/Reef (Folder, 26 instances) added in the cloud
  - Workspace/Map/Harbor/Inn (Model) and 16 instances in it changed in the cloud
```

Then either redo that work in the world (the usual answer), or decide it can go: tick **Erase it** in the publish
dialog, pass `--overwrite-cloud`, or accept the place as it is with `rovibe cloud accept --game <game>` (journal
`cloud.accepted`; its version becomes the new base). `rovibe cloud check --game <game>` (MCP `cloud_check`) shows
the same report without sending anything. Each upload's journal entry holds the check (`cloud`), the world file and
its modification time, and `overwrote_cloud` / `while_agents_work` when you overrode.

Agents are told the same rule: build, import and edit in Studio on the **world** (`studio_switch` target `world`);
open the cloud place only to upload assets (Studio grants Open Cloud permissions in a session on the cloud place)
or to test, then insert the assets in the world. `studio_switch` to the cloud answers with that warning, and when a
cloud session is saved (`lock_release`, or switching away) RoVibe says so and journals `cloud.saved`.

## Publishing to players (you)

Select the game in the sidebar, then `Ctrl+Shift+P`, the command palette ("Publish the selected game to players…")
or menu › Publish to players…, or the game's ⋯ menu in the sidebar › Publish to players…. The dialog assembles the
place (world + code, see above) and shows the place id, the world file with its age, the code folder, the number
of scripts and the size; it does not let you publish a place it cannot assemble or that has no scripts. It warns if a Studio
session is open on the world (save it first), and says so if the key is missing. It also runs the check above and
shows what the place on Roblox has that the world does not (Publish stays off until you redo it or tick **Erase
it**), and lists the agents at work on the game (tick **Publish anyway** to go on). Press **Publish** to confirm.

RoVibe backs up the world file, sends the assembled place as the published version, and writes `place.published`
(with the backup path, the version number, the script count, the world file and its age, the check, and what you
overrode) to the journal under your name. The game needs its place id; the experience id is
looked up from it when it is not set.

## What keeps agents from publishing

1. **Code.** The code that can ask for a Published version lives only in the window (`rovibe-gtk`). The `rovibe`
   binary (CLI and MCP server) does not link it; `rovibe-core` only knows saved versions.
2. **Interface.** Publishing is a confirmed action in the window, never a tool: `publish_saved` is the only place
   upload agents have, and it is not pre-allowed (Claude Code asks you before each call).
3. **Tests** (`crates/rovibe-cli/tests/no_agent_publish.rs`, `crates/rovibe-mcp/tests/locks_studio.rs`): `rovibe`
   does not depend on the window crate; neither the agent-facing sources nor the `rovibe` binary contain a published
   request; no CLI command or MCP tool publishes or takes a version type; `publish_saved` sends `"published":false`
   to a local mock server.

Honest limit: agents run as your user and have a shell, and the key in your keyring can publish. Code alone cannot
stop an agent from writing its own HTTP call with it; if that matters to you, keep agents in a permission mode that
asks before shell commands, or give agents no key and save from Studio yourself.

## Limits

- Open Cloud refuses places that contain some instance types (for example unions, EditableImage, EditableMesh,
  SurfaceAppearance, BaseWrap). RoVibe shows Roblox's error message as is; publish those places from Studio.
- Roblox rate-limits place uploads per key; a refused upload is reported, never retried in a loop.

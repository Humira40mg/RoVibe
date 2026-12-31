# Publishing places

RoVibe separates two things Roblox can do with a place file:

| | Who | How | Players see it |
|---|---|---|---|
| **Saved version** | agents, you | `rovibe publish-saved`, MCP `publish_saved` | no |
| **Published version** | you only | the publish dialog in the window (`Ctrl+Shift+P`), or `/publish` to your Discord bot | yes |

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

1. `rojo build` of the code project (`[studio] rojo`, default `rojo` on the PATH; for roblox-ts, RoVibe compiles first with the project's `rbxtsc`);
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
   upload stand in for them (`studio_session`, with who held the studio lock) — only those that may have changed
   the place: a session RoVibe saved, or one opened by someone whose Studio calls RoVibe does not see (you, an agent
   CLI without hooks). A Claude Code agent's cloud session changes nothing (see below), so it does not count.

**Agents never change the cloud place.** Agents open the cloud place only for what needs it: Studio's
`open_cloud_invoke` uses the Open Cloud permissions granted to that place (asset uploads, badges…), which a local
world file (place id 0) does not have; and play tests. In such a session RoVibe:

- never saves the place when it leaves it (switching away, `lock_release`, expiry): on a Team Create place every
  save is a new version on Roblox the world does not have;
- refuses, through the agent's Claude Code hook, every Studio call that would change or save it: `execute_luau` and
  input in the Edit data model (Client and Server, during a play test, are thrown away), `insert_asset`,
  `multi_edit`, `generate_*`, `auto_setup_avatar`, `segment_mesh`, `open_plugin`, `subagent`, `save_place`, and
  `open_cloud_invoke` requests that write to the place itself. The refusal tells the agent to `studio_switch` to
  the world and do it there.

So several agents can work on one game at once and each sees the others' work: they all build in the same world
file (one at a time in Studio, with the studio lock) and change scripts in the same code folder; the cloud place is
only a window for uploads and tests. Your Publish stays one click.

**Work found on Roblox is brought into the world** (`[sync] merge`, on by default) when the key can read and
download versions: as a three-way merge between RoVibe's last upload, the newest version on Roblox and the world.
Instances added on Roblox are copied under the same parent in the world; properties changed there are set in the
world unless the world changed them too (the world keeps its own, reported as a conflict); scripts edited there are
written to their file in the code folder (found with `rojo sourcemap`), or into the world for scripts Rojo does not
own, unless that file changed too; a script added under a folder Rojo owns becomes a new file next to its siblings.
Nothing is deleted. The world is backed up first, and the journal gets `cloud.merged` with what was brought in.
When everything was, the merged version becomes the new base; what could not be placed keeps blocking uploads.
This runs when RoVibe opens a game's world in Studio (so agents start from all of the game), when you open the
Publish dialog, and with `rovibe cloud merge --game <game>`. It waits while Studio has the world open (Studio's
next save would undo it). roblox-ts projects get no script files written (they are compiled from TypeScript).

**The key.** For the exact check and the merge, the `agent-save` key (or `[sync] key`) needs, besides
universe-places (write): **Assets › Read** (`asset:read`) and **Legacy Assets › Manage** (`legacy-asset:manage`).
Add them on create.roblox.com › Open Cloud › API Keys › edit the key, for the same experience. Without them the
publish dialog and refusals say which one is missing, and RoVibe goes by Studio sessions as above.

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
open the cloud place only for Open Cloud calls and tests, then insert the assets in the world. `studio_switch` to
the cloud answers with that warning. If a cloud session is saved anyway (one you opened), RoVibe journals
`cloud.saved` and that session counts in the check.

## Publishing to players (you)

Select the game in the sidebar, then `Ctrl+Shift+P`, the command palette ("Publish the selected game to players…")
or menu › Publish to players…, or the game's ⋯ menu in the sidebar › Publish to players…. The dialog assembles the
place (world + code, see above) and shows the place id, the world file with its age, the code folder, the number
of scripts and the size; it does not let you publish a place it cannot assemble or that has no scripts. It warns if a Studio
session is open on the world (save it first), and says so if the key is missing. It also runs the check above and
shows what the place on Roblox has that the world does not, after bringing it into the world when the key allows
(above; the dialog says what it brought in). Publish stays off only while something is left that it could not
bring in: redo it or tick **Erase it**. It lists the agents at work on the game (tick **Publish anyway** to go on).
Press **Publish** to confirm.

RoVibe backs up the world file, sends the assembled place as the published version, and writes `place.published`
(with the backup path, the version number, the script count, the world file and its age, the check, and what you
overrode) to the journal under your name. The game needs its place id; the experience id is
looked up from it when it is not set.

### From Discord

`/publish` ([`DISCORD.md`](DISCORD.md#publish-a-game)) shows the same checks in a message, with a button. The window
does the work: the bot is a process it started, and asks it through their pipe (stdin and stdout, one JSON object per
line):

- `check`: assembles the place, brings in the work found on Roblox when the key allows, runs the check above and gives
  the lines to show. When the game can go out, it also gives the id of this check, kept in the window's memory only.
- `publish` with that id: once, within 10 minutes, and only if the assembled place is still the one that was
  shown and nobody saved other work on Roblox meanwhile. The world is backed up and the journal gets `place.published`
  with `"from": "discord"`.

**Erase it** does not exist there: when publishing would erase work found only on Roblox, use the window. Agents at work
on the game are listed, and the button then says **Publish anyway**.

## What keeps agents from publishing

1. **Code.** The code that can ask for a Published version lives only in the window (`rovibe-gtk`). The `rovibe`
   binary (CLI and MCP server) does not link it; `rovibe-core` only knows saved versions.
   The Discord bot only passes your button press to the window that started it: it asks nothing for anyone
   but the owner's account, `rovibe discord run` started by anyone else has no window to ask, and the orchestrator
   has no publishing tool.
2. **Interface.** Publishing is an action you confirm in the window or with a button on Discord, never a tool: `publish_saved` is the only place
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

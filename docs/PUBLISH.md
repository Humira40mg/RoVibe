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

`universe-places:write` is all the place publishing endpoint asks for, so this key can technically publish: what
keeps agents to Saved versions is RoVibe's code and your confirmation, not the key (see below). Earlier versions of
RoVibe asked for a second, passphrase-encrypted `live-publish` key; it is no longer used, and a leftover
`<data dir>/keys/live-publish.enc` can be deleted.

## Saved versions (agents)

```bash
rovibe publish-saved --game boat-race                 # the game's world file
rovibe publish-saved --game boat-race --file my.rbxlx # another .rbxl/.rbxlx
```

The game needs a cloud `place_id` (`rovibe game edit boat-race --place …`). Files over the size limit are refused
before upload. Each upload is written to the journal (`place.saved` or `place.saved_failed`, with the agent's name).

The MCP tool `publish_saved` is not pre-allowed in agent settings: Claude Code asks you before each call.

## Publishing to players (you)

Select the game in the sidebar, then `Ctrl+Shift+P`, the command palette ("Publish the selected game to players…")
or menu › Publish to players…. The dialog shows the place id, the file with its size and age, warns if a Studio
session is open on the world (save it first), and says so if the key is missing. Press **Publish** to confirm.

RoVibe backs up the world file, sends it as the published version, and writes `place.published` (with the backup
path and the version number) to the journal under your name. The game needs its place id; the experience id is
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

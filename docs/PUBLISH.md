# Publishing places

RoVibe separates two things Roblox can do with a place file:

| | Who | How | Players see it |
|---|---|---|---|
| **Saved version** | agents, you | `rovibe publish-saved`, MCP `publish_saved` | no |
| **Published version** | you only | the publish dialog in the window (`Ctrl+Shift+P`) | yes |

A saved version is a new revision of the cloud place that you can open in Studio, compare, or publish later from
Studio or from RoVibe. It never reaches players.

Both go through the Open Cloud Assets API: `PATCH https://apis.roblox.com/assets/v1/assets/{placeId}` (multipart:
a `request` part `{"assetId", "assetType": "Place", "published": false|true}` and the place file as `fileContent`),
then RoVibe polls the returned operation until Roblox gives the revision number.

## Keys

Create both keys from **your own account** (Creator Dashboard › Open Cloud › API Keys), even for group games: group
keys cannot upload or publish places. Restrict each key to the experiences it is for.

| RoVibe key | Roblox permissions | Stored |
|---|---|---|
| `agent-save` | API system **universe-places**, operation **write** | desktop keyring (or a `0600` file) |
| `live-publish` | **universe-places** write **and** API system **universe**, operation **publish** | encrypted with your passphrase |

Add `agent-save` from the window (menu › API keys…) or with `ROVIBE_KEY_AGENT_SAVE` for a one-off run. Never give
`agent-save` the publish operation: that permission is what makes Roblox itself refuse a publish attempted with it.

`live-publish` is only ever typed into the publish dialog. RoVibe encrypts it with your passphrase (Argon2id key
derivation, ChaCha20-Poly1305) in `<data dir>/keys/live-publish.enc` and decrypts it in memory each time you publish.
"Forget the key" in the dialog deletes the file.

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
or menu › Publish to players…. The dialog shows the place id, the file with its size and age, and warns if a Studio
session is open on the world (save it first). To publish:

1. the first time, paste the `live-publish` key and choose a passphrase (8 characters or more, typed twice);
   afterwards, type the passphrase;
2. type the game's name exactly;
3. press **Publish**.

RoVibe backs up the world file, uploads it as a published version, and writes `place.published` (with the backup
path and the revision) to the journal under your name.

## What keeps agents from publishing

1. **Code.** The code that can send `"published": true` lives only in the window (`rovibe-gtk`). The `rovibe`
   binary (CLI and MCP server) does not link it; `rovibe-core` only knows saved versions.
2. **Keys.** The only key agents can use cannot publish, and the key that can is encrypted with a passphrase that
   only you type.
3. **Interface.** Publishing is a confirmed action in the window: typed game name plus passphrase.
4. **Tests** (`crates/rovibe-cli/tests/no_agent_publish.rs`, `crates/rovibe-mcp/tests/locks_studio.rs`): `rovibe`
   does not depend on the window crate; neither the agent-facing sources nor the `rovibe` binary contain a published
   request; no CLI command or MCP tool publishes or takes a version type; `publish_saved` sends `"published":false`
   to a local mock server.

Honest limit: agents run as your user and have a shell. Code alone cannot stop one from writing its own HTTP call,
which is why the publish-capable key never sits unencrypted on disk.

## Limits

- Open Cloud refuses places that contain some instance types (for example unions, EditableImage, EditableMesh,
  SurfaceAppearance, BaseWrap). RoVibe shows Roblox's error message as is; publish those places from Studio.
- Roblox rate-limits place uploads per key; a refused upload is reported, never retried in a loop.

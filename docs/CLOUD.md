# Cloud actions for agents (`agent-cloud` key)

With an optional `agent-cloud` key, agents can act on your experience on Roblox through Open Cloud:

| What | MCP tool | CLI | Permission on the key |
|---|---|---|---|
| Run Luau on the place in a headless server (tests) | `cloud_luau_run` | `rovibe cloud luau` | `universe.place.luau-execution-session:write` |
| List, create, change, delete game events | `cloud_events_list`, `cloud_event_save`, `cloud_event_delete` | `rovibe cloud events …` | `universe.event:read`, `universe.event:write` |
| Game page thumbnails: list, upload and add, reorder or remove | `cloud_thumbnails_list`, `cloud_thumbnail_add`, `cloud_thumbnails_set` | `rovibe cloud thumbnails …` | `asset:read`, `asset:write` |
| Game icon | `cloud_icon_set` | `rovibe cloud icon` | `asset:write` |

None of these tools is pre-allowed in agent settings: Claude Code asks you before each call, so you see the event
text, the image or the script first. Every change is written to the journal (`cloud.*`) under the agent's name.
Nothing here publishes a place.

## The key

Create it on create.roblox.com › Creator Dashboard › Open Cloud › API Keys, from **your own account** (also for group
games), restricted to the experiences agents may touch, with the permissions above (leave out what you do not want
agents to do: a call without its permission fails with Roblox's 403 and says which permission is missing). Add it in
the window (menu › API keys… › Cloud actions for agents) or with `rovibe stats key set agent-cloud`. Like the other
keys it lives in the desktop keyring (or a `0600` file), never in the config, the database or the logs.

## Luau tests in the cloud

`cloud_luau_run(script, place_version?, timeout_seconds?)` creates a Luau Execution task
(`POST /cloud/v2/universes/{u}/places/{p}[/versions/{v}]/luau-execution-session-tasks`), waits for it, and returns its
state, what the script returned (`results`) and what it printed (`logs`, last 300 lines). Use it to check server code
against the real place: save a version first with `publish_saved`, then run on that version. Limits from Roblox: no
physics, 5 minutes per task, changes to the place are not kept, at most 10 unfinished tasks per place, and 5 new
tasks per minute per key owner. Calls the script makes to DataStores and other cloud services are real.

## Game events

`cloud_event_save` creates an event when no `event_id` is given (title, subtitle, start and end times in RFC 3339 are
required; it is **private** unless `visibility` is `public`) and changes the given fields of an existing one
otherwise. Categories are Roblox's (`newSeason`, `festival`, `quest`…). For a group-owned experience, the group hosts
the event (RoVibe looks up the owner on Roblox's public developer API). Endpoints:
`/virtual-events/v3/universes/{u}/game-events` and `/virtual-events/v3/game-events/{id}`.

## Icon and thumbnails

Images are uploaded with the Assets API as Open Use images owned by the experience's owner (user or group), then set
with `PATCH /assets/v1/assets/{placeId}?updateMask=previews` (the full ordered list) or `updateMask=icon`. Players see
the change at once. Homepage thumbnails (the personalization API) are not covered yet.

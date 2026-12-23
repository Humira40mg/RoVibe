# Cloud actions for agents (`agent-cloud` key)

With an optional `agent-cloud` key, agents can see and change your games on Roblox through Open Cloud:

| What | MCP tool | CLI | Permission on the key |
|---|---|---|---|
| The whole page in one answer: texts, players, thumbnails, events, shop, badges, news, what to improve | `cloud_overview` | `rovibe cloud info` | the read permissions below; a part the key may not read is listed in `not_read` |
| Game events, with their images | `cloud_events_list`, `cloud_event_save`, `cloud_event_delete` | `rovibe cloud events …` | `universe.event:read`, `universe.event:write` (images: `asset:write`) |
| Game page thumbnails: list, upload and add, reorder or remove | `cloud_thumbnails_list`, `cloud_thumbnail_add`, `cloud_thumbnails_set` | `rovibe cloud thumbnails …` | `asset:read`, `asset:write` |
| Home page thumbnails, which Roblox tests against each other | `cloud_home_thumbnails`, `cloud_home_thumbnails_set` | `rovibe cloud home …` | `universe.thumbnail:read`, `universe.thumbnail:write` |
| Game icon | `cloud_icon_set` | `rovibe cloud icon` | `asset:write` |
| Any other operation: name and description, translations, passes, products, badges, news, configs, A/B tests, analytics, server logs, restarts… | `cloud_api_find`, `cloud_api_read`, `cloud_api_change` | `rovibe cloud api find`, `show`, `call` | said by each operation |
| Run Luau on the place in a headless server (tests) | `cloud_luau_run` | `rovibe cloud luau` | `universe.place.luau-execution-session:write` |

An employee needs the `cloud` right for these tools. With it they run without a question from Claude Code, except
`cloud_api_change`, asked every time; an agent that is not an employee is asked for each. Every change is written to the journal (`cloud.*`) under the agent's name. Nothing here publishes
a place. The `roblox-cloud` book teaches agents to look first, show you the image or the text, and keep the old value.

None of this has been checked against the real Roblox yet: requests follow Roblox's published description of its API
and are tested on a fake server.

## The key

In the window: menu › *API keys…* › *Cloud actions for agents* › **Create on Roblox**. It opens Roblox's form with the
permissions ticked for the games RoVibe knows (`rovibe cloud key` prints the same link). Give the key a name, save it,
copy it and paste it in the dialog, or use `rovibe stats key set agent-cloud`. Create it from **your own account** (also
for group games). The dialog and `rovibe cloud key` then ask Roblox what the key can do and say what it lacks.

- Untick what you do not want agents to do: a call without its permission fails and names the missing one.
- `legacy-universe:manage` (translations of the page) is a broad permission on Roblox's side. RoVibe uses it for the
  operations listed as `change` only; untick it if you do not translate.
- Creating badges needs `legacy-universe.badge` *manage and spend Robux*, left out of the link: add it yourself if you
  want agents to create the free ones.
- Bans, messages to players and group announcements are left out too.
- Roblox expires a key nobody used for 60 days.

Like the other keys it lives in the desktop keyring (or a `0600` file), never in the config, the database or the logs.

## Any operation of Open Cloud

RoVibe reads Roblox's own description of Open Cloud (the `openapi.json` of its documentation, fetched once a week, kept
in `~/.local/share/rovibe/roblox/open-cloud.json`), so new operations appear without a new RoVibe. Each has a level:

- **read**: agents with the `cloud` right call it freely (`cloud_api_read`).
- **change**: `cloud_api_change`, asked each time; on the command line, `--yes`.
- **refused**: publishing, replacing or restoring a place, opening, closing or creating a game, players' saves (data
  stores and memory stores) and Luau execution (it has its own tool), secrets, money and account settings, ads, and every
  kind of permission RoVibe does not know. A call with a cost above 0 Robux is refused too, and so is one that names
  another game.

```sh
rovibe cloud api find create badge
rovibe cloud api show Cloud_UpdatePlace
rovibe cloud api call Cloud_UpdatePlace --game boat-race --param updateMask=description \
  --body '{"description": "Sail, trade, sink your friends."}' --yes
```

The game's own ids are filled in. Long analytics queries are followed to their result.

## Whose assets

Roblox gives an upload to the account that sends it, unless the request names a group. In a group's game that is
wrong: animations and sounds of another owner may not play there, and the other members cannot use the files. So agents
upload in the name of **the owner of the game's place**, which RoVibe reads from Roblox (public, no key needed),
keeps with the game (`game_show`: `owner`) and reads again once a day.

- Each session is told the owner in its brief, and gets it as `ROBLOX_GROUP_ID` or `ROBLOX_USER_ID` (the other one is
  emptied), which the bundled `upload.mjs` and most upload scripts read.
- Before a Studio tool uploads something, the agent's Claude Code hook checks the name on it and refuses another one,
  with the lines to write instead (journal `assets.upload_denied`): `open_cloud_invoke` creating an asset,
  `execute_luau` calling `CreateAssetAsync` or `CreatePlatformContentAsync` without the owner's `CreatorId` and
  `CreatorType`, and, in a group's game, `upload_image`, which cannot name one. When Roblox does not say who the
  owner is, uploads wait.
- `cloud_api_change` writes the owner into a new asset and refuses another; `cloud_luau_run` checks the script.

Not checked: a script or another MCP server that uploads by itself with its own settings, Studio's `generate_*`
tools, and agent CLIs without hooks (they only have the brief). Assets already uploaded under your account stay there.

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
otherwise. `images` takes 16:9 files, uploaded first, or image ids. Categories are Roblox's (`newSeason`, `festival`, `quest`…). For a group-owned experience, the group hosts
the event (RoVibe looks up the owner on Roblox's public developer API). Endpoints:
`/virtual-events/v3/universes/{u}/game-events` and `/virtual-events/v3/game-events/{id}`.

## Icon and thumbnails

Images are uploaded with the Assets API as Open Use images owned by the experience's owner (user or group), then set
with `PATCH /assets/v1/assets/{placeId}?updateMask=previews` (the full ordered list) or `updateMask=icon`. Players see
the change at once.

Home page thumbnails are another list (Roblox's thumbnail personalization): 1 to 5 active images, 16:9, 1920×1080 and
3 MB at most. With 2 or more, Roblox tests them and shows each player the one that makes them play. New images join the
active ones unless `keep` says which stay; `new_test` starts the numbers from zero.

# MCP tools

`rovibe mcp` is an MCP server on stdin/stdout for agents (official Rust SDK `rmcp`, single-threaded runtime,
~4 MB PSS idle). Register it once for every Claude Code project:

```bash
claude mcp add --scope user rovibe -- /full/path/to/rovibe mcp
```

(Use the full path: most MCP clients do not expand `~`.)

No tool can publish a place to players. That rule is enforced in code and tested (plan §8).

## Available now (phase 1)

### `game_list`

Lists registered games. Argument: `environment` (optional).

```json
// call
{ "name": "game_list", "arguments": {} }
// result (text)
[ { "slug": "boat-game", "name": "Boat Game", "environment": "roblox", "universe_id": 1234567, "place_id": 7654321 } ]
```

### `game_show`

One game with its resolved folders. Argument: `game` (slug, id or exact name).

```json
{ "name": "game_show", "arguments": { "game": "boat-game" } }
```
```json
{
  "game": { "slug": "boat-game", "name": "Boat Game", "environment": "roblox", "universe_id": 1234567, "...": "..." },
  "folders": {
    "game": "/home/you/Roblox/Boat Game",
    "code": "/home/you/Roblox/Boat Game/code",
    "worlds": "/home/you/Roblox/Boat Game/worlds",
    "backups": "/home/you/Roblox/Boat Game/worlds/backups",
    "captures": "/home/you/Roblox/Boat Game/captures",
    "exports": "/home/you/Roblox/Boat Game/exports",
    "library": "/home/you/Roblox/_library"
  }
}
```

An unknown game returns a tool error (`isError: true`) with a message telling the agent to run `rovibe game list`.

## Coming

Locks and `studio_switch` (phase 2), asset library tools including `assets_search` and `assets_override` (phase 3),
`agent_status` (phase 4), `stats_summary` (phase 5), `publish_saved` (phase 6). Planned signatures: plan §9.

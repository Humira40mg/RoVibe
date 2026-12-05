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

## Locks

The owner of a lock taken through MCP is the agent's `rovibe mcp` process: it lives exactly as long as the Claude
Code session, so a session that ends frees its locks. Locks expire after `ttl_minutes` (default 15) unless renewed,
and never live past the hard cap (default 60 min after acquisition).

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
size (`ok`, `warn` above 80 MB, `too_big` above 100 MB). `lock_status {}` lists holders and the queue.

## Studio

### `studio_switch`

You must hold `studio`. Arguments: `game`, `target` (`world` default, `scratch`, `cloud`).

```json
{ "name": "studio_switch", "arguments": { "game": "boat-game", "target": "scratch" } }
```
```json
{ "studio_id": "…", "name": "boat-game-20261205-130000.rbxl", "kind": "scratch", "file": "/home/you/Roblox/Boat Game/worlds/scratch/boat-game-20261205-130000.rbxl", "reused": false }
```

Pass `studio_id` to every Studio MCP tool. What was open is saved first; if a save needs the user (a place never
saved, a playtest running…), nothing is closed and the tool returns an error to relay.

## Coming

Asset library tools including `assets_search` and `assets_override` (phase 3), `agent_status` (phase 4), memory
tools (phase 5), `stats_summary` (phase 6), `publish_saved` (phase 7). Planned signatures: plan §9.

---
name: luau-rojo
description: Write Roblox game code in Luau, synced into Studio with Rojo. Use for any code change in this project. This project does not use TypeScript.
---
<!-- Installed by RoVibe for Luau games. RoVibe may rewrite this file. -->

# Luau with Rojo in this project

This game is written in **Luau**. Rojo syncs `src/` into Studio following `default.project.json`.
**Do not** introduce roblox-ts, TypeScript, `package.json`, `tsconfig.json` or npm here.

## Files and names (Rojo)

- `Name.server.luau` → Script, `Name.client.luau` → LocalScript, `Name.luau` → ModuleScript.
- A folder with `init.luau` (or `init.server.luau` / `init.client.luau`) is a script whose children are the other
  files of the folder.
- `Name.meta.json` / `init.meta.json` set properties (`{"properties": {"Enabled": false}}`) or keep instances that
  are only in the place: `{"ignoreUnknownInstances": true}`.
- See `default.project.json` for which service each folder of `src/` maps to.

## The place file

Parts, models, UI and some scripts live in the world file, not in `src/`. If `IMPORT.md` exists, read it: it lists
the scripts still inside the place. Change the world in Studio (through the Studio MCP, holding the RoVibe `studio`
lock), and code in `src/`.

## Style

- Start new modules with `--!strict` and type public functions.
- `local Players = game:GetService("Players")` at the top; require modules by path from their service:
  `require(game:GetService("ReplicatedStorage").Shared.Module)`.
- Validate every argument that arrives through a `RemoteEvent` / `RemoteFunction` on the server. In a game
  that describes its remotes in a `.blink` file, add remotes there (`roblox-libraries` book), not by hand.
- Keep behaviour identical when restructuring: move code, then test in a scratch copy (`studio_switch` with
  `target: scratch`) before touching the real world.

## Write less code

Before writing anything, stop at the first rung that works: 1. does it need to exist? 2. does this game already do
it (`game_map`, grep)? 3. does a Roblox service do it? 4. the Luau standard library? 5. a package the game has, or a
proven one from the `roblox-libraries` book (ProfileStore, Trove, Promise, Vide, Blink)?
6. one line? 7. otherwise the minimum, with no options nobody asked for. For features and bugs, follow the
`roblox-method` skill (spec, small steps, scenario first, debugging).

## Checks

You are not done until you have checked your work. Fix every problem you added; old ones are not yours.

- `code_check` (rovibe MCP) runs `luau-lsp` (types, with the Roblox API and this project's instance tree),
  `selene`, `stylua`, `rojo build`, `luauperf` (slow or leaking code) and the Lune logic tests in
  `tests/unit/*.spec.luau`, and answers with `file:line`. Run it after a change and before you finish.
  (`rovibe check` does the same from a shell.) Claude Code sessions are also checked after each edit and before
  they stop.
- A feature is only done when it ran. With the studio lock and a session open (`studio_switch`, `scratch` for
  risky tests): `studio_test` puts this folder's scripts in the place, plays, runs a scenario, returns the server
  and client errors with a screenshot, and stops. Write scenarios in `tests/<name>.scenario.luau`: server code that
  exercises the feature and raises an error or returns `{ ok = false, message = "…" }` when it is wrong.
- `studio_errors` lists what went wrong in Studio's Output since your last call, with the file and line here.
- For anything visible, save a camera view once (`studio_views` action `save`) and `capture` after your change: you
  get the previous picture and the new one side by side (`labels: true` names what is on them).
- For anything that moves (doors, effects, spawns, animations): `studio_film`, one sheet of numbered, timed frames.
  For a model you built or changed: `studio_angles`, front, side, top and three-quarter in one image.
- After a change that adds parts, effects, loops or UI: `studio_perf` (what got heavier since the last measure).
  After any UI change: `studio_ui_check` (texts that don't fit, overlap or are too small, buttons too small or off the screen).
- After adding or changing a remote: `studio_fuzz_remotes` (bad input from a cheater; every handler must hold).
- What needs several players (spawns, teams, shared state): `studio_multiplayer_test`. The
  user allows each one, so write the scenario well first and say in `why` what it checks. Before changing the world
  with `execute_luau`, `studio_world_diff` action `snapshot`; afterwards `diff`, to see you changed only that.
- Once the game is live, `live_errors` lists the errors players hit, with the file and line here.
- Your mission lists the checks it needs; do the ones it names.

Never invent an API: check https://create.roblox.com/docs when unsure.

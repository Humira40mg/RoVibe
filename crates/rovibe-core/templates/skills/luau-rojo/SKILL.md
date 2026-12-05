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
- Validate every argument that arrives through a `RemoteEvent` / `RemoteFunction` on the server.
- Keep behaviour identical when restructuring: move code, then test in a scratch copy (`studio_switch` with
  `target: scratch`) before touching the real world.

## Checks

- `rojo build -o /tmp/check.rbxl` must succeed.
- Use `selene` and `stylua` if they are configured in this folder.

Never invent an API: check https://create.roblox.com/docs when unsure.

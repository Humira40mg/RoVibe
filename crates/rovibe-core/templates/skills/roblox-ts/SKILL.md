---
name: roblox-ts
description: Write Roblox game code in TypeScript with roblox-ts (rbxtsc) and Rojo. Use for any code change in this project; never write Luau files by hand here.
---
<!-- Installed by RoVibe for roblox-ts games. RoVibe may rewrite this file. -->

# roblox-ts in this project

This game is written in **TypeScript** and compiled to Luau by **roblox-ts** (`rbxtsc`). Rojo syncs the compiled
output into Studio. Edit `.ts` files under `src/`; never edit `out/` (generated) or write `.luau` files by hand.

## Layout (from the official `npm init roblox-ts` game template)

| Source | Compiled to | In the game |
| --- | --- | --- |
| `src/server/` | `out/server/` | `ServerScriptService.TS` |
| `src/shared/` | `out/shared/` | `ReplicatedStorage.TS` |
| `src/client/` | `out/client/` | `StarterPlayer.StarterPlayerScripts.TS` |
| `node_modules/@rbxts/` | — | `ReplicatedStorage.rbxts_include.node_modules.@rbxts` |

- `name.server.ts` becomes a Script, `name.client.ts` a LocalScript, any other `.ts` a ModuleScript.
- Imports use paths from `src/` (`baseUrl`), e.g. `import { makeHello } from "shared/module";`.
- Server code never imports from `client/` and the other way round; shared code goes in `shared/`.

## Commands

- `npm install` once, then `npx rbxtsc -w` (or `npm run watch`) to compile on save.
- `rojo serve` in a second terminal, then connect the Rojo plugin in Studio.
- A change is done when `npx rbxtsc` compiles **without errors**. Fix type errors; do not silence them with `any`
  or `// @ts-ignore`.

## Roblox APIs

- Services: `import { Players, ReplicatedStorage } from "@rbxts/services";` instead of `game.GetService`.
- Methods and properties keep their Roblox names: `part.Destroy()`, `player.Character`, `RunService.Heartbeat.Connect(...)`.
  The compiler emits `:` or `.` from the types; do not think about it.
- Roblox data types are created with `new`: `new Vector3(0, 5, 0)`, `new CFrame(...)`, `new Instance("Part")`.
  Their maths uses methods: `a.add(b)`, `a.sub(b)`, `a.mul(2)`.
- Type checks: `typeIs(value, "number")` narrows a value; `classIs(inst, "Part")` checks the exact `ClassName`;
  `inst.IsA("BasePart")` for inheritance. Validate everything that arrives through a `RemoteEvent` /
  `RemoteFunction` with these before using it.
- Functions that return several values are typed `LuaTuple<[A, B]>`: destructure them, `const [ok, result] = pcall(f)`.

## Not JavaScript

roblox-ts is TypeScript **syntax** for Roblox, not a JavaScript runtime:
- No DOM, Node, `setTimeout`, `fetch`, `JSON`, `Date` or `console`: use `task.wait`, `task.delay`, `HttpService`,
  `DateTime`, `print` / `warn`.
- Use `undefined`, not `null`. Use `===` / `!==`.
- Truthiness follows JavaScript: `0`, `""` and `NaN` are falsy (the compiler adds the checks). `assert()` follows the
  same rule.
- Arrays are 0-indexed in TypeScript; the compiler converts. Use `array.size()` for the length.

## Write less code

Before writing anything, stop at the first rung that works: 1. does it need to exist? 2. does this game already do
it (`game_map`, grep)? 3. does a Roblox service do it? 4. the standard library? 5. a package already in
`node_modules/@rbxts`? 6. one line? 7. otherwise the minimum. For features and bugs, follow the `roblox-method` skill.

## When unsure

Check the API in the type definitions (`node_modules/@rbxts/types`) or https://roblox-ts.com/docs before using it.
Never invent an API.

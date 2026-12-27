# Checks: agents verify their own work

An agent should not say "done" on code that does not compile or on a feature nobody ran. RoVibe gives agents the
same tools a careful developer uses, runs them on every change, and refuses to let a Claude Code agent stop while it
has broken something.

## The tools

RoVibe uses the usual Roblox tools when they are installed (on your `PATH`, or in `~/.rokit/bin`,
`~/.aftman/bin`, `~/.foreman/bin`, `~/.cargo/bin`, `~/.local/bin`):

| Check | Program | What it finds |
|---|---|---|
| `types` | [`luau-lsp`](https://github.com/JohnnyMorganz/luau-lsp) `analyze` | type errors, unknown members, wrong arguments; knows the Roblox API and your instance tree |
| `lint` | [`selene`](https://github.com/Kampfkarren/selene) | likely mistakes (shadowing, unused values, wrong standard library calls) |
| `format` | [`stylua`](https://github.com/JohnnyMorganz/StyLua) `--check` | files not formatted the project's way |
| `build` | [`rojo`](https://rojo.space) `build` | a project that does not build into a place; a `.blink` file whose generated remotes are missing or older than it ([Blink](https://1axen.github.io/blink)) |
| `perf` | [`luauperf`](https://codeberg.org/rresident/luau-perf) | slow or leaking code: `wait` instead of `task.wait`, connections never disconnected, work in loops, deprecated calls |
| `unit` | [`lune`](https://github.com/lune-org/lune) `run` | a quick logic test in `tests/unit/**/*.spec.luau` that fails (no Studio; a project without such tests passes) |

`luau-lsp` gets Roblox's API types (downloaded once, refreshed weekly, kept in RoVibe's data folder) and a map of
the place from `rojo sourcemap`, so `game.ReplicatedStorage.Shared.Util` is known to be your `src/shared/Util.luau`.
`lint` runs only where the project has a `selene.toml`, `format` only where it has a `stylua.toml`: RoVibe never
imposes a style. A missing program is skipped and named in the report.

```sh
rovibe check setup                 # which tools are found, how to install the missing ones, Roblox API types (works anywhere)
rovibe check setup --game boat-race   # also adds a selene.toml (std = "roblox") to the game's code folder
rovibe check --game boat-race      # check the whole project: exit 1 on errors
rovibe check src/shared/Util.luau --only types,lint
rovibe check --game boat-race --json
```

Installed packages (`Packages/`, `DevPackages/`, `ServerPackages/`, `_Index/`) are never checked.

## While an agent works (Claude Code)

Agents started by RoVibe run `rovibe check hook` from Claude Code hooks:

- **Before** an agent first changes a Luau file of its game, the file's current problems are noted (the baseline).
- **After** each change, the file is checked again (types and lint, under a second). New errors come back to the
  agent at once, with the line; new warnings come as a note. Problems that were already there are not its
  business.
- **When it wants to stop**, the mission's checks run on the project. If it added errors, or a proof is missing
  (below), the stop is refused with the list, and the agent goes back to work. After `max_refusals` refusals in a
  row (3 by default) it may stop anyway, and the report says it gave up. Your next message resets the count.

When the agent stops, `VERIFICATION.md` is written next to the mission (`_equipe/<employee>/missions/…/`): checks
asked, files changed, results, play test and screenshots with their paths. It is also in the employee's journal.

Agents of other CLIs (Codex, OpenCode, Antigravity) have no hooks: they use the `code_check` tool and the skill
tells them to.

## What "done" means for a mission

Each mission lists the checks it must pass. In the window, the mission dialog has a "Before saying it is done"
group; on the command line:

```sh
rovibe agent start --employee lea --game boat-race --task "Shop UI" --check types,lint,build,playtest
rovibe team missions lea --new "Shop UI" --check types,playtest,views
```

`--check none` asks for nothing. Without `--check`, `[checks] default` applies. Two checks are proofs rather than
programs, and need to happen *after* the agent's last change:

- `playtest`: a `studio_test` that passed;
- `views`: a `studio_views` capture of the game's saved views.

## Studio tools

These MCP tools need the studio lock and an open session (`studio_switch`); see
[`MCP_TOOLS.md`](MCP_TOOLS.md#studio) for their arguments.

- `studio_test` puts the code folder's scripts into the open place, starts a play test, runs a **scenario** (or
  just plays for a few seconds), reads the errors of the server and of the client, takes a screenshot and stops
  the play test. A scenario is a Luau file in the code folder's `tests/` (`tests/buy.scenario.luau`) that runs on
  the server during the play test; it fails by raising an error or returning `{ ok = false, message = "…" }`.
  The report is saved in the game's `captures/tests/`.
- `studio_errors` lists the errors and warnings of Studio's Output since the last call, grouped and counted, with
  the file and line in your code folder when the script comes from it.
- `studio_views` keeps named camera views per game (`captures/views.json`): save the current camera or a
  position, then capture all views at once into `captures/views/<date>/`, the previous capture of each view
  side by side with the new one ("before" | "after") in one image; `labels` writes the names of what each view
  sees on the pictures.
- `studio_film` films a play test as one sheet of numbered, timed frames (`captures/film/`): movement, effects,
  doors and spawns in a single image.
- `studio_angles` shows the selection (or a path) from the front, the side, above and three-quarter in one
  image, with its parts' names and size (`captures/angles/`).

- `studio_perf` plays for a few seconds and measures the server and the client (heartbeat, physics, memory,
  frame time, draw calls, triangles), then says what is too heavy and what got worse than the last measure
  (`captures/perf/`).
- `studio_ui_check` plays, reads the player's screen and finds text that doesn't fit, texts over each other,
  text too small to read, elements off the screen, buttons too small for a finger or under Roblox's top bar, and buttons covering each other (`captures/ui/`).

- `studio_fuzz_remotes` sends every remote the input a cheater would and lists the handlers that break.
- With RoVibe's Studio plugin, `studio_multiplayer_test` plays with 2 to 8 players (you allow each test) and `studio_world_diff` says
  what changed in the world ([`STUDIO_PLUGIN.md`](STUDIO_PLUGIN.md)).

Once the game is live, `live_errors` lists the errors players hit on its servers, with the file and line
([LIVE.md](LIVE.md#errors)).

```lua
-- tests/buy.scenario.luau: runs on the server while the game plays
local Players = game:GetService("Players")
local player = Players:GetPlayers()[1] or Players.PlayerAdded:Wait()
local shop = require(game.ServerScriptService.Server.Shop)
local before = shop.coins(player)
shop.buy(player, "boat")
task.wait(1)
if shop.coins(player) >= before then
    return { ok = false, message = "coins did not go down" }
end
return { ok = true }
```

The cloud place is never changed: `studio_test` does not put code into it.

## Code intelligence

Claude Code sessions of a Luau game get `luau-lsp` as a language server (a plugin in the session's folder, with the
Roblox types and the sourcemap above). The agent asks for a definition, the uses of a function or the type of a value
instead of reading whole files, and sees type errors right after an edit. The sourcemap stays in RoVibe's state
folder: nothing is written into the game. `code_intelligence = false` turns it off.

## Quick logic tests (`unit`)

Logic that does not need the engine (an inventory, prices, a damage formula) is tested in milliseconds with Lune:
`tests/unit/Inventory.spec.luau` requires the module by its relative path and uses `assert`. A test fails when Lune
exits with an error; the report names the file and line. Keep such modules free of `game:GetService`: what needs the
engine is tested with `studio_test` scenarios.

## Settings (`[checks]` in `config.toml`)

```toml
[checks]
enabled = true          # the hooks; false leaves only `rovibe check` and the MCP tools
after_edit = true       # check each file after a change
gate = true             # refuse to stop while new errors remain
max_refusals = 3
default = ["types", "lint", "build", "perf", "unit"]
code_intelligence = true  # luau-lsp as the language server of Claude Code sessions of Luau games
luau_lsp = "luau-lsp"   # program names or paths
selene = "selene"
stylua = "stylua"
luauperf = "luauperf"
lune = "lune"
blink = "blink"
```

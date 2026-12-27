# RoVibe's Studio plugin

Studio's MCP server lets agents run Luau, play, take screenshots and read the Output. A Studio **plugin** can do
more, and RoVibe ships one:

- **Multiplayer play tests**: `StudioTestService` starts a test with 2 to 8 players, and only plugins may call it.
  Agents use it through `studio_multiplayer_test`.
- **The world's differences**: the plugin remembers the open place (`studio_world_diff` action `snapshot`) and
  says what was added, removed and changed since (`diff`), so an agent can check it changed only what it meant to.
- **"Ask your team"**: a panel in Studio (toolbar button **RoVibe**). Select what you mean in the Explorer or the
  viewport, pick the game and an employee, write what you want, **Give the mission**: the employee starts a
  mission with your words and the paths of the selection.

Attacking remotes with bad input (`studio_fuzz_remotes`) needs no plugin: it goes through Studio's MCP server.

## Install

```sh
rovibe studio plugin install            # finds Studio's plugins folder in the Wine prefix
rovibe studio plugin install --dir ~/…/AppData/Local/Roblox/Plugins
rovibe studio plugin status             # is it talking to RoVibe?
```

`scripts/install.sh` does it too, with the rest of RoVibe.

`install` writes `RoVibe.rbxmx` into Studio's local plugins folder: RoVibe looks for
`AppData/Local/Roblox/Plugins` under `~/.var/app` (Flatpak), `~/.local/share/vinegar` and `~/.wine`, and for a
launcher's own `roblox` folder (one that holds `Versions/`, as TuxBlox keeps it in
`~/.var/app/net.tuxblox.TuxBlox/data/tuxblox/roblox`), so Studio must have been opened once. If it is not
found, Studio shows the folder in **Plugins > Plugins Folder**: give it with `--dir`, or set
`[studio] plugins_dir`. Restart Studio (or reload plugins). The first time, Studio asks whether the plugin may
reach `localhost`: allow it. Run `install` again after updating RoVibe; the panel says when the plugin is older
than RoVibe.

## How it talks to RoVibe

Plugins reach the outside only through HTTP. `rovibe studio bridge` listens on `localhost:34879` (127.0.0.1, and
::1 when there is IPv6; `[studio] bridge_port`, 0 turns it off): the window starts it, and so do the tools that need
it. It stops after six hours without the plugin. The plugin writes the address `localhost`: Studio refuses
`127.0.0.1` ("Trust check failed").

When the panel says RoVibe is not running, the reason follows in brackets (also in Studio's Output): RoVibe's window
closed (start it, or `rovibe studio bridge`), or Studio refusing the request (allow `localhost` when Studio asks).

- The plugin asks for work every few seconds (`GET /poll`, held up to 15 s) and posts each answer
  (`POST /result/<id>`). Agents' tools leave jobs in `<state>/bridge/jobs/` and wait for the answer.
- The panel reads the games and employees (`GET /team`, labels in the window's language) and gives a mission
  (`POST /ask`, the same as **Mission…** in the office; written in the journal as `studio.ask`).
- Only this computer is served: the sockets listen on the loopback only, and requests from a web page (an `Origin`
  header, or another `Host`) are refused.

## Multiplayer scenarios

A multiplayer scenario is written like a single-player one ([`CHECKS.md`](CHECKS.md#studio-tools)): Luau in the
code folder's `tests/`, run on the **server**, failing by raising an error or returning
`{ ok = false, message = "…" }`. It starts once every player has joined and has a character:

```lua
-- tests/spawns.scenario.luau
local Players = game:GetService("Players")
local seen = {}
for _, p in Players:GetPlayers() do
    local pos = p.Character:GetPivot().Position
    for _, q in seen do
        if (pos - q).Magnitude < 4 then
            return { ok = false, message = "two players spawned on top of each other" }
        end
    end
    table.insert(seen, pos)
end
return { ok = true, message = #seen .. " spawns apart" }
```

During the test the plugin adds a `Script` named `RoVibeScenario` to `ServerScriptService` of the edit place and
removes it when the test ends; it only runs in a test the plugin started. The answer lists the server's errors
with the file and line, and a picture of where each player went, seen from above (north up, one panel per player
on the same scale, deaths marked). A passed multiplayer test counts as the mission's `playtest` proof.

### You allow each test

A multiplayer test opens one more Studio window per player over what you are doing, so the agent asks first and
waits. The question shows in two places at once, and the first answer counts:

- **On screen**, a small window in the top right corner of the screen the pointer is on. It stays above
  everything, on every desktop, and never takes the keyboard: keep typing, close what you want, drag it out of
  the way. (That needs X11. On Wayland it is an ordinary window.) With RoVibe closed you get a desktop
  notification instead, and the question shows when you open RoVibe.
- **On Discord**, if your bot is set up ([`DISCORD.md`](DISCORD.md)): a message with two buttons.

It says who asks, for which game, how many players and what the test checks. **Allow the test**: it starts within
30 seconds, or not at all (Studio closed meanwhile, for example), and then both places say so. The code is
already in Studio at that point, so only the test itself is left to start. **Refuse**, or no answer within 15
minutes (`[studio] ask_wait_min`, 1 to 25): the test does not run, and the agent goes on without it and says so in
its report. A yes is for one test.

While it waits the agent keeps the studio lock, so other agents that need Studio wait too. No tool and no command
answers for you.

Each Studio client takes memory: 2 to 4 players is plenty on most computers.

## Limits

- One test at a time per Studio; the plugin refuses while a play test runs.
- Errors on the players' clients are not collected (each client is its own place); the server's are.
- The world snapshot covers Workspace, ReplicatedStorage, ReplicatedFirst, ServerScriptService, ServerStorage,
  StarterGui, StarterPack, StarterPlayer, Lighting, SoundService and Teams, up to 300 000 instances. It lives in
  the plugin: reloading plugins or restarting Studio forgets it.

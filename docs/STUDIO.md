# Studio, locks and importing old places

## Why locks

One Roblox Studio and one GPU are shared by several agents. Two agents driving Studio at once overwrite each
other; two GPU-heavy generations at once run out of VRAM. RoVibe gives each resource to one holder at a time.

| | `studio` | `gpu` |
| --- | --- | --- |
| Take it before | any Studio MCP call | GPU-heavy generation (music, voice, 3D…) |
| On expiry | the open place is saved, the world backed up, then Studio is closed | VRAM is freed (RoVibe gateway, phase 3) |

Rules: FIFO queue; lifetime renewed by the holder; hard cap (60 min by default) that renewals cannot pass; the owner
is a process (pid and start time), so a lock whose owner is gone is freed at the next call, by the window, or by
the transient systemd user timer armed for its deadline (`rovibe lock reap`).

**Unused studio lock.** An agent's studio lock is also released after `[locks] studio_idle_min` minutes (default 5,
`0` turns it off) without a Studio tool call by that agent, so a forgotten lock does not block the others. It ends
like a release: the open place is saved and the world backed up, and Studio stays open for the next agent. RoVibe
sees Studio calls through Claude Code's hooks (any tool of an MCP server whose name contains "studio", and
RoVibe's `studio_*` tools; a call that is still running counts as use), so this applies to Claude Code agents only:
locks taken by other agent CLIs or by you only expire. `rovibe lock status` and the Studio page show when an unused
lock will be freed.

```toml
[locks]
studio_idle_min = 5
```

**Studio is never closed with unsaved work**: if a save needs the user, the lock is freed but Studio stays open,
and the journal says why.

```bash
rovibe lock status
rovibe lock acquire studio --game boat-game --ttl 20m --wait 10m
rovibe lock renew studio --ttl 20m
rovibe lock release studio
rovibe lock break studio --i-am-human      # you only, in a terminal (or the Break button in the window)
```

A `rovibe lock …` command run by an agent belongs to that agent's Claude Code session (its nearest `claude`
ancestor), not to the short-lived shell; run by you, it belongs to your shell. `--owner-pid` overrides it.

## Opening a game in Studio

```bash
rovibe studio switch --game boat-game --world     # the game's world file (default)
rovibe studio switch --game boat-game --scratch   # a throwaway copy, deleted after a day
rovibe studio switch --game boat-game --cloud     # the place on Roblox (needs its universe and place ids)
rovibe studio list                                # what Studio has open (through the Studio MCP server)
rovibe studio backups boat-game
```

RoVibe talks to Studio through the Studio MCP server: `[studio] studio_mcp` in the config, else
`~/.tuxblox/studio-mcp`, else a `roblox-studio-mcp` command on the PATH (use the same command as your Claude Code
`roblox-studio` server: `claude mcp get roblox-studio`).

```toml
# ~/.config/rovibe/config.toml (defaults shown)
[studio]
# studio_mcp = "/full/path/to/studio-mcp"
launcher = ["flatpak", "run", "--branch=stable", "--arch=x86_64", "--command=tuxblox", "--file-forwarding", "net.tuxblox.TuxBlox"]
process_match = "RobloxStudioBeta.exe"   # program name of Studio's processes
open_timeout_s = 120
rojo = "rojo"          # used to put the game's code into the place before each upload (PUBLISH.md)
```

With `--file-forwarding` (as in TuxBlox's own `.desktop` files), RoVibe passes the world as `@@ <path> @@`, so the
sandboxed launcher can open files outside your home folder (another drive, `/tmp`) through the document portal.
Without it, a sandbox that only sees your home folder cannot open such files.

Studio, under TuxBlox, reports only the file name of the place it has open (`world.rbxl`), so RoVibe recognises the
world by its file name; only one Studio place is managed at a time (the `studio` lock).

## Importing a place built in Studio

```bash
rovibe game import-place ~/Downloads/old-game.rbxl --name "Old Game"
```

- Scripts under ServerScriptService, ReplicatedStorage, ReplicatedFirst, ServerStorage, StarterPlayerScripts and
  StarterCharacterScripts become a Rojo project in Luau (`code/src/…`, `default.project.json`).
- Everything else stays in `worlds/world.rbxl`, which Rojo syncs the code onto. That file has no code of its own:
  uploads (`publish_saved`, Publish to players) always send it with the code merged back in, and refuse a place
  without scripts (see [PUBLISH.md](PUBLISH.md#what-is-sent-the-world-with-its-code)). Scripts that cannot be files
  safely (inside parts or models, with attributes or tags, with duplicate names…) stay in the world and are listed
  in `code/IMPORT.md`.
- The original file is copied read-only to `worlds/backups/original-<date>.rbxl` and never modified.
- The game is marked `luau`: its code folder gets the `luau-rojo` skill and a `CLAUDE.md` note, and no TypeScript.
- Next step: start an agent in the code folder to restructure the copy (layout, `--!strict`, tests in a scratch
  copy), keeping behaviour identical.

A cloud-only place must first be saved to a file from Studio (File > Save to File).

## Language per game

```bash
rovibe game set-language my-new-game roblox-ts   # installs the roblox-ts skill in its code folder
rovibe game set-language old-game luau           # installs luau-rojo, switches TypeScript tooling off
```

Skills are installed in the project (`<code>/.claude/skills/`), never in your user folder. If you install other
TypeScript skills or plugins later, list them in the config; Luau games switch them off for themselves only:

```toml
[agents]
typescript_skills = ["some-ts-skill"]
typescript_plugins = ["some-plugin@some-marketplace"]
```

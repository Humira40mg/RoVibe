# Studio, locks and importing old places

## Why locks

One Roblox Studio and one GPU are shared by several agents. Two agents driving Studio at once overwrite each
other; two GPU-heavy generations at once run out of VRAM. RoVibe gives each resource to one holder at a time, or to
as many as you allow (see [Several holders at once](#several-holders-at-once)).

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

**No Studio without the lock.** For Claude Code agents RoVibe started, a Studio tool call (same rule: an MCP server
whose name contains "studio") is refused while the agent does not hold the studio lock: never taken, released as
unused, past its lifetime, or freed by you. The refusal tells the agent to take the lock again and `studio_switch`,
and is journaled (`lock.studio_denied`). Without it, an agent whose lock was released could keep changing and
saving the place while the next holder works in the same Studio. RoVibe's own tools check the lock themselves.
`studio_enforce = false` turns the refusal off.

**The right Studio place.** Studio gives each instance a new `studio_id` when it restarts, so an agent can hold an
id that is no longer the one RoVibe opened for its game. While the agent holds the lock, a Studio call that names an
old `studio_id` is refused with the current one, and any Studio call is refused while Studio shows another game's
place (the agent must `studio_switch` back). `lock_status` gives what Studio shows now (`studio_open`: game, kind,
`studio_id`).

**3D models come from Blender.** Studio's own model makers (`generate_procedural_model`, which builds a model from
parts, and `generate_mesh`, an AI mesh made in Studio) are refused to RoVibe's Claude Code agents: every 3D model is
taken from the asset library or made in RoVibe's Blender, then uploaded and placed in Studio.

```toml
[locks]
studio_idle_min = 5
studio_enforce = true
studio_holders = 1   # how many hold the studio lock at once, each with its own Studio window (1 to 8)
gpu_holders = 1      # how many hold the gpu lock at once
```

### Several holders at once

By default one agent at a time holds `studio`, and one `gpu`. Raise `studio_holders` (or `gpu_holders`) to let
several work at once: on the Studio & locks page (*How many at once*), in Settings (*Locks*), or with
`rovibe lock holders studio 2`. The queue stays FIFO: when a place frees up, the first in line takes it; raising
the number lets the waiters in at their next try. Lowering it takes nothing from the current holders: newcomers wait
until fewer hold it than allowed. Agents already running read the number again at each `lock_acquire`.

With several studio holders, each one works in **its own Studio window**:

- `studio_switch` leaves the other holders' places alone: it saves and leaves only the caller's own place, and opens
  the new one in another Studio window (Studio is never closed while others hold it).
- Two Studios never open the same world (or the same cloud place): the second holder is refused and told to use a
  scratch copy or wait. Their saves would overwrite each other.
- A Studio call that names another holder's `studio_id` is refused (Claude Code agents), like a call without the lock.
- A release, an idle release or an expiry saves and backs up only that holder's place; an expiry closes Studio only
  when nobody else holds it.
- `publish_saved` still refuses while another holder works on the same game.

A place an agent left stays open in its window (saved) until Studio is closed, and is reused if someone opens the
same world again. `lock_status` gives `holders_allowed` and the caller's own `studio_open`.

**Studio is never closed with unsaved work**: if a save needs the user, the lock is freed but Studio stays open,
and the journal says why.

```bash
rovibe lock status
rovibe lock acquire studio --game boat-game --ttl 20m --wait 10m
rovibe lock renew studio --ttl 20m
rovibe lock release studio
rovibe lock break studio --i-am-human      # you only, in a terminal (or the Break button in the window)
rovibe lock break studio --holder agent:boat-ui --i-am-human   # one of several holders
rovibe lock holders studio 2               # let two hold Studio at once (no number: print it)
```

A `rovibe lock …` command run by an agent belongs to that agent's Claude Code session (its nearest `claude`
ancestor), not to the short-lived shell; run by you, it belongs to your shell. `--owner-pid` overrides it.

## Opening a game in Studio

```bash
rovibe studio switch --game boat-game --world     # the game's world file (default)
rovibe studio switch --game boat-game --scratch   # a throwaway copy, deleted after a day
rovibe studio switch --game boat-game --cloud     # the place on Roblox (needs its universe and place ids)
rovibe studio list                                # what Studio has open (through the Studio MCP server)
```

**The world is the game's only source.** Uploads rebuild the place on Roblox from the world file and the code
folder ([PUBLISH.md](PUBLISH.md#the-world-is-the-only-source)). The cloud place is opened only for Open Cloud calls
(Studio's `open_cloud_invoke`, whose permissions are granted per place; uploads go
[in the name of the game's owner](CLOUD.md#whose-assets)) and play tests: RoVibe never saves it, and
refuses an agent's Studio calls that would change it there. `studio_switch` to the cloud answers with a `warning`
saying so. Before opening a world, RoVibe brings into it any work found only on Roblox (`[sync] merge`, when the key
can read versions).

**The world runs the current code.** Before opening a game's world (when it is not already open), RoVibe puts the
scripts of its code folder into it (`[sync] inject_code`, on by default): the world is backed up, the code is built
and merged as for an upload, and the result replaces the world only if scripts changed and no other instance would
be lost (journal `world.code_injected`, or `world.code_inject_failed` with the reason, also told to the agent). So a
play test in the world runs the code folder's scripts, not old copies. `rovibe game inject-code <game>` does the same
by hand (close the world in Studio first: its next save would undo it).

```toml
[sync]
check = true          # look for work only on Roblox before each upload
key = "agent-save"    # reads versions (asset: read) and downloads them (legacy-asset: manage)
inject_code = true    # put the code folder's scripts into the world when RoVibe opens it
merge = true          # bring work found only on Roblox into the world (and code folder)
```

Under TuxBlox, Studio reports only the file name of a local place, and every game's world is `world.rbxl`. A switch
reuses an open place only when Studio gives its full path or RoVibe itself opened that file in that Studio
instance; otherwise it saves what is open, closes it and opens the right file, so one game's world is never taken
for another's.

```bash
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

A game made from nothing (Add a game › A new game, or `rovibe game add "My game"`) is written in **TypeScript**
([roblox-ts](https://roblox-ts.com)) unless you pick Luau in the dialog (`--language luau`). RoVibe records the
language, installs its skill and puts a starting project in the code folder (`package.json`, `tsconfig.json`,
`default.project.json`, `src/`). Its agents run `npm install` themselves; the computer needs Node.js with npm.
Games added from a folder or a Roblox link have no recorded language until you set one: agents keep the one their code uses.

The checks, play tests and uploads of a roblox-ts game compile it first (`rbxtsc`), and stop on a compile error
rather than use an older `out/`.

```bash
rovibe game set-language my-new-game roblox-ts   # the roblox-ts skill, and the starting project if it has no code
rovibe game set-language old-game luau           # installs luau-rojo, switches TypeScript tooling off
```

Changing the language never converts code that exists.

Skills are installed in the project (`<code>/.claude/skills/`), never in your user folder. If you install other
TypeScript skills or plugins later, list them in the config; Luau games switch them off for themselves only:

```toml
[agents]
typescript_skills = ["some-ts-skill"]
typescript_plugins = ["some-plugin@some-marketplace"]
```

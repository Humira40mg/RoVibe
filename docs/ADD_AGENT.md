# Agents

An agent is a Claude Code session working on one game. RoVibe starts it in the background
(`claude --bg`), in the game's code folder, and keeps track of what it is doing. Agents keep running when you
close their tab or RoVibe itself; they stop when the machine reboots (`rovibe agent attach` resumes them).

## Start one

```bash
rovibe agent start --game boat-race --task "Add a shop that sells boat skins"
rovibe agent start --game boat-race --task "Fix the lap counter" --name laps --model sonnet --permission-mode acceptEdits
rovibe agent start --employee lea --game boat-race --task "Shop v2"   # as an employee (MEMORY.md#employees)
rovibe agent list                 # synced with `claude agents` first
rovibe agent attach laps          # open its session here (← or Ctrl+Z leaves it running)
rovibe agent stop laps            # stop it; the conversation is kept, `attach` resumes it
rovibe agent archive laps         # out of the list, under "Archived" (a running one is stopped first)
rovibe agent unarchive laps       # back in the list (writing to it does the same)
rovibe agent list --archived      # archived agents (--all: every agent)
rovibe agent delete laps          # for good: stopped, `claude rm`, removed from RoVibe
rovibe agent forget laps          # remove it from RoVibe only (Claude Code keeps its session)
```

`--task` is optional: without it the agent gets a short first message (`[agents] start_prompt`), says it is ready
and waits for you in its session.

In the window, **+ Agent** (Ctrl+Shift+A, or *New agent on this game* in a game's menu) starts an agent on the
selected game at once, with the **Agent settings** (the arrow next to + Agent, or menu › Agent settings…): one
command line such as `claude --model opus --permission-mode acceptEdits` (RoVibe adds its own options), the first
message, and *Start directly*. Turn *Start directly* off to get the form (game, task, name, model, permission mode)
each time; the arrow's *New agent with a task…* opens that form anyway. If the game's code folder does not exist
yet, RoVibe offers to create it. Agents appear under their game in the sidebar:

| Dot | State | Meaning |
|---|---|---|
| green | working | busy |
| yellow | waiting | needs you: a permission, a question, a dialog (the line under the name says which) |
| blue | done | finished its turn; the line shows the first line of its answer |
| red | failed | API error, or the session did not start |
| grey | stopped | the process is gone; click it to resume |

### Archive and delete

Each agent has a menu (the ⋯ button that shows under the pointer, or a right-click): **Archive** and **Delete…**.

- **Archive** takes it out of the list. It goes to the **Archived (n)** fold at the bottom of its game, closed by
  default: click the arrow to show the archived agents. A running agent is stopped first; its conversation is
  kept. Click an archived agent to open its session, and **write to it**: it comes back to the list on its own
  (or *Back to the list* in its menu).
- **Archive on its own:** an agent with nothing new for a day (finished, stopped or failed, and its session not
  open in a tab) is archived automatically. Agents working or waiting for you never are. Set the delay in Agent
  settings, or `agents.archive_after_h` (hours; `0`: never).
- **Delete…** asks first, then removes it for good: stopped if it runs, taken off Claude Code's list of background
  sessions (`claude rm`, which also removes its worktree when nothing would be lost) and removed from RoVibe.
  Claude Code still keeps the transcript in its own history (`claude --resume`).

Click an agent to open its session in a tab. Closing the tab only detaches. To watch several agents at once,
**Side by side** (the button at the end of the tab bar and in the header, or **Ctrl+Shift+G**) shows every open
session side by side. The default layout is a balanced grid: two sessions are two columns, a third splits the
left column (one above the other, the third on the right), a fourth makes four corners, and so on. The arrow next
to the button switches to **Columns** or **Rows** (`agents.tile_layout = "grid" | "columns" | "rows"`). Drag the gap
between two tiles to resize them; the shares follow when the window is resized. Each tile's border and title bar
wear its game's colour (also a dot on its tab and a stripe on the game in the sidebar): RoVibe gives each game one,
and you can pick another in the game's **Edit…** dialog or with `rovibe game edit <game> --color '#e66100'`
(`--clear color` for the automatic one). To reorder tiles, drag one by its title bar, or Ctrl+drag it from
anywhere, onto another: the two swap places and keep their sizes. From the keyboard, Ctrl+Shift+arrows go to the
neighbouring tile, Alt+Shift+arrows swap the current tile with that neighbour, and Ctrl+Shift+E gives every tile an
equal share again. The focused tile is outlined, and Ctrl+PgUp/PgDn, Alt+1…9 and clicks move between them. Ctrl+Shift+G again brings the tabs back, in the same order. A desktop notification
(`notify-send`) tells you when an agent waits for you, finishes or fails (`agents.notify = false` to turn off).

### Where it runs

The code folder of the game (`rovibe game show <game>`), else the game folder; `--cwd` overrides it. In a Git
repository, Claude Code moves a background session to its own worktree under `.claude/worktrees/` before it edits
anything, so several agents can work on the same game; RoVibe records that folder. Folders that are not Git
repositories get no worktree: avoid two agents editing the same files there.

The first time Claude Code runs in a folder it asks you to trust it, which a background session cannot do. RoVibe
then opens a tab running `claude` in that folder: accept the prompt, quit with `/exit`, and start the agent again.

## What RoVibe gives each session

Everything is passed on the command line; your own Claude Code settings are not edited. Claude Code picks the
session id of a background session itself; the first hook (`SessionStart`, which carries `--agent <id>`) records it,
and `claude agents --json` is matched on it afterwards.

| Flag | What |
|---|---|
| `--name <name>` | the agent's name, also usable with `claude attach` |
| `--settings <file>` | status hooks (below) and the asset guard (`rovibe assets guard` before guarded generation tools) |
| `--mcp-config <file>` | `rovibe` (and `rovibe-gateway` when servers are registered), only those not already registered in Claude Code (`agents.mcp = "auto"`) |
| `--agents <json>` | RoVibe's sub-agents (below) |
| `--settings` → `permissions.allow` | the RoVibe tools that only read or write the game memory / the agent's own state (`game_*`, `lock_status`, `assets_search`, `assets_get`, `agent_status`, `memory_*`, `live_summary`) run without a prompt; locks, `studio_switch` and asset changes still ask, depending on the permission mode |
| `--append-system-prompt` | a short brief: game, agent name, locks, asset library, game memory (`agents.brief = false` to drop it) |
| `--model`, `--permission-mode` | from the dialog / flags, else `agents.model`, `agents.permission_mode`; a resumed session keeps the permission mode it was last in |

Environment: `ROVIBE_GAME`, `ROVIBE_AGENT`, `ROVIBE_AGENT_ID`, `ROVIBE_AGENT_LABEL` (and `ROVIBE_HOME` when
set), plus `agents.env` from the config. They go in the `env` key of the session's settings, and the hook commands
name the agent themselves (`--agent <id>`). They are never set on the `claude` process RoVibe runs: Claude Code's
background daemon keeps the environment of whoever started it and pre-starts spare sessions with it, so another
session (even one you start yourself later) would inherit them. The files live in `<state>/agents/<id>/`.

### Status hooks

`rovibe agent hook --agent <id>` reads the hook JSON on stdin and updates the agent. It never prints anything
and never fails the agent's turn. Informational events run asynchronously.

| Hook event | New state |
|---|---|
| `SessionStart` | working (records the session id, the worktree, and the new id after `/clear`); prints the game memory briefing as context ([MEMORY.md](MEMORY.md)), except on resume |
| `UserPromptSubmit` | working |
| `PermissionRequest` | waiting · `permission: <tool>` |
| `PostToolUse`, `PostToolUseFailure` | working, if it was waiting |
| `PreToolUse` of a Studio tool (synchronous) | refused when the agent does not hold the studio lock ([STUDIO.md](STUDIO.md)) |
| `Notification` (`permission_prompt`, `idle_prompt`, `agent_needs_input`, `elicitation_dialog`, `elicitation_url_dialog`) | waiting · the notification text |
| `Stop` | done · first line of `last_assistant_message` |
| `StopFailure` | failed · the error |
| `SessionEnd` (not `clear` / `resume`) | stopped |

The window also asks `claude agents --json` (`--all` where the version knows it) every 10 seconds while it is in front and an agent is active,
and when it comes back to the front: that catches a session killed outside Claude Code or lost at reboot.

Agents can set their own state with the MCP tool `agent_status` (`waiting` with a note when they need you).

### Sub-agents

Every agent can delegate to four sub-agents (`rovibe agent subagents` prints their definitions):

| Name | Does |
|---|---|
| `rovibe-checker` | reviews the change and builds the project (rbxtsc or Rojo, selene/stylua when configured) |
| `rovibe-playtester` | takes the Studio lock, opens a scratch copy, plays, reports bugs with console output |
| `rovibe-3d-artist` | searches the library, generates models/materials only when nothing fits, registers them |
| `rovibe-audio` | same for sound effects, music and voice lines |

To use them in your own sessions too, copy them into `~/.claude/agents/` (add a `name:` line to the front matter),
or set `agents.subagents = false` to stop offering them.

### Bundled skills

Every Claude Code agent also gets RoVibe's skills, loaded as the plugin `rovibe-skills` (`--plugin-dir`). Claude
uses them on its own when the task fits:

| Skill | For |
|---|---|
| `roblox-vfx-animation` | particles, beams, trails, hits, spells, camera shake, VFX textures and flipbooks, R15/R6/creature animations, checked frame by frame in Studio |
| `asset-reserve` | reuse before generating: search the library by words and meaning, take with `assets_use`, describe what you make (`assets_describe`, the game's styles), reject bad results ([ASSETS.md](ASSETS.md)) |
| `roblox-method` | how to work so it works the first time: a short spec, small steps that always build, a scenario test before the code, strict debugging, the "write less code" ladder |
| `roblox-retention` | game design that keeps players: the first minute second by second, first reward, teaching without text, one mechanic at a time, pop-ups, phones and consoles; reading bounce rate, D1 and funnels; the child test; playtime past minute 10 (loop, goal distance, waiting, AFK); coming back on day 1, 7 and 30 (daily rewards, social, live ops, events, updates as experiments); a common-sense check of which advice Roblox confirms. A book that grows: topics and sources are listed in it |
| `roblox-ui-ux` | interfaces: one size factor from phone to TV (a module to copy), readable text sizes, layouts that cannot overlap, finding a style with the user or from the game's theme, what looks machine-made (outlined boxes, left bars, dot separators…) and what to do instead, the use of HUDs, shops, inventories and pop-ups. A book that grows with the user's remarks |
| `roblox-video` | presentation videos: which moments to show, filming them in Studio without the game's music but with its sound effects, cutting on the beat of the music the user chose, what Roblox accepts on a game page, writing down the user's feedback |
| `roblox-libraries` | proven libraries instead of hand-written systems, one page each: ProfileStore (player data), Trove (cleanup), Promise (async), Vide (UI), Blink (typed, checked remotes), installed with pesde or Wally; the game's own choices first |
| `roblox-cloud` | the game's page on Roblox and its live servers with the `cloud_*` tools: look first, say it before doing it, recipes for thumbnails tested on the Home page, events, texts and translations, news, passes, badges, configs, A/B tests, benchmarks, server logs, restarts ([CLOUD.md](CLOUD.md)) |
| `building-maps` | maps, arenas, lobbies, towns: layout planning, zones built in phases around an origin, validation; landmarks and props come from Blender |
| `blender-core`, `blender-asset-qa`, `blender-export-pipelines`, `blender-game-optimization` | Blender 5.x on RoVibe's headless Blender: API rules, QA gate (z-fighting, floating parts, normals), Roblox export presets, budgets and LODs |

They come from other projects under the MIT license and were adapted to RoVibe (Studio MCP tool names, locks,
asset library, uploads only after your yes, the shared Blender, TuxBlox paths): see
[`crates/rovibe-core/templates/plugin/THIRD_PARTY.md`](../crates/rovibe-core/templates/plugin/THIRD_PARTY.md).
They are books of the **library** (`~/.local/share/rovibe/bibliotheque/`), with the books you add and your own
skills: the Library page shows them all, who borrows which, and lets an employee retouch one while you keep the last
word ([LIBRARY.md](LIBRARY.md)). Each session gets a copy of the books lent to its employee; Codex, OpenCode and
Antigravity get them through `~/.agents/skills`. A new RoVibe version updates its books, except those you retouched.

```bash
rovibe skills list            # every book, shelf by shelf
rovibe agent skills           # RoVibe's skills as a plugin folder, for a Claude Code session of your own
claude --plugin-dir "$(rovibe agent skills | head -1)"
```

Set `agents.skills = false` to stop loading them.

## The asset guard in your own sessions (optional)

Agents started by RoVibe already have it. For sessions you start yourself:

```bash
rovibe setup hooks --dry-run   # show the merged ~/.claude/settings.json
rovibe setup hooks             # add it (previous file kept as settings.json.rovibe-backup-<date>)
rovibe setup hooks --remove
```

Only RoVibe's own entry is added or removed; everything else in the file stays as it is.

## Fallback: tmux

If Claude Code's background sessions ever change, set `agents.backend = "tmux"`: agents then run plain `claude`
inside a detached tmux session `rovibe-<name>` with the same flags, and the tab runs `tmux attach-session`.

## Config

```toml
[agents]
backend = "claude-bg"        # or "tmux"
model = "sonnet"             # default model (optional)
permission_mode = "acceptEdits"
claude_args = []             # extra flags for every agent
mcp = "auto"                 # auto | always | never
notify = true
brief = true
subagents = true
skills = true                # RoVibe's bundled skills (VFX, maps, Blender)
quick_start = true           # "+ Agent" starts at once (false: the form each time)
archive_after_h = 24         # idle agents move to "Archived" after this many hours (0: never)
team_messages_per_hour = 20  # messages an employee may write to colleagues in an hour (0: off)
# start_prompt = "…"         # first message of an agent started without a task

[agents.env]
SOME_VAR = "value"
```

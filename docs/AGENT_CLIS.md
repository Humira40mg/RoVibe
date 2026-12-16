# Other agent CLIs (Codex, OpenCode, Antigravity, your own)

RoVibe is built around Claude Code, but an agent can run another coding CLI. Pick it once in **Agent settings…** (the
arrow next to *+ Agent*, or menu › Agent settings…) by typing its command in *Command*, for example
`codex --model gpt-5` or `opencode`, or per agent with `rovibe agent start --cli codex …`. In `config.toml`:

```toml
[agents]
cli = "codex"                 # claude (default) · codex · opencode · agy · a profile below
cli_args = ["--model", "gpt-5"]
```

## What they get, and what only Claude Code has

| | Claude Code | Other CLIs |
|---|---|---|
| Runs in | a background session (`claude --bg`) or tmux | a detached tmux session, opened in a tab like the others |
| RoVibe's MCP tools (games, locks, assets, memory, stats, `publish_saved`, cloud actions) | yes | yes, given on the command line (Codex) or in `OPENCODE_CONFIG_CONTENT` (OpenCode) |
| Brief and game memory briefing | system prompt and SessionStart hook | at the top of the first message |
| Live state (working, waiting for you, done) and notifications | from Claude Code hooks | *working* until the session ends; the agent can report *waiting* with the `agent_status` tool |
| Asset guard (no regeneration of existing assets) | PreToolUse hook | not enforced: the gateway's own barrier still applies |
| RoVibe's sub-agents, model and permission mode fields | yes | model only (`--model`); approvals follow the CLI's own settings |

Approvals: Codex and OpenCode ask (or not) according to their own settings. Since tools like `publish_saved` and the
`cloud_*` actions change things on Roblox, keep those CLIs in a mode that asks before tool calls.

## Built-in profiles

| CLI | Command | First message | MCP servers |
|---|---|---|---|
| `codex` | `codex [args] "<message>"` | last argument | `-c mcp_servers.<name>.command=…`, `.args=…`, `.env={…}` |
| `opencode` | `opencode [args] --prompt "<message>"` | `--prompt` | `OPENCODE_CONFIG_CONTENT={"mcp":{"servers":{…}}}` (local servers, `environment`) |
| `agy` (Antigravity CLI) | `agy [args] -i "<message>"` (runs the message, then stays interactive) | `-i` | none on the command line: add RoVibe's server once with `agy mcp add` (command `rovibe mcp`) |

They follow each CLI's documentation as of December 2026. If a version of the CLI changes how it takes them, override
the profile (below) or set `mcp = "none"` and add RoVibe's server (`rovibe mcp`) in the CLI's own config.

## Your own profile

```toml
[agents.clis.mycli]
command = "mycli"             # program
args = ["--yolo"]             # always given
prompt = "arg"                # arg (last argument) · flag:<flag> (e.g. flag:--prompt) · none
mcp = "none"                  # codex · opencode · none
model_flag = "--model"        # optional
```

A profile named `codex`, `opencode` or `agy` replaces the built-in one. Each agent's command line (without its environment)
is written to `<state dir>/agents/<id>/launch.json`.

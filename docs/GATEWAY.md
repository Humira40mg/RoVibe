# RoVibe gateway

`rovibe gateway` is one MCP server (stdio) that gives an agent the tools of every local MCP server registered in
RoVibe, as `<server>__<tool>`. It is separate from any other MCP gateway you use: RoVibe never edits another
tool's configuration, and moving your sessions to it is your call.

```bash
claude mcp add --scope user rovibe-gateway -- "$(command -v rovibe)" gateway
```

## Servers

A server is a folder with a `manifest.json`:

```json
{
  "name": "sfx-gen",
  "description": "Sound effects from a text prompt",
  "command": ".venv/bin/python",
  "args": ["-m", "sfx_server"],
  "env": { "MODEL_DIR": "~/models" },
  "vram_mb": 6000
}
```

`command` may start with `~`, be relative to the folder (when it contains a `/`), or be a program on the PATH.
Register it:

```bash
rovibe mcp-servers add ~/mcp/sfx-gen --generators generate_sfx,generate_sfx_batch --kind sfx
rovibe mcp-servers list
rovibe mcp-servers remove sfx-gen        # only unregisters; files are never touched
```

### From a folder without a manifest

RoVibe recognises the usual MCP project layouts and proposes a manifest; nothing is guessed silently:

| Project | Recognised by | Proposed command |
|---|---|---|
| Python | `pyproject.toml` depending on `mcp` (or `fastmcp`) with a `[project.scripts]` entry | `.venv/bin/<script>` |
| Python | `server.py`, `main.py` or `app.py` using `FastMCP` | `.venv/bin/python <file>` (or `python3`) |
| Node | `package.json` depending on `@modelcontextprotocol/sdk` | `node <bin or main>` |
| Rust | `Cargo.toml` depending on `rmcp` | `target/release/<binary>` |

```bash
rovibe mcp-servers detect ~/mcp/voice-gen              # shows the proposal, writes nothing
rovibe mcp-servers add ~/mcp/voice-gen --detect --test # writes manifest.json if missing, tests, registers
rovibe mcp-servers test voice-gen                      # a registered name or a folder
```

A test starts the server once, sends `initialize` and `tools/list` (30 s at most), shows the tools (or the end of
its stderr when it fails), then stops it and everything it started. A passing test also fills the tool cache, so
the gateway lists the tools without starting the server.

In the window, the **MCP Control** page does the same, in two steps: *Add MCP server…* asks for **a folder** (a
Python, Node or Rust MCP project, or a folder with a `manifest.json`) or **a command** (what the server's README
says to run, such as `npx -y @modelcontextprotocol/server-memory` or `uvx mcp-server-fetch`; RoVibe keeps its
manifest in `<data dir>/mcp-servers/<name>/`, removed again if you cancel). RoVibe then tests it at once and shows
whether it works and its tools: give it a name and click *Add*. The detected manifest (description, command,
arguments, environment, VRAM estimate) and the gateway settings (mode, generators, kind) are folded under
*Advanced settings*, opened by themselves when the test fails; *Add anyway* is offered then.
Agents started after that get its tools through `rovibe-gateway`; the MCP servers you added to Claude Code
yourself keep working as they are.
The page also lists every server with its state (running since,
pid), tools, command, and buttons to test it, read its log, stop it, or unregister it; *Free VRAM* stops every
GPU-heavy server, and the header shows free GPU memory.

The page's second tab, **Already in Claude Code**, lists the MCP servers Claude Code has on its own, which every
agent gets anyway (so there is no need to add them to the gateway): user scope and local scope from
`~/.claude.json` (local scope for the environment roots, game code folders and their parents), the `.mcp.json` of
those folders, servers that come with installed plugins, and `/etc/claude-code/managed-mcp.json`. It reads these
files only and never changes them (use `claude mcp …` or `/mcp` for that). Values set in a server's environment or
headers are never shown, URL queries are cut and arguments that look like keys are masked. A server turned off in
`/mcp` for one of those folders, or whose plugin is turned off, shows *off*. Connectors from a claude.ai account
are not stored on disk, so they are not listed. If `[agents] claude_args` contains `--strict-mcp-config`, the tab
says that agents only get RoVibe's own servers.

In `config.toml`:

```toml
[[mcp_server]]
folder = "~/mcp/sfx-gen"
mode = "dispo"                 # dispo: started on demand · auto: tools listed upfront · direct: not served here
generators = ["generate_sfx"]  # tools behind the barrier, outputs registered in the library
kind = "sfx"                   # asset kind of what they produce
# gpu = true                   # default: manifest vram_mb >= gateway.gpu_min_vram_mb (1000)

[gateway]
idle_min = 10          # stop a server after this many idle minutes (0 = never)
gpu_min_vram_mb = 1000
call_timeout_min = 30  # how long a generator call may take
gpu_wait_s = 120       # how long starting a GPU-heavy server waits for the gpu lock
log_max_mb = 5
```

## Behaviour

- Servers start on the first call of one of their tools and stop after `idle_min`. Tool lists are cached in
  `~/.local/state/rovibe/gateway-cache/`, so listing needs nothing running. Each server's stderr goes to
  `~/.local/state/rovibe/logs/<server>.log` (rotated above 5 MB).
- **GPU:** a GPU-heavy server takes the shared `gpu` lock when it starts (it waits up to `gpu_wait_s` in the queue,
  then answers who holds it), renews it while it runs and releases it when the last GPU-heavy server stops. If
  the agent's session already holds `gpu` (taken with `lock_acquire`), that is used. When a `gpu` lock expires,
  reaches its hard cap or is broken from the window, the GPU-heavy servers of that session are stopped.
- Every server process is recorded in the database (`gateway_instance`, pid + start time), so VRAM can be freed
  from any session: `liberer_vram` (MCP) or `rovibe gateway free-vram`. `rovibe gateway status` lists them.
- **Generators** go through the barrier and auto-registration described in [ASSETS.md](ASSETS.md).

## Meta tools

| Tool | What it does |
|---|---|
| `lister_mcp` | servers, VRAM estimate, started or not, tools listed or not, guarded generators, free GPU memory (`nvidia-smi`) |
| `demarrer_mcp {name}` | start a server and list its tools |
| `arreter_mcp {name, hide?}` | stop it (and hide its tools unless `hide=false`) |
| `logs_mcp {name, lines?}` | end of its log |
| `liberer_vram {scope?}` | stop GPU-heavy servers of every session (`all`, default) or of this one (`mine`) |

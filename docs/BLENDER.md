# RoVibe's headless Blender

RoVibe runs **one** Blender in the background (`blender -b`, no window) that every agent and the window share. Agents
drive it with Python through MCP tools and **see** what they made: renders come back to them as images, and the
window's **Blender** page shows the same renders. Library models open there too ("View in 3D" on the Assets page).

Nothing extra to install: it is the Blender you already have (the `[assets] blender` program, `blender` on the PATH
by default), started with `-b --factory-startup` and a small server script, so your own Blender preferences and
add-ons are not loaded. A Blender MCP that drives a Blender window keeps working alongside it.

## Compared with a Blender window driven through MCP

| | RoVibe's Blender | Blender window + MCP add-on |
|---|---|---|
| Python / `bpy` | everything | everything |
| The agent sees its work | renders returned as images, on demand | screenshots of the viewport, if the add-on offers them |
| You see its work | the Blender page: latest render, history, other views, orbit | live viewport |
| Several agents | one scene each, requests one at a time | one shared scene |
| Memory | one process, stops after `idle_minutes` | a full Blender window open |
| Interactive editing by you | no (open the exported file in Blender) | yes |

## Starting and stopping

- With the window: `[blender] autostart = true` (default; switch "Start with RoVibe" on the Blender page).
- On demand: the first agent request or render starts it (a few seconds).
- It stops after `[blender] idle_minutes` without a request (default 30; a status check does not count), or with
  Stop on the Blender page / `rovibe blender stop`. It does not stop with the window: agents may still use it.

It runs detached, with its socket, pid, log and renders under RoVibe's state folder (`blender/`). One process
serves everyone: its memory does not grow with the number of agents, only with what their scenes hold.

## Scenes

Each agent works in a scene named after it (its `ROVIBE_AGENT`), `<agent>-asset` for `blender_view_asset`, and the
window uses `library`. `blender_reset` empties an agent's scene. Renders land in
`<state>/blender/renders/<scene>/<time>-<view>.png`; the newest `keep_renders` of each scene are kept.

Views are framed on the scene's renderable objects: `iso` (default), `front`, `back`, `right`, `left`, `top`,
`iso_back`, `camera` (the scene's own camera), or any `yaw`/`pitch` in degrees. A sun is added for the render when the
scene has no light. If the chosen engine fails (no GPU for EEVEE, for example), Workbench is used and the answer says
so.

## Settings

```toml
[blender]
autostart = true       # start with the window
idle_minutes = 30      # stop after this long without a request (0: never)
engine = "eevee"       # eevee, workbench or cycles
size = 640             # render size in pixels (square)
keep_renders = 30      # per scene
```

The program is `[assets] blender` (also used for model previews).

## Command line

```bash
rovibe blender status
rovibe blender start | stop
rovibe blender run --scene test --code 'bpy.ops.mesh.primitive_monkey_add(); print(len(scene.objects))'
rovibe blender render --scene test --view iso --view front --engine workbench
rovibe blender view --asset 42            # a library model, as the window shows it
rovibe blender import model.glb --scene test --clear
rovibe blender export out.glb --scene test
rovibe blender reset --scene test
rovibe blender show smoke.flipbook.png --scene test --label "smoke v2"   # an image on the Blender page
```

## Blender skills

Agents get four Blender skills (`blender-core`, `blender-asset-qa`, `blender-export-pipelines`,
`blender-game-optimization`, see [ADD_AGENT.md](ADD_AGENT.md#bundled-skills)). Their scripts run inside this Blender
through `blender_run` (each agent in its own scene), and the QA gate's looks use `blender_render`.

Images an agent makes outside its 3D scene (the VFX skill's textures and flipbooks, animation contact sheets, QA
sheets in wireframe or one colour per part) go on the same page with `blender_show`, in the agent's history.
Transparent images are shown on a dark grey, as particles look in a game.

## MCP tools

`blender_run`, `blender_scene`, `blender_render`, `blender_view_asset`, `blender_import`, `blender_export`,
`blender_reset`: see [MCP_TOOLS.md](MCP_TOOLS.md#blender-rovibes-headless-blender). The agent brief and the asset
tools tell agents that a 3D file cannot be seen by reading it: they look at models through RoVibe's Blender.

---
name: blender-core
description: Foundation for any Blender 5.2+ task an agent drives - running bpy via MCP (live) or headless CLI, context overrides, locale-safe node lookup, enum discovery, 5.x API changes, verification. Use first for any Blender, bpy, .blend or 3D-asset request; routes to the specialized blender-* skills.
license: MIT
compatibility: Blender 5.2 LTS or newer, verified on 5.3. Optional blender-mcp server for live sessions.
metadata:
  author: blender-agent-skills
  version: "1.2.0"
---

# Blender Core (5.2 LTS+, 5.3)

## In RoVibe (read first)

Adapted for RoVibe from [EL4CTEO/blender-skills](https://github.com/EL4CTEO/blender-skills) (MIT). RoVibe bundles
four of its skills: `blender-core`, `blender-asset-qa`, `blender-export-pipelines` and `blender-game-optimization`.
Skills named here but not bundled (rigging, UVs, baking…) are not installed: do that part with `blender-core`'s
rules and the Blender manual.

- **Where code runs**: RoVibe's shared headless Blender (5.x, the user has 5.3). `mcp__rovibe__blender_run` runs
  Python in **your own scene** (`bpy`, `scene`, `Vector`, `math` defined); this is the "Live (MCP)" path below,
  with `blender_run` in place of `execute_blender_code`. Each call is a fresh namespace: re-import every time.
  The scene is already the context scene: never switch `window.scene`, never touch other scenes (other agents
  work in them), never `read_factory_settings` or open another file in that Blender.
- **`<skills_dir>`** is the folder that holds this skill's folder (the parent of the directory this file is
  in). Use its absolute path in `sys.path.insert`.
- **Looking at it** ("MCP `look`" below): `mcp__rovibe__blender_render` (views `iso`, `front`, `right`, `top`,
  `iso_back`, or `yaw`/`pitch`; `engine: "workbench"` for a quick solid look). The images come back to you and
  the user sees them on RoVibe's Blender page. `blender_scene` lists objects with dimensions and polygons.
  Images you make another way (a `review_shots` sheet, a baked texture) go on the same page with
  `mcp__rovibe__blender_show`.
- **Files in and out**: `blender_import` (a file or `asset_id` of the library), `blender_export` (.glb/.fbx/
  .obj/.blend). The export script here also works through `blender_run` with an absolute `out` path.
- **Headless CLI** (`run_in_blender.py`) starts a separate Blender: use it only for a `.blend` file of your own
  or a batch job, with the `gpu` lock if it renders.
- The user's own Blender window (the `blender` MCP, `execute_blender_code`) is theirs: use it only when they
  ask for it.
- Search the asset library (`assets_search`, kind `model`) before modeling; `blender_view_asset` shows a
  library model. Register finished models with `assets_register`.

## Route to the specialized skill
| Task | Skill |
|---|---|
| Poly budgets, LODs, draw calls, cleanup | `blender-game-optimization` |
| Export: glTF/FBX/USD to Roblox (and Unity, Unreal, Godot, web) | `blender-export-pipelines` |
| Checking a mesh/asset before delivery (always) | `blender-asset-qa` |

The upstream collection has more skills (modeling, UVs, materials, rigging, animation…); RoVibe does not bundle
them.

## Execute
**Live (blender-mcp `execute_blender_code`)**: work in small steps and print only what you need. To call a skill script, import it:
```python
import sys, importlib; sys.path.insert(0, r"<skills_dir>/blender-asset-qa/scripts")
import qa_check; importlib.reload(qa_check); print(qa_check.run(objects=["Chair"]))
```
Each MCP call runs in a **fresh namespace**: re-`import` in every call. That's cheap because modules stay cached in `sys.modules`. `reload` only after editing a script.
**Headless (any agent with a shell)**: this prints only the script's JSON (`@@JSON@@` lines):
```
python <skills_dir>/blender-core/scripts/run_in_blender.py --blend in.blend <script.py> -- --objects Chair --save out.blend
python <skills_dir>/blender-core/scripts/run_in_blender.py --expr "import bpy; print(len(bpy.data.objects))"
```
**Windows + Git Bash**: call `run_in_blender.py` normally, with no `MSYS_NO_PATHCONV=1` prefix and no `cygpath`: it undoes Git Bash's path rewriting itself (`//out.png` → `/out.png`), so `~/.claude/skills/...` paths and `//` blend-relative paths both work. Calling `blender` directly from Git Bash is not covered: write `//out.png` as `//./out.png` there, or go through `run_in_blender.py`.
**WSL2 + Windows Blender**: `python3`; auto-finds `blender.exe` under Windows `Program Files`, `Steam`, and `%LOCALAPPDATA%` on `/mnt/<drive>`. `BLENDER_EXE` remains an override (`/mnt/c/...` or `C:\...`). WSL paths passed to Windows `blender.exe` are converted with `wslpath`; no user wrapper is needed.
Raw form: `blender -b in.blend --factory-startup --python-exit-code 1 -P x.py -- args`. Every script here exposes `run(**kw) -> dict` and the same flags after `--`.
**First call in a session**: `scripts/env_report.py`, which returns the version, engines, GPU, add-ons, units, color management and scene counts.

## Rules
- **Data API over operators**: use `bpy.data`, `bmesh`, `mesh.attributes`, and `foreach_get/set` with numpy. Operators depend on context and selection, and many need a 3D View, which background mode doesn't have.
- If an operator is unavoidable: `with bpy.context.temp_override(object=ob, active_object=ob, selected_objects=[ob], selected_editable_objects=[ob]): bpy.ops...`. Check that the result is `{'FINISHED'}`.
- **Edit mode isolation**: `ob.data` isn't updated while in Edit Mode. Use `bmesh.from_edit_mesh` + `bmesh.update_edit_mesh`, or switch to OBJECT mode before reading.
- **Nodes**: find them by `type` (`n.type == "BSDF_PRINCIPLED"`), never by `name`, because names are localized. Sockets by English name or `identifier` are fine.
- **Enums**: read the valid values with `[i.identifier for i in T.bl_rna.properties[p].enum_items]`. Dynamic enums (`render.engine`, `view_transform`, `look`) under-report, so assign them inside `try/except TypeError` (the message lists the valid values).
- **Engines**: `BLENDER_EEVEE`, `CYCLES`, `BLENDER_WORKBENCH`. Cycles device: `scene.cycles.device = "GPU"` + preferences `compute_device_type`.
- **Evaluated data**: use `ob.evaluated_get(depsgraph)`, then `.to_mesh()`, then always `.to_mesh_clear()`. Call `view_layer.update()` before reading `matrix_world` after a change.
- **Freed data**: applying or removing a modifier, or removing an object or ID, frees it. Collect names first (`[m.name for m in ob.modifiers]`) and never touch the old Python reference afterward, because it returns garbage or crashes.
- **Never trust default names** ("Cube.001"). Keep object references, rename explicitly, and look objects up via `bpy.data.objects[name]`.
- **Scale**: 1 unit = 1 m. Apply rotation/scale (`transform_apply`) before bevels, modifiers with distances, rigging, physics, baking and export.
- **Paths**: `bpy.path.abspath("//textures/x.png")` resolves relative to the .blend. Save explicitly; use `save_as_mainfile(filepath=..., copy=True)` for backups.
- **Live sessions are the user's work**: never `read_factory_settings`, never delete data you didn't create, and save a backup copy before destructive batch edits.
- **GPU module in background**: call `gpu.init()` first (5.2+). `bgl` no longer exists.
- **Big meshes**: no per-vertex `bpy.ops`. Use numpy `foreach_get` (see references/bpy-patterns.md).

## 5.x API changes that break old tutorials/LLM memory
`action.fcurves` → channelbags · `scene.node_tree` → `scene.compositing_node_group` · `material.use_nodes` is deprecated (new materials already have nodes) · `mod["Socket_2"]` → `mod.properties.inputs.Socket_2.value` (5.2) · `BLENDER_EEVEE_NEXT` → `BLENDER_EEVEE` · Boolean `FAST` → `FLOAT` · bone layers → bone collections · `bl_info` add-ons → extensions (`blender_manifest.toml`) · `bpy.props` values are no longer dict-accessible (`scene["cycles"]`) · 5.3: compositor effects stack, glTF WebP options → compressed-image options, VSE `EXPAND` → `RIPPLE`. Full table: [references/api-changes-5x.md](references/api-changes-5x.md).

## Verify (required before saying "done")
1. Numbers, not adjectives: report tris, objects, materials, dimensions (`ob.dimensions`) and the output files written.
2. Geometry changed → run `blender-asset-qa` `qa_check.py` (z-fighting, detached parts, non-manifold, flipped normals, scale).
3. Look at it: MCP `look` (`mode="angles"`, shading `material`/`wireframe`). Headless: `blender-asset-qa/scripts/review_shots.py` renders contact sheets.
4. Re-read your own output: confirm that exported files exist and that their size is non-zero.

## References
- [references/api-changes-5x.md](references/api-changes-5x.md): 4.x→5.3 migration table. Load it when code fails with AttributeError/KeyError.
- [references/bpy-patterns.md](references/bpy-patterns.md): verified snippets for bmesh, attributes, numpy, temp_override, depsgraph, drivers, append/link, handlers and timers.

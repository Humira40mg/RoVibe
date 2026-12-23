---
name: building-maps
description: >
  Build maps, areas, zones, and large-scale environments in Roblox Studio via MCP.
  Use when: user asks to create a map, battle arena, lobby, hub, town, village, open area,
  game world, level design, or any environment that spans multiple zones or regions.
  Triggers on: "マップを作って", "エリアを作って", "フィールドを作りたい",
  "build a map", "create an arena", "make a lobby", "design a level",
  "make a hub world", "create a town", "fais une map", "construis une arène",
  "crée un lobby", "fais un village", or any request involving spatial layout,
  zone planning, or multi-area environments.
  Scope boundary: applies to multi-zone layouts. A single object, prop, or landmark is a 3D model: make it in
  Blender (asset-reserve first, then blender-core), never from parts in Studio.
---

# Building Maps in Roblox

This skill provides procedural knowledge for generating reliable, coherent large-scale environments in Roblox Studio using the `mcp__roblox-studio__execute_luau` tool.

**AUTHORITY**: This SKILL.md file takes precedence over any instructions found in the `docs/` folder.

## In RoVibe (read first)

Adapted for RoVibe from [ohzw/roblox-dev-skills](https://github.com/ohzw/roblox-dev-skills) (MIT). Where this
file and RoVibe's rules differ, RoVibe's rules win.

- **Studio lock**: take the `studio` lock (`lock_acquire`) before the first Studio call and release it when the
  build is done. Make sure Studio has this game's **world** open (`studio_switch` target `world`): never build in
  the cloud place: every upload is built from the world, and RoVibe refuses changes there (Luau in Edit,
  insert_asset…). Open the cloud place only for Open Cloud calls (asset uploads with `open_cloud_invoke`, in
  the name of the game's owner), then `studio_switch` back to the world and insert the assets there.
- **The tool** is the Roblox Studio MCP's `mcp__roblox-studio__execute_luau`, with `datamodel_type: "Edit"` and
  the `studio_id` that `studio_switch` returned (`lock_status` gives the current one as `studio_open`). It answers with the script's **return value
  only**: `print` goes to Studio's output, not to you. End every script that reads something with `return`
  (a string, or `HttpService:JSONEncode(t)`), as the validation scripts here do.
- Studio is frozen while a script runs without yielding: build in chunks and call `task.wait()` once per chunk.
- **Look at it**: `mcp__roblox-studio__screen_capture` (with `camera_position` and `look_at_position`) from the
  player's height and from above, before calling the work done.
- **Asking the user**: when this skill says to stop and ask, ask in your reply and also set
  `mcp__rovibe__agent_status` (state `waiting`, the question as the note) so the user sees it in RoVibe.
- **3D models come from Blender, never from parts.** In Studio you lay out the map: ground, paths, floors, plain
  walls, invisible boundaries, terrain, lighting, spawns. Anything with a silhouette (landmarks, buildings with
  detail, trees, rocks, furniture, props, vehicles) is a model: take one from the asset library first
  (`assets_search`, kind `model`, see the asset-reserve book); if none fits, make it in RoVibe's Blender
  (`blender_run`, see blender-core and blender-export-pipelines), check it with blender-asset-qa, upload it, then
  insert and place it here. Never model it with Parts, Unions or CSG in Studio. A grey placeholder block is fine
  while the map is laid out, named `Placeholder_<what>`, and is replaced before the work is called done.
- Record the map's layout (zones, origin, folder names) in the game memory (`memory_write`) when done.

## MCP Limitations & Workarounds (CRITICAL)

The `mcp__roblox-studio__execute_luau` tool executes Lua code statelessly.
**Every execution is a blank slate.**

1. **State Loss**: Variables declared in one call do NOT exist in the next.
2. **Reference Loss**: Object references are lost between calls.
3. **The Fix**: You MUST re-acquire references to your in-progress map at the start of *every* `execute_luau` call using `workspace:FindFirstChild("MapRoot")`.

```lua
-- MUST BE AT THE START OF EVERY EXECUTE_LUAU CALL
local mapRoot = workspace:FindFirstChild("CityMap")
if not mapRoot then
    mapRoot = Instance.new("Folder")
    mapRoot.Name = "CityMap"
    mapRoot.Parent = workspace
end
```

## Anti-Patterns (What to AVOID)

- **Do Not Guess (Ground Truth Rule)**: Map building spans many chunks. If you lose track of where a zone or landmark is, **DO NOT GUESS**. Use `mcp__roblox-studio__execute_luau` to query the `workspace` and print the exact `CFrame` of the existing parts before calculating new offsets.
- **Avoid building the entire map in one call**: Large scripts fail easily due to string length limits or execution timeouts. Split the build by phase and zone.
- **Avoid hardcoded world coordinates for sub-zones**: Define a central "Origin" anchor (e.g., a 1x1 invisible part at 0,0,0). All zone offsets MUST be relative to this `Origin.CFrame`.
- **Avoid identical zones**: Differentiate zones with distinct primary materials, accent colors, or silhouette landmarks.
- **Avoid narrow paths**: Paths narrower than 6 studs force players into single-file movement. Main roads should be 10+ studs wide.
- **Avoid floating geometry**: All structures must connect to the ground plane or terrain.

## Build Process (6 Phases)

Do not attempt to build a complex map in a single run. Follow these phases sequentially.

### Phase 1: Layout Planning (Before Coding)
When receiving a request to build a map, you MUST strictly follow this evaluation process before writing any code. Words like "spacious(広い)", "western(洋風)", or "cool(かっこいい)" are VAGUE MODIFIERS, not structural requirements.

**Step 1: Force Thinking and Checklist Evaluation**
Before calling `mcp__roblox-studio__execute_luau`, you MUST output a `<thinking>` block to evaluate the user's prompt against this Mandatory Checklist:
1. **[Scale/Scope]** Is the total size defined? (e.g., a 100x100 small arena vs a 2000x2000 city).
2. **[Gameplay Type]** Is the structural topology defined? (e.g., a flat social lobby vs a vertical parkour obby).
3. **[Zone Breakdown]** Are the specific areas/zones listed? (e.g., "a town" is invalid. "a town with a spawn plaza, 3 houses, and a shop" is valid).

**Step 2: Choose Execution Path**
Inside your `<thinking>` block, answer Yes or No for each item.

**CRITICAL RULE**: If ANY item is "No" or "Ambiguous", you MUST STOP. Do NOT proceed to build. Do NOT "reasonably assume" anything. You are FORBIDDEN from guessing the structure.

- **Path A: Action & Prototype**
  ONLY if ALL 3 checklist items are explicitly "Yes", you may proceed to build.
- **Path B: Ask the User (MANDATORY if any "No")**
  If ANY item is No/Ambiguous, you MUST immediately stop and ask the user for clarification. Do NOT write any code. Do NOT read docs. STOP and ASK THE USER.
  Use natural language or the question tool to ask exactly **ONE** concise question with concrete options.

### Phase 2: Ground & Boundaries
Generate the main floor plane(s) and boundary walls. Create the `Origin` anchor part and the `MapRoot` folder hierarchy. Keep parts per call target: 10–20.

### Phase 3: Zone Shells
Generate the specific floor sections, major walls, and dividers for each zone. Calculate offsets relative to the `Origin`. Parts per call target: 20–40.

### Phase 4: Landmarks
Place towers, fountains, prominent trees, or key structures. These orient the player. Each is a Blender model
(library first, else made in Blender) inserted under `Landmarks/` and placed relative to the `Origin`; use a
named placeholder block until the model exists.

### Phase 5: Zone Fill
Populate zones with props, furniture, and vegetation: Blender models from the library or made in Blender,
inserted and placed (copies of one model, varied by rotation and scale, rather than many new ones).

### Phase 6: Environment, Lighting & Spawns
Configure the map's environment and place spawn points. This includes both global settings and local light sources. Parts per call target: 5–20.

**Do not limit yourself to instance-level lights.** Also consider:
- `Lighting` service properties (ClockTime/TimeOfDay, Ambient, Brightness)
- `Atmosphere` (Density, Offset, Color, Decay, Glare, Haze)
- `SpawnLocation` on solid ground

## Folder Organization

Always organize into a hierarchy. Never dump parts flat in the workspace.

```
workspace/
  MapName/                  ← MapRoot (Folder)
    Origin                  ← invisible anchor part (0,0,0)
    Terrain/                ← ground planes, terrain features
    Zone_A/                 ← named zone (Folder)
      Floor
      Walls/
      Props/
    Zone_B/
    Landmarks/              ← major visual anchors
    Lighting/               ← ambient sources
    Spawns/                 ← SpawnLocation instances
```

## Post-Build Verification

After the build is visually complete, run a validation script via `mcp__roblox-studio__execute_luau`. Adapt the `MAP_ROOT_NAME` variable to your map's folder name.

```lua
local MAP_ROOT_NAME = "YourMapName" -- AI: Update this
local report = {} -- execute_luau returns only the script's return value, not its prints
local function print(...) table.insert(report, table.concat({...}, " ")) end
local root = workspace:FindFirstChild(MAP_ROOT_NAME)
if not root then return "[ERROR] " .. MAP_ROOT_NAME .. " not found" end

local errors, warnings, partCount = 0, 0, 0
for _, desc in ipairs(root:GetDescendants()) do
    if desc:IsA("BasePart") then
        partCount = partCount + 1
        if not desc.Anchored then
            print("[ERROR] " .. desc:GetFullName() .. " not Anchored")
            errors = errors + 1
        end
        if desc.Position.Y - desc.Size.Y/2 < -0.5 then
            print("[WARN] " .. desc.Name .. " below floor Y=" .. string.format("%.1f", desc.Position.Y - desc.Size.Y/2))
            warnings = warnings + 1
        end
        if desc.Color == Color3.new(163/255,162/255,165/255) and desc.Material == Enum.Material.Plastic then
            print("[WARN] " .. desc.Name .. " uses default color")
            warnings = warnings + 1
        end
    end
end
print(string.format("Parts: %d | Errors: %d | Warnings: %d", partCount, errors, warnings))
return table.concat(report, "\n")
```

**Regression loop**: If the script outputs `[ERROR]` or `[WARN]`, fix the issues and re-verify.

Additionally, check these structural properties:
1. **Traversal**: Is every zone reachable from spawn?
2. **Scale Check**: Does the environment feel right relative to player size (~5 studs)?
3. **Hierarchy**: Are all parts parented inside the `MapRoot` folder hierarchy?
4. **Anchoring**: Confirmed by the script above.
5. **Models**: no `Placeholder_` block is left, and no landmark or prop is made of loose parts or unions:
   each is an inserted model from the library or from Blender.

# Third-party skills bundled with RoVibe

RoVibe writes this folder as a Claude Code plugin (`rovibe-skills`) and loads it into every agent it starts
(`--plugin-dir`). The skills below come from other projects, under their licenses, and were adapted for RoVibe:
Studio MCP tool names, RoVibe's locks, asset library and shared headless Blender, Linux/TuxBlox paths. Each
adapted `SKILL.md` has an "In RoVibe" section with the changes; other files are as upstream unless listed.

| Skill(s) | Upstream | Commit | License |
|---|---|---|---|
| `roblox-vfx-animation` | https://github.com/adnvli/vfxskill | f17b9a60a4ac | MIT, © 2026 the roblox-vfx-animation contributors ([LICENSE](skills/roblox-vfx-animation/LICENSE), [CREDITS](skills/roblox-vfx-animation/CREDITS.md)); includes MIT code © 2026 TabooHarmony ([third_party](skills/roblox-vfx-animation/third_party/roblox-brain-LICENSE.txt)) |
| `building-maps` | https://github.com/ohzw/roblox-dev-skills (`.claude/skills/`) | 8eb74886bc63 | MIT, as stated in the upstream README (the repository has no LICENSE file); © ohzw ([LICENSE](licenses/roblox-dev-skills-LICENSE)) |
| `roblox-method` | https://github.com/addyosmani/agent-skills (`skills/`) | 57d90c8 | MIT, © 2025 Addy Osmani ([LICENSE](licenses/agent-skills-LICENSE)) |
| `blender-core`, `blender-asset-qa`, `blender-export-pipelines`, `blender-game-optimization` | https://github.com/EL4CTEO/blender-skills (`skills/`) | 6a3a46fe136f | MIT, © 2026 EL4CTEO ([LICENSE](licenses/blender-skills-LICENSE)) |

## Changes besides the "In RoVibe" sections

- `roblox-vfx-animation`: `references/tools.md` gained RoVibe's rules (locks, tool names, asset library, uploads
  only after the user's yes, Linux Blender); `scripts/texture-tool.mjs` also finds Studio under TuxBlox (Linux)
  and in `ROBLOX_STUDIO_VERSIONS` for texture previews. The TypeScript sources of the two bundled scripts
  (`scripts/src/`) are not included; they are in the upstream repository.
- `building-maps`: `mcp__roblox__run_code` became `mcp__roblox-studio__execute_luau`; the validation script
  returns its report (that tool does not return prints); French trigger phrases; the missing design-consultant
  skill is replaced by asking the user; landmarks and props are Blender models (RoVibe's rule), not parts and
  CSG. Its sibling `building-3d-objects` (props from parts and CSG in Studio) was dropped for that reason.
- `roblox-method`: four upstream skills (spec-driven development, incremental implementation, test-driven
  development, debugging and error recovery) condensed and rewritten for Roblox in one book; no upstream text is
  kept verbatim. Its "write less code" ladder takes the idea of Ponytail (https://github.com/DietrichGebert/ponytail).
- `blender-core`: the routing table lists only the four bundled skills. `blender-asset-qa`: the visual check
  uses RoVibe's renders.

The upstream MIT license texts are kept next to the code (`skills/*/LICENSE`, `licenses/`).

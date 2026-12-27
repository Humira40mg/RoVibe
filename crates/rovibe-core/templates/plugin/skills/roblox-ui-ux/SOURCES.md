# Sources of the roblox-ui-ux book

Everything is rewritten in our own words. `[user]` marks the user's own rules: they win over the others. Pages were read on 2026-12-27.

| Tag | Source | Used for |
|---|---|---|
| user | The user's remarks to agents, 2026-12-27: scale everything, readable text on every screen, never overlap, no dot separators, no outlined boxes, no left bars, ask for the style or derive it from the theme | the rules, style |
| R1 | Roblox Creator Hub, "Size modifiers and constraints", https://create.roblox.com/docs/ui/size-modifiers | 9 px minimum, constraints, AutomaticSize |
| R2 | Roblox Creator Hub, "On-screen UI containers", https://create.roblox.com/docs/ui/on-screen-containers | safe areas, display order |
| R3 | Roblox Creator Hub, "UI styling" and `StyleQuery`, https://create.roblox.com/docs/ui/styling | style sheets |
| R4 | Roblox Creator Hub, `GuiService`, https://create.roblox.com/docs/reference/engine/classes/GuiService | text size setting (does not apply to TextScaled), display size, reduced motion |
| R5 | Roblox Creator Hub, `StudioDeviceSimulatorService`, https://create.roblox.com/docs/reference/engine/classes/StudioDeviceSimulatorService | changing device from a script |
| D2 | A developer who drives the simulator through the Studio MCP server (edit mode only, one play test per device), https://github.com/laazyj/amy-and-the-rainforest-roblox/pull/50 | testing on devices |
| R6 | Roblox Creator Hub, interface design curriculum (art style, wireframes), https://create.roblox.com/docs/tutorials/curriculums/user-interface-design | thumbs, reserved areas, palette, fonts |
| R7 | Roblox Creator Hub, "UI and UX design", https://create.roblox.com/docs/production/game-design/ui-ux-design | hierarchy, conventions, context |
| X1 | Xbox Accessibility Guideline 101, text display, https://devdocs.xbox.com/build/game-principles/accessibility/xag-deep-dives/xag-101-text-display.md | 18 px (computer) and 26 px (console) at 1080p |
| X2 | Xbox Accessibility Guideline 102, contrast, https://devdocs.xbox.com/build/game-principles/accessibility/xag-deep-dives/xag-102-contrast.md | 4.5:1 and 3:1 |
| G1 | "How to find a UI theme for your game", Mighty Bear Games, https://medium.com/mighty-bear-games/how-to-find-a-ui-theme-for-your-game-3dc7ce3599fb | several directions, then three key screens |
| G2 | Beastieball deep dive, Game Developer, https://gamedeveloper.com/art/deep-dive-developing-a-clear-and-consistent-visual-language-in-the-ui-of-beastieball | one shape repeated everywhere |
| A1 | "7 signs a UI has been vibe coded", The Fountain Institute, https://www.thefountaininstitute.com/blog/signs-vibe-coded-ui | machine-made look |
| A2 | "60 signs of AI slop in UI design", Supercharge (summary only), https://supercharge.design/blog/60-signs-of-ai-slop-in-ui-design | machine-made look |
| A3 | Impeccable, anti-patterns, https://www.mintlify.com/pbakaus/impeccable/concepts/anti-patterns | machine-made look |
| A4 | Refero, "Anti-AI-slop guide", https://github.com/referodesign/refero_skill | machine-made look |
| D1 | Roblox developer forum, reports on UIScale with AutomaticSize (titles only: the forum could not be opened), for example https://devforum.roblox.com/t/uiscale-breaking-automaticsize/3465045 | why ScreenScale does not use UIScale |

Not from a source, this book's own choices: the factor's floor (0.6) and TV boost (1.25), the five text roles, the 12 px floor on phones, the durations and the
theme table. Change them if a play test says otherwise.

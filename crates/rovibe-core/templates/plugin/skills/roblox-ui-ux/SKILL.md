---
name: roblox-ui-ux
description: >
  Design and build Roblox interfaces (HUD, shop, inventory, menus, pop-ups, buttons, notifications) that are
  readable on every screen, never overlap, fit the game's theme and don't look machine-made: scaling boxes and
  text from phone to TV, layouts that cannot collide, choosing a style with the user or from the game's theme,
  UX of common screens, checks. Use before creating, restyling, fixing or reviewing any screen, HUD, menu, GUI
  or icon set; or when asked "fais l'interface", "refais l'UI", "améliore le menu", "le texte est trop petit",
  "les textes se superposent", "ça ne s'adapte pas à l'écran", "ça fait trop IA", "make the shop UI",
  "it looks AI-generated". For the reactive UI library (Vide), see also roblox-libraries.
---

# Roblox UI and UX

An interface is finished when it is readable on a phone, a computer and a TV, when nothing overlaps on any of
them, and when a player could guess the game from the interface alone. These are the points the user corrects most
often: treat them as requirements, even when the mission does not repeat them.

| File | Read it |
|---|---|
| [references/scaling.md](references/scaling.md) | before writing any UI code: the scaling module, text sizes, layouts to copy, testing on devices |
| [references/style.md](references/style.md) | before choosing a colour, a font or a shape: finding the style, themes, what looks AI-made and what to do instead |
| [references/ux.md](references/ux.md) | for a new screen: HUD, shop, inventory, pop-up, notifications, states, touch and gamepad |

## The rules

**Size**

1. **Everything scales with the screen: boxes, text, margins, corners, strokes.** One factor for the whole
   interface, computed from the screen, with a floor for phones and a boost for TVs. Copy
   [assets/ScreenScale.luau](assets/ScreenScale.luau) instead of inventing one.
2. **Text is readable everywhere.** Never under 12 px on a phone, 18 px at 1080p, 26 px on a TV. Text sizes
   come from a short list of roles (caption, body, button, heading, title), never chosen label by label.

**Overlap**

3. **Texts never overlap, on any screen, with any content.** Make it impossible by construction: neighbours
   live in the same `UIListLayout`, `UIGridLayout` or flex row, and boxes grow with their text (`AutomaticSize`). Two
   elements placed by hand near each other will collide one day.
4. **Design for the longest content**: a 20-character player name, `999.9M` coins, a translation 40 % longer, an
   empty list and a list of 60 items.

**Style**

5. **Never style before you know the style.** Look for it in the mission, the game's documents, its memory and its
   existing screens. If nothing says it, ask the user which style they want. If they have no precise idea, derive
   it from the game's theme ([style.md](references/style.md)).
6. **No box with an outline as decoration.** Not a black box with a coloured outline, nor a white one with a
   black outline, nor a coloured one with a black or white outline. Separate with value contrast, space, a shape,
   a material or a shadow.
7. **No coloured bar on the left of a card, a row or a message.**
8. **No dot between pieces of information.** `Level 12 · 340 coins · Rare` becomes separate elements, a line break
   or a real sentence. The same goes for `•` and `|` used as separators.
9. The rest of the machine-made look (purple-to-blue gradients, neon glow, emoji as icons, cards inside cards,
   everything in the same rounded rectangle) is in [style.md](references/style.md), each with a replacement.

**Use**

10. **One main action per screen**, the most visible one. The others look secondary.
11. **Every tap answers at once** (press state, then sound or movement), and every state exists: normal, hover, pressed,
    disabled with its reason, selected, loading, empty.
12. **Fingers, mouse and gamepad.** Touch targets of 44 px or more on a phone, nothing under Roblox's top bar, the
    thumbstick or the jump button, and everything reachable with a gamepad.

If the user or the game's documents ask for something these rules forbid, the user wins: say it once, then do it.

## Method

1. **Look.** `game_map` and the code folder for the current screens and UI library, `studio_views` for how the
   game looks, `memory_search` for "UI style". A game that already has a style keeps it: extend it, and only change
   the style if the mission says so.
2. **List the content.** For the screen: what the player comes to do, the information that decides it, the one main
   action, everything else. Drop what does not help. Write the longest value of each text.
3. **Settle the style**, following [style.md](references/style.md). While waiting for the user's answer, go on with
   step 4: it does not depend on it.
4. **Block it in grey.** Real texts, real layout, no colour, on the three screens of step 6. The hierarchy must be
   clear in grey before any styling.
5. **Style it** from one theme module (colours, fonts, text roles, corners, shadows). A colour or a font typed
   directly into a screen's code is a mistake. Icons and textures: the `asset-reserve` skill first, then generate.
6. **Check on a phone, a computer and a TV** (or 4K), with the longest content: `studio_ui_check` on each, and look
   at each screenshot. How to switch device is in [scaling.md](references/scaling.md#test-on-real-screen-sizes).
7. **Record the style** with `memory_write` (a note "UI style": the idea in one sentence, where the theme module is, what
   the user liked and refused), so the next screen, made by you or a colleague, matches.

## Before saying it is done

- [ ] `studio_ui_check` finds nothing on a phone, a computer and a TV, with the longest content
- [ ] You looked at the three screenshots: hierarchy, margins, nothing cramped or lost in the middle
- [ ] Text over the 3D world stays readable over a bright and a dark place
- [ ] No decorative outline, left bar, dot separator, or other item of the list in style.md
- [ ] Without its title, the screen still belongs to this game and not to any other
- [ ] Every button: press state, disabled state, gamepad focus; every list: empty state
- [ ] The report shows the phone and computer screenshots and says which style was used and why

## Adding to this book

The user's own remarks are the best source. When they correct an interface, and the remark holds for every game, add it
to the right file as an action to take or check, tagged `[user]` with the date. A taste for one game goes in that game's
memory instead. Sources are in [SOURCES.md](SOURCES.md).

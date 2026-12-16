---
name: asset-reserve
description: >
  Find and reuse assets that already exist (sounds, music, voices, 3D models, textures, images, icons)
  before generating new ones, and leave a good card on everything you make. Use whenever a task needs an
  asset: "add a sound", "make a model", "we need music for the lobby", "fais un bruitage",
  "génère un modèle", "il faut une musique", "trouve une icône", or before calling any generation tool
  (sfx, music, voice, 3D, texture, image).
---

# The asset reserve

Every asset you or another agent ever made is in RoVibe's library, with a card: name, description,
keywords, style, mood, verdict, the games that use it, its Roblox ids. Generating costs time, GPU and
money, and gives a game two slightly different cannons. Reuse first.

## Before making anything

1. `assets_styles` (with the game): the styles this game already uses. Your asset must fit one of them.
2. `assets_search` with what you need, in plain words. It searches words AND meaning, in any language
   ("cannon blast" finds "explosion de canon"). Try two wordings: what it is ("door creak") and what it
   is for ("haunted house ambience"). Filter with `kind`, `style`, `min_ms`/`max_ms` for sounds.
3. Look before you judge: `assets_get` shows previews; for a 3D model, `blender_view_asset`.
4. Prefer an asset that fits 80 % and matches the game's style over a new one that fits 100 %.
   A sound can be pitched, trimmed or layered in Roblox; a model can be recoloured or scaled.
5. Take it with `assets_use` (id, game): it links it to the game and gives you its file and Roblox ids.
   Reuse a Roblox id when the game's owner already has it; upload only when it has none.

## When nothing fits

Generate. If the generation tool is refused because close assets exist, read the list: if one fits,
`assets_use` it; if none does, call `assets_override` with an honest justification (it is shown to the
user), then call the tool again.

## After making something

RoVibe adds what your tools make to the library by itself and tells you the new ids. Right away, for
each one, call `assets_describe`:

- `description`: one concrete sentence on what it looks or sounds like and what it is for
  ("Short dull cannon shot with a wooden creak, for ship broadsides"). Not the prompt again.
- `keywords`: 5 to 10 search words, in the user's language and in English.
- `style`: one of the game's styles from `assets_styles`; a new short one (`cartoon-pirate`) only when
  the game has none that fits.
- `mood` for sounds and music ("epic, tense").
- `verdict`: `rejected` on a bad result (it is never offered again), `kept` on one you checked;
  `variant_of` when it is a new version of an older asset.

Files you made by hand (a script, Blender) are found by RoVibe's scan of the game's folders after your
session, or right away with `assets_register`. Keep assets inside the game's folder, in folders that say
what they hold (`assets/sfx/cannons/`): folder names become keywords.

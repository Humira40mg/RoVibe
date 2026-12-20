---
name: roblox-libraries
description: >
  Proven Roblox libraries to use instead of writing the same system by hand: player data saving (ProfileStore),
  cleanup of connections and instances (Trove), async work (Promise), reactive UI (Vide), typed and validated
  remotes (Blink), installed with pesde or Wally. Use before writing data saving, remotes or networking, a UI
  framework, cleanup code or retry/timeout logic; when the user asks to "save the data", "add a remote", "make
  a menu"; or when adding a package to a game.
---

# Proven libraries

Twenty lines on top of a library that thousands of games use beat three hundred lines written today: fewer bugs,
fewer tokens, fewer reviews. Each sheet in `references/` is one page: what it solves, how to install it, the code
to copy, the mistakes to avoid.

| Need | Library | Sheet |
|---|---|---|
| Save player data (no data loss, no item duplication between servers) | ProfileStore | `references/profilestore.md` |
| Disconnect, destroy and cancel everything a thing created, at once | Trove | `references/trove.md` |
| Wait, retry, time out, run in parallel, cancel | Promise | `references/promise.md` |
| Screens and menus that update by themselves | Vide | `references/vide.md` |
| Remotes: typed, small on the network, values checked on the server | Blink | `references/blink.md` |
| Install any of them | pesde or Wally | `references/packages.md` |

## Rules

1. **Use what the game already has.** Look first: `game_map`, `wally.toml`, `pesde.toml`, `Packages/`,
   `ServerPackages/`, `roblox_packages/`. A game on Wally stays on Wally; never add a second package manager, a
   second UI library (a game on Fusion or Roact keeps it) or a second networking layer.
2. **One library per need.** Do not mix Promise with another future library, or Trove with Maid/Janitor.
3. **Read the sheet before the code.** Copy its pattern; do not write the library's API from memory. When the
   sheet does not say, read the package's own source in the packages folder (the types are at the top).
4. **Installing a package changes the game.** Say which one and why in your report. Packages folders are never
   edited by hand and are skipped by the checks.
5. **Data saving is never improvised.** No hand-written `DataStore:SetAsync` for player data: ProfileStore.
   Test it in Studio with API access on, or with its mock (`references/profilestore.md`).

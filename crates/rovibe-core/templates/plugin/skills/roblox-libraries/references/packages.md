# Installing packages: pesde or Wally

**A TypeScript game (roblox-ts) uses npm instead**: see "Packages" in its `roblox-ts` skill, and skip this sheet.

Use the game's package manager. Neither? Prefer **pesde** (it also installs Wally packages).

## The packages used by these sheets

| Library | Wally name (checked Dec 2026) | Realm |
|---|---|---|
| ProfileStore | `lm-loleris/profilestore` (1.0.x) | server |
| Trove | `sleitnick/trove` (1.8.x) | shared |
| Promise | `evaera/promise` (4.0.x) | shared |
| Vide | `centau/vide` (0.4.x) | shared |
| Blink | a tool, not a package: `rokit add 1Axen/blink` (or `pesde add --dev 1axen/blink`) | - |

## pesde

```sh
pesde init                                  # target: roblox, scripts package: pesde/scripts_rojo
pesde add wally#sleitnick/trove             # a Wally package
pesde add wally#lm-loleris/profilestore
pesde install                               # after every add, and after a fresh clone
```

- Packages land in `roblox_packages/`; the Rojo project maps that folder (the scripts package writes it). Check
  `default.project.json` after `pesde init`: where `roblox_packages` lands is where you require from.
- A module's name in `roblox_packages/` is its alias in `pesde.toml` (`[dependencies]`): look in the folder after
  installing, then `require(ReplicatedStorage.roblox_packages.trove)` (or wherever the project puts it).
- Server-only code (ProfileStore) is required from server scripts only.

## Wally

```toml
# wally.toml
[dependencies]
Trove = "sleitnick/trove@1.8.0"
Promise = "evaera/promise@4.0.0"

[server-dependencies]
ProfileStore = "lm-loleris/profilestore@1.0.3"
```

```sh
wally install        # Packages/ (shared) and ServerPackages/ (server)
```

Map `Packages` into `ReplicatedStorage` and `ServerPackages` into `ServerScriptService` (or `ServerStorage`) in
`default.project.json`, then `require(ReplicatedStorage.Packages.Trove)`.

## Types

luau-lsp needs the packages' types: after installing, `code_check` should not report "unknown require". If it does,
the sourcemap does not see the folder: map it in `default.project.json`.

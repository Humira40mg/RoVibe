# The game map

Before an agent changes a game, it should know what is already there: which script requires which module, which
RemoteEvents exist and whether the server checks them, which data is saved, which tags the code expects on the map.
RoVibe builds that map for each game from three things it can read without Studio and without AI: the Rojo
project (`default.project.json`), the Luau code (parsed with [`full_moon`](https://github.com/Kampfkarren/full-moon))
and the world file (`world.rbxl`, with rbx-dom).

## What it holds

- **Scripts**: every Script, LocalScript and ModuleScript, where it lives in the place
  (`ServerScriptService.Server.Shop`), its file, and what it requires. `require(script.Parent.Util)`,
  `require(ReplicatedStorage.Shared.Util)` and `require(ReplicatedStorage:WaitForChild("Shared"):WaitForChild("Util"))`
  all lead to the real file, through local names (`local ReplicatedStorage = game:GetService(...)`).
- **Remotes**: each RemoteEvent, RemoteFunction and UnreliableRemoteEvent: where it is declared (project, world),
  who fires it from the client and from the server, who listens, and, on the server, whether the handler checks the
  values the client sends (`typeof`, `assert`, a range…).
- **Saved data**: DataStore, OrderedDataStore and MemoryStore names, and where the code opens them.
- **Tags and attributes**: those the code reads or sets (`CollectionService:GetTagged`, `:HasTag`, `:AddTag`,
  `:GetAttribute`, `:SetAttribute`…) and how many objects of the project and the world carry them.
- **Problems**:
  - a remote fired by the client that nothing on the server hears (or the reverse);
  - a server handler that uses the client's values without a visible check: the first hole of AI-made games;
  - a remote used by the code but declared nowhere (unless code creates remotes);
  - a tag or an attribute read by the code but carried by no object and set by no code;
  - a `require` of something that is not in the project;
  - a file that cannot be parsed.

Paths the code builds at run time (`remotes[name]`, a module found in a loop) cannot be followed: the map shows
them as written.

## Where agents see it

Every agent gets the map's summary (one page: entry points, most used modules, remotes, saved data, the problems)
at the start of each session, after the game's context documents. The `game_map` tool gives the details:

```json
{ "name": "game_map", "arguments": { "section": "remotes", "filter": "Buy" } }
```

The map is kept in RoVibe's state folder (`gamemap/<game>.json`) and rebuilt when a script, a project file or the
world changes. It takes a few milliseconds for the code; reading the world takes longer (files above 150 MB are left
out).

```sh
rovibe map --game boat-race                       # the summary
rovibe map --game boat-race --section problems
rovibe map --game boat-race --section remotes --filter Buy
rovibe map --game boat-race --json
```

## The world check (`place_lint`)

`rovibe map lint --game boat-race` (or the `place_lint` tool) reads the world file and lists what often goes
wrong, errors first:

- LocalScripts where they never run (Workspace outside a character, server services) and legacy Scripts in
  ReplicatedStorage, StarterGui…;
- unanchored parts with no weld or constraint, outside characters, tools and storage: they fall or drift at the
  start;
- scripts that live only in the world file, not in the code folder;
- MeshParts, Decals, Textures and Sounds with no asset;
- parts larger than 2048 studs, more than 40 shadow-casting lights, streaming off with more than 10 000 parts.

It reads the saved world, not what Studio has open, so it needs no lock.

## The Roblox API (`roblox_api`)

`rovibe api Humanoid.MoveTo` (or the `roblox_api` tool) answers from Roblox's API dump, downloaded once into
RoVibe's data folder from the [Roblox Client Tracker](https://github.com/MaximumADHD/Roblox-Client-Tracker) and
refreshed weekly: the class and its superclasses, members with their parameters and types, deprecated members and
what replaces them, plugin-only members, enum items, and close names when a name does not exist. Agents are told
to use it instead of inventing an API. `rovibe api --refresh <query>` downloads it again.

# Blink: remotes described once, typed and checked

By 1Axen, MIT (docs: https://1axen.github.io/blink). A `.blink` file describes every remote; `blink` writes the
networking modules for the server and the client. Values are packed into buffers (less bandwidth) and what a
client sends is **checked against the types on the server** before your code sees it: a whole family of exploits
and type bugs disappears, and adding a remote is three lines instead of a RemoteEvent, two scripts and a check.

A game with hand-made remotes or another library (Zap, ByteNet, Red) keeps it unless the user asks to switch.

## The file

```text
-- network/remotes.blink
option ServerOutput = "../src/server/Network.luau"
option ClientOutput = "../src/client/Network.luau"

struct Hit {
    target: Instance(Player),
    damage: u8(0..100),
}

event Attack {
    From: Client,
    Type: Reliable,
    Call: SingleAsync,
    Data: Hit
}

event CoinsChanged {
    From: Server,
    Type: Reliable,
    Call: SingleAsync,
    Data: u32
}

function GetShop {
    Yield: Coroutine,
    Return: string[..50]
}
```

Then, in the folder of the file: `blink remotes` (or `blink remotes --watch` while working). Commit the generated
modules; never edit them by hand. `code_check` (build) reports a `.blink` file whose outputs are missing or older.

## Using it

```luau
-- server
local Net = require(ServerScriptService.Server.Network)
Net.Attack.On(function(player, hit)          -- hit is already a valid Hit
	-- still check game rules: is the target in range, is the cooldown over?
end)
Net.CoinsChanged.Fire(player, 120)          -- also FireAll, FireList, FireExcept
Net.GetShop.On(function(player) return { "Sword", "Shield" } end)

-- client
local Net = require(ReplicatedStorage.Client.Network) -- wherever ClientOutput lands in the place
Net.Attack.Fire({ target = other, damage = 10 })
Net.CoinsChanged.On(function(coins) coinsSource(coins) end)
local items = Net.GetShop.Invoke()
```

## Choices

- Types: `u8 u16 u32 i8 i16 i32 f16 f32 f64`, `boolean`, `string`, `buffer`, `vector`, `CFrame`, `Color3`,
  `Instance(Class)`, `T?` (optional), `T[]` / `T[..10]` (arrays), maps, sets, `enum`, `struct`. Bound every number,
  string and array from a client (`u8(0..100)`, `string(..32)`, `[..20]`).
- `Type: Unreliable` for frequent, losable data (positions, effects): at most 1000 bytes.
- `Call`: `SingleAsync` (one listener, may yield) by default; `ManyAsync` for several listeners; `SingleSync` /
  `ManySync` only where speed matters and nothing yields; `Polling` to read events in a loop (`for … in Net.X.Iter()`).
- Functions (`function`): `Yield: Coroutine`, or `Future` / `Promise` with `option PromiseLibrary = "…"`.
- Blink checks types and ranges, not game rules: distance, cooldowns, ownership and prices are still checked by the
  server code.

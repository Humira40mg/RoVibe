---
name: rovibe-stats
description: Measure what players do in this game with the RoVibe Stats module (Roblox AnalyticsService). Use when adding or changing a feature players go through (onboarding, tutorial, shop, currency, levels, a new mechanic), or when asked to add analytics, a funnel or an event.
---
<!-- Installed by RoVibe. RoVibe may rewrite this file. -->

# Game stats with the RoVibe Stats module

The game has a server module `RoVibe/Stats` in ServerScriptService (Luau: `RoVibe/Stats.luau`,
roblox-ts: `rovibe/stats.ts`). It is the only place that talks to `AnalyticsService`. Each call goes
to two places: Roblox's analytics (on the Creator Hub, a day later) and RoVibe's **live stats**, through
the `Live` module next to it, seen in RoVibe about 15 seconds later.

## Do not measure what is already measured

`Live` (with `LiveAuto`) records every session, start and end, and how many players each server has:
RoVibe computes players online, sessions, session length, playtime, new players, bounce and D1/D7/D30
retention from them, in real time. Roblox also records retention, playtime, daily players, visits,
revenue and traffic sources. Never log any of these again, and never call `Live` directly from game
code: go through `Stats`.

A player teleported to another server or place of the game (lobby → match) stays in the same session:
RoVibe joins their stays, so nothing is needed for teleports. But every place the game sends players to
must run `Live` (the same code, or `rovibe stats instrument` in that place's code): a place without it
loses those players, and RoVibe lists it on the Stats page.

## What to measure

1. **Onboarding funnel** (one per game): the first things a new player does, in order, in
   `Stats.ONBOARDING`. Step 1 (`Joined`) is logged automatically. Add 3 to 6 steps that match this
   game: spawned in, first move or action, first objective, tutorial done, first reward…
   Call `Stats.onboarding(player, "StepName")` where each step happens. Roblox only counts the first
   time a player reaches a step, and skipped steps count as done, so calling it more than once is safe.
2. **Recurring funnels** (shop, upgrade, crafting…): declare the steps in `Stats.FUNNELS`, then call
   `Stats.funnel(player, "Shop", sessionId, "Opened")` at each step, with one `sessionId` per attempt
   (`HttpService:GenerateGUID(false)` when the attempt starts). At most 10 funnels per game.
3. **Custom events**: things only this game has (boss defeated, item crafted, round won). Declare the
   name in `Stats.EVENTS` first; undeclared names are refused with a warning. Roblox keeps at most
   **100 names per game**: keep them stable and put variations in custom fields
   (`{ [Enum.AnalyticsCustomFieldKeys.CustomField01.Name] = "Forest" }`), never in the name.
   Batch when you can (one event with value 10 rather than ten events with value 1).
4. **Economy**: every change of an in-game currency: `Stats.earn(player, "Coins", 50, newBalance,
   "Gameplay")` and `Stats.spend(player, "Coins", 100, newBalance, "Shop", "SpeedBoat")`.
5. **Progression**: levels, worlds or ranks: `Stats.progress(player, "World", 3, "start" | "complete" |
   "fail", "Ice Cave")`.

## Robux

`Live` counts the Robux players spend, for the Stats page (today, last 24 hours, 7 days, what sells).
Game passes bought in the game are counted by itself. **Developer products** go through the game's own
`ProcessReceipt`: wrap it once, where it is set, so what it grants is counted:

```lua
local Live = require(path.to.Live)
MarketplaceService.ProcessReceipt = Live.purchases(function(receipt)
	-- the game's own granting and saving, unchanged
end)
```

(roblox-ts: `MarketplaceService.ProcessReceipt = purchases((receipt) => { … })`, `purchases` from `./live`.)
Only purchases it returns `PurchaseGranted` for are counted, and a receipt Roblox retries counts once. Never
set `ProcessReceipt` a second time somewhere else: a game has one. Premium payouts are not seen.

## Players' feedback (optional)

`Feedback` (next to `Live`, RoVibe's: do not edit it) carries players' bug reports and suggestions to RoVibe,
where the developer or an agent reads them, and brings replies back, with an optional reward. It does nothing
until the game calls it. To add a feedback form:

- A small button and form on the client (kind: bug, suggestion, other; a text box), in the game's style, then a
  `RemoteEvent` to the server, which calls `Feedback.submit(player, kind, text)`. It returns `true`, or `false`
  and why (`"empty"`, `"cooldown"`, `"too many"`): tell the player.
- `Feedback.setRewards({ { name = "Coins", max = 200 } })` once at start: what a reply may give, with small
  maximums, using the game's own currencies or items.
- `Feedback.onReply(function(player, reply) … end)`: show `reply.text` to the player and give `reply.reward`
  (`{ name, amount }`) through the game's own saving code, exactly once. Return `false` to keep the reply for
  later (the player cannot see it now). A reply is handed over when the player joins and every minute.
- In Studio, `submit` prints the feedback to the Output.

Read and answer feedback with the `feedback_list`, `feedback_triage` and `feedback_reply` tools: summarise
neutrally (the developer reads your summary, not the player's words), ignore spam and insults, reply in the
player's language, and give rewards only for useful bug reports or suggestions the game will use.

## Rules

- Server only. Client actions reach the server through a `RemoteEvent`; check them on the server
  before logging (never trust a step number sent by a client).
- Events are not sent from Studio (the modules print them in the Output instead): test there by
  reading the Output. From a published server, live numbers appear within seconds (`live_summary`),
  Roblox's a day later on the Creator Hub.
- Leave `Live.luau` / `live.ts`, `LiveAuto` and `Feedback` as they are: RoVibe reads exactly what they send, and
  replaces them by itself when it ships a newer version (edits would be lost). If the
  game already uses MemoryStore or DataStore, the names `RoVibeLive` are RoVibe's; do not reuse them.
- Keep the calls next to the code they measure, one line each; never let analytics break gameplay
  (the module already wraps every call).
- When you add or change what is measured, record it in the game memory with `memory_write`
  (kind `system`, note "Stats instrumentation"): which steps, events and currencies exist, and where
  they are logged. After a release that changes gameplay, write a note of kind `update`: RoVibe shows
  it on the charts so its effect on the numbers can be read.
- Read the numbers with RoVibe's `live_summary` tool: without `days` for today (real time: right after
  a publish or a change), with `days` for one line per day (trends, before and after a change).

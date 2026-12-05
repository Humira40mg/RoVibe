---
name: rovibe-stats
description: Measure what players do in this game with the RoVibe Stats module (Roblox AnalyticsService). Use when adding or changing a feature players go through (onboarding, tutorial, shop, currency, levels, a new mechanic), or when asked to add analytics, a funnel or an event.
---
<!-- Installed by RoVibe. RoVibe may rewrite this file. -->

# Game stats with the RoVibe Stats module

The game has a server module `RoVibe/Stats` in ServerScriptService (Luau: `RoVibe/Stats.luau`,
roblox-ts: `rovibe/stats.ts`). It is the only place that talks to `AnalyticsService`. RoVibe reads
the results every day through Roblox Open Cloud and shows them on its Stats page.

## Do not measure what Roblox already measures

Retention (D1/D7/D30), playtime, session length, daily players, visits, revenue, paying players and
where players come from are recorded by Roblox for every game. Never log them again.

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

## Rules

- Server only. Client actions reach the server through a `RemoteEvent`; check them on the server
  before logging (never trust a step number sent by a client).
- Events are not sent from Studio (the module prints them in the Output instead): test there by
  reading the Output, real numbers appear a day after a published session.
- Keep the calls next to the code they measure, one line each; never let analytics break gameplay
  (the module already wraps every call).
- When you add or change what is measured, record it in the game memory with `memory_write`
  (kind `system`, note "Stats instrumentation"): which steps, events and currencies exist, and where
  they are logged. After a release that changes gameplay, write a note of kind `update`: RoVibe shows
  it on the charts so its effect on the numbers can be read.
- Read the numbers with the `stats_summary` tool of RoVibe.

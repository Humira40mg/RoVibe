# Instrumenting a game

RoVibe measures sessions, players online, playtime, bounce and D1/D7/D30 retention of every game by itself, from
what the game's Live module records ([LIVE.md](LIVE.md)). What it cannot know is what happens *inside* your game:
how far new players get, which features they use, how the currency flows, where they get stuck. That is what the
game reports itself, through the RoVibe Stats module: each call goes to RoVibe's live stats (seconds later, on the
Stats page) and to Roblox's
[`AnalyticsService`](https://create.roblox.com/docs/reference/engine/classes/AnalyticsService) (a day later, on the
Creator Hub).

RoVibe adds the same small set of modules to every game and keeps its own ones up to date; the game's agents fill
in `Stats`. Players' feedback goes through the same set ([FEEDBACK.md](FEEDBACK.md)).

## What RoVibe adds

```bash
rovibe stats instrument --game my-game            # done automatically after `rovibe game import-place`
rovibe stats instrument --print --language luau   # just print the files, to add them by hand
```

| Language | Files (in the game's code folder) | Module |
|---|---|---|
| Luau (Rojo) | `<folder mapped to ServerScriptService>/RoVibe/Stats.luau`, `StatsAuto.server.luau`, `Live.luau`, `LiveAuto.server.luau`, `Feedback.luau` | `ServerScriptService.RoVibe.Stats` |
| roblox-ts | `src/server/rovibe/stats.ts`, `stats-auto.server.ts`, `live.ts`, `live-auto.server.ts`, `feedback.ts` | `ServerScriptService.TS.rovibe.stats` with the default mapping (`import { event } from "./rovibe/stats"`) |

- **`Stats`** is the only place that calls `AnalyticsService`. It declares the game's events and funnels in three
  tables (`EVENTS`, `ONBOARDING`, `FUNNELS`) and exposes one-line calls: `event`, `onboarding`, `funnel`, `earn`,
  `spend`, `progress`. Every call is wrapped (analytics never breaks gameplay), undeclared names are refused with a
  warning, and in Studio events are printed to the Output instead of being sent.
- **`Live`** and **`LiveAuto`** send RoVibe's live stats: every session and the players of each server, and a
  copy of every `Stats` call, seen in RoVibe within seconds ([LIVE.md](LIVE.md)). Games instrumented before live
  stats get these two files when `instrument` runs again; their older `Stats` file does not forward its events
  to `Live` (sessions, players online and retention work anyway): ask an agent to add the `live(...)` lines of
  the new template, or delete `Stats` first to get the new one (and re-declare its tables). `Live` and
  `LiveAuto` are RoVibe's: do not edit them. When RoVibe ships a newer `Live` (a higher `VERSION`), it replaces
  both in every game's code folder by itself; the game runs it from its next upload or publish ([STATS.md](STATS.md)).
- **`Feedback`** carries players' feedback to RoVibe and replies (with rewards) back to them, once the game's
  code calls it ([FEEDBACK.md](FEEDBACK.md)). RoVibe's too, kept up to date with `Live`.
- **`StatsAuto`** logs step 1 of the onboarding funnel (`Joined`) for every player: the funnel has a starting point
  from the first published session, before any agent has touched it.
- The **`rovibe-stats` skill** (`.claude/skills/rovibe-stats/SKILL.md`) tells agents what to measure and how.
- A memory note **`<game>/Stats instrumentation`** lists what is measured and where; agents keep it up to date.

`Stats` and `StatsAuto` are written once and never overwritten (agents edit `Stats`). `Live`, `LiveAuto` and
`Feedback` are RoVibe's: when RoVibe ships a newer `Live` (a higher `VERSION`, now 3), the window rewrites the three
in every game's code folder when it starts (`stats.update_live_module`), and adds `Feedback` to games that predate
it. Running `instrument` again does the same for one game, restores missing files and refreshes the skill. In the
window: Stats page › **Add Stats module** (**Stats module ✓** once it is there). The game runs a new module from its
next upload or publish; the page says while the published game still runs an older one.

| Live module | What changed |
|---|---|
| v1 | Sessions, players online, a copy of every `Stats` call |
| v2 | Players' feedback (`Feedback` next to it, started by `LiveAuto`); D30 needs no module change |
| v3 | Games with several servers or places: marks a player who arrived by teleport, and lists the game's places so RoVibe tells which ones lack the module ([LIVE.md](LIVE.md#lobbies-matches-and-other-places)) |

## What the agents set up

Each game is different, so the funnels and events are written by that game's agents, guided by the skill. You can
ask for it directly ("add the onboarding funnel", "measure the shop") or let them do it when they build a feature.

1. **Onboarding funnel**, one per game: the first 3 to 6 things a new player does, in order (spawned, first move,
   first objective, tutorial done, first reward…). Roblox only counts the first time a player reaches a step, and
   skipped steps count as done.
   ```lua
   Stats.ONBOARDING = { "Joined", "SpawnedIn", "FirstRace", "FirstUpgrade" }
   Stats.onboarding(player, "FirstRace")
   ```
2. **Recurring funnels** (shop, crafting, upgrade…), at most 10 per game, one session id per attempt:
   ```lua
   Stats.FUNNELS = { Shop = { "Opened", "ItemViewed", "Bought" } }
   local attempt = HttpService:GenerateGUID(false)
   Stats.funnel(player, "Shop", attempt, "Opened")
   ```
3. **Custom events**: what only this game has (boss defeated, round won). At most 100 distinct names per game, so
   names stay stable and variations go in custom fields.
   ```lua
   Stats.EVENTS = { "RoundWon" }
   Stats.event(player, "RoundWon", 1, { [Enum.AnalyticsCustomFieldKeys.CustomField01.Name] = "Forest" })
   ```
4. **Economy**: every change of an in-game currency, with the balance after it.
   ```lua
   Stats.earn(player, "Coins", 50, newBalance, "Gameplay")
   Stats.spend(player, "Coins", 100, newBalance, "Shop", "SpeedBoat")
   ```
5. **Progression**: levels, worlds, ranks: `Stats.progress(player, "World", 3, "complete", "Ice Cave")`.

Rules the skill gives them: server side only (client actions arrive through a `RemoteEvent` and are checked first),
nothing Roblox already measures, one line next to the code it measures, and a memory note for each change, with an
`update` note after a release so the chart shows it.

## Seeing the results

Events are only sent from published servers. The Stats page shows today's funnels, events and currencies within
seconds, and each one opens its chart over 24 hours to 90 days ([STATS.md](STATS.md)). Roblox's own view of these
events (Funnels, Game events, Economy) is on the Creator Hub, after the first day of play. In Studio, playtest and
read the `[RoVibe stats]` lines in the Output to check the calls. Agents read the results with `live_summary`
(today, or `days` for the last days).

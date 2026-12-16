# Live stats

Roblox computes its analytics once a day, so they are always a day late (they stay on the Creator Hub). **Live
stats** are RoVibe's own: each game's servers report what happens, and RoVibe computes the numbers itself, about
15 seconds behind the game. The Stats page shows them, with a chart over time for each ([STATS.md](STATS.md)).

| Number | How RoVibe computes it |
|---|---|
| Online now, peak today | Sum of the players of every server that reported in the last 75 s; the highest minute today |
| Players today, new players | Players with a session since local midnight; new = their first session RoVibe knows of is today |
| Sessions, session length | Sessions started today; average length of those that ended. A session goes on across the game's servers and places (below) |
| Playtime per player | Time played since midnight, divided by the players of the day |
| Bounce | Share of today's new players whose first session lasted less than 60 s, all servers together: a lobby left for a match is not a bounce |
| D1 so far, D1 | Yesterday's new players who played today; the last full day (the day before's, back yesterday) |
| D7 so far, D7 | New players of 7 days ago who played today; the last full day |
| D30 so far, D30 | New players of 30 days ago who played today; the last full day (needs 31 days of data) |
| Funnels | Today's onboarding steps (players) and other funnels (attempts), with the share of step 1 |
| Events, economy | Today's custom events (count, sum) and currencies (earned, spent) |
| Robux | Robux spent on game passes and developer products since midnight, over the last 24 hours and 7 days; buyers; what sells. "Earned" is an estimate: 70 % of it, the creator's share |

Retention needs no change in the game: RoVibe keeps every session and player (not pruned), so D30 is computed
from the same sessions as D1. What only Roblox sees (Home recommendations, impressions, play-through, traffic
sources, Premium payouts, the exact revenue) is on the Creator Hub.

Robux need module version 4. Game passes are counted by `LiveAuto` (`PromptGamePassPurchaseFinished`, price
from `GetProductInfo`). Developer products go through the game's own `ProcessReceipt`, which only the game can
set: wrap it with `Live.purchases(handler)` (the `rovibe-stats` skill tells agents how). The receipt's
`CurrencySpent` is recorded, once per `PurchaseId`, for purchases the handler granted.

## How it works

RoVibe runs on your computer, which Roblox servers cannot reach. So the game writes and RoVibe reads, through
Roblox's own storage, with an Open Cloud key. RoVibe does not need to stay open: you can leave it closed all day
and open it in the evening to see the whole day.

1. The **Live module** (`Live.luau` / `live.ts`, added with the Stats module, [INSTRUMENT.md](INSTRUMENT.md))
   records on every server each session start and end and the number of players, plus every `Stats` call
   (events, funnels, economy, progression), in batches of 10 s (60 s on an empty server).
2. **Always**: every minute, each server appends its batches to the data store `RoVibeLive`, in one entry per
   UTC hour and shard: `h-2026120814-s3-p0` (servers are spread over 8 shards, so an entry is written every few
   seconds at most; past 200 KB an entry moves on to the next part). This record keeps the whole day while
   RoVibe is closed.
3. **When RoVibe opens**, its first read takes every entry of that record: a day is a few dozen entries for a
   small game, read in seconds (up to 200 a round, the next round follows at once). Finished hours are deleted
   once read; the current hours are read again each minute (`live.record_seconds`).
4. **While RoVibe is open**, it reads the MemoryStore queue `RoVibeLive` every 5 s (`live.poll_seconds`) and
   writes the time of each read into the sorted map `RoVibeLive` (key `consumer`, kept two weeks). Servers check
   it every 20 s; while it is less than a minute old, they also send each batch at once to the queue, so the
   numbers are seconds old. Queue items expire after an hour: the record has them anyway.
5. Before RoVibe has read a game once, and after two weeks without RoVibe, the module records nothing.

Players' feedback travels the same way: `Feedback.submit` adds an event to the batch (`fb`), like the rewards a
reply may give (`fr`) and the receipt of a reply (`fd`). Replies go the other way, in the data store entry
`fb-<userId>` of `RoVibeLive`, which the player's server reads when they join and every minute while they play
([FEEDBACK.md](FEEDBACK.md)). The record only lists `h-…` entries, so replies are never read as stats nor deleted
with finished hours.

Batches carry the server id and a number: a batch read twice (from the queue and from the record) is stored
once. In Studio nothing is sent; batches are printed to the Output.

**Costs for the game**: one data store update per server a minute (the budget is 60 + 10 × players per minute
per server); while RoVibe is open, one MemoryStore write per server every 10 s and a sorted map read every 20 s
(the experience's MemoryStore budget is 1000 + 120 × players requests per minute). The record only holds the
hours RoVibe has not read yet. Once the game calls `Feedback.onReply`, each server also reads one small entry per
player online a minute (the read budget is 60 + 10 × players per minute per server). Nothing runs on the client.

**Player ids**: sessions are stored with the Roblox user id (that is how retention works), in RoVibe's database
on your computer only.

## Errors

From module version 5, each server also counts its script errors (`ScriptContext.Error`): the message, the script
and the first line of the trace, at most 40 kinds per server (the rest go under "other errors"), sent with the
batches. RoVibe adds them up per day; the `live_errors` MCP tool shows the most frequent ones with the file and line
in the code folder, so an agent can fix what players actually hit. Errors on players' devices are not sent.

## Lobbies, matches and other places

Many games move players between servers: a lobby where they pick a mode, then a match server (a reserved
server, or another place of the game), then back. Each server only sees its own stay, so counted alone, every
20 s lobby stay would be a short session and a new player's lobby stay a bounce. RoVibe joins the stays of a
player into one session: a stay that starts before the previous one ended, or at most 60 s after it, continues
it (5 min when the module saw the player arrive by teleport, `GetJoinData().SourcePlaceId`, Live 3). So
sessions, session length, playtime and bounce count the whole visit. A session counts as over (for its length
and the bounce) once it ended 60 s ago, as a teleport could still continue it. This applies to the days already
recorded too, since RoVibe joins the stays when it computes the numbers.

Every place players are sent to must run the Live module: a place without it does not report, so a player sent
there looks like they quit after the lobby. Since Live 3, servers list the game's places
(`AssetService:GetGamePlacesAsync`); the Stats page (and the summaries agents read) names the places that never
sent live data. A place that is not used at all shows there too: it is only a reminder.

## The key

Live stats use the `live` key (else an older analytics key that has these permissions). Create it on
create.roblox.com › Open Cloud › API keys, from your own account, for your experiences, with:

- **memory-store**: `memory-store.queue:dequeue`, `memory-store.queue:discard`, `memory-store.sorted-map:write`
- **universe-datastores**: `universe-datastores.objects:list`, `universe-datastores.objects:read`,
  `universe-datastores.objects:delete`

To reply to players' feedback ([FEEDBACK.md](FEEDBACK.md)), also add `universe-datastores.objects:create` and
`universe-datastores.objects:update`.

Save it as `live` (menu › API keys…, or `rovibe stats key set live`).
A read refused for a missing permission is shown on the Stats page and by `rovibe live poll`.

## Commands

```bash
rovibe live poll                       # read every game once (queue and data store record)
rovibe live watch --game my-game       # read every 5 s and print the numbers (without the window open)
rovibe live show --game my-game        # today's numbers (--json for all of them)
rovibe live online --game my-game --minutes 120 --step 5
rovibe live chart --game my-game --metric d30 --range 90d   # one number over time, as the page charts it
```

Agents read the same text with the `live_summary` MCP tool (allowed without a prompt), which reads the queue
first when nobody did in the last 30 s.

## Configuration

```toml
[live]
enabled = true          # the window reads the games while it is open
poll_seconds = 5        # between two reads of the queue
record_seconds = 60     # between two reads of the data store record (the first one, at start, catches up the day)
keep_days = 180         # minute counts and events kept; sessions and players are always kept
```

## Limits

- Days are your computer's local days.
- When RoVibe was closed, "Online now" says nothing about the day: the Stats page then shows when the newest
  data arrived; players online come back within 20 s of opening.
- Live data starts the day the Live module is published and RoVibe first reads it: for the first week,
  players who played before count as new on their first session after it, so D1/D7 and new players settle
  after a week, D30 after a month.
- A server that stops without saying (a crash) closes its open sessions at its last batch.
- The module's `VERSION` (3 since lobbies and matches) is in every batch: the Stats page says when the published game runs an older Live
  module than its code folder holds (RoVibe updates the code folder by itself, [STATS.md](STATS.md)).
- The game's servers may run an older version for a while after a publish: until they restart (Creator
  Dashboard › Shut down servers, or migrate to the latest update), those servers do not send live data.

# Game stats

RoVibe keeps your own history of each game's Roblox analytics and shows it on the **Stats** page (Ctrl+4):
daily players, Home bounce and play-through, D1/D7/D30 retention, playtime, session length, revenue, traffic
sources, and the game's own events, economy and funnels. Days are annotated with what happened (a publish, an
update, an ad campaign, a new thumbnail) so the effect of a change can be read on the chart.

The numbers come from the [Open Cloud Analytics Query API](https://create.roblox.com/docs/cloud/guides/analytics),
read-only, and arrive a day late. Above them, the **Live** section shows RoVibe's own real-time numbers (players
online, sessions, new players, bounce, D1/D7, today's funnels), computed from what the game sends: see
[LIVE.md](LIVE.md).

## 1. An API key

On [create.roblox.com](https://create.roblox.com) › **Open Cloud** › **API keys** › **Create API key**:

- Create it from your **own account**, even when the experiences belong to a group you are in: group keys do not
  offer analytics.
- **Access permissions**: add the **universe-analytics** API system, select the experiences RoVibe may read, and
  tick the **read** operation (`universe.analytics:read`). A key saved without a system has no permission at all:
  RoVibe asks Roblox what the key allows and says so when a fetch is refused.
- **Security**: restrict the key to your IP if you like; give it an expiration date if your policy wants one.

Then give it to RoVibe, either in the window (menu › **API keys…**, or **Add the key…** on the Stats page) or on the
command line:

```bash
rovibe stats key set            # paste the key; it is read from stdin and not echoed
rovibe stats key show           # where it is kept, masked (abcd…wxyz)
rovibe stats key rm
```

The key is stored in the desktop keyring (Secret Service, through `secret-tool`) when there is one, otherwise in
`~/.local/share/rovibe/keys/analytics` with mode 600. It is never written to the config, the database, the
journal or a log. `ROVIBE_KEY_ANALYTICS` in the environment overrides both (for scripts).

Each game also needs its **universe id** (the experience id, not the place id):

```bash
rovibe game edit my-game --universe 1234567
```

## 2. Fetching

```bash
rovibe stats fetch --game my-game        # the last 35 days (config: stats.fetch_days)
rovibe stats fetch --all --days 365      # every game with a universe id, a year of history
rovibe stats fetch --game my-game --only dau,d1,d7
rovibe stats timer install               # fetch every day (systemd user timer, catches up after sleep)
rovibe stats timer status
```

Each fetch re-reads the last days, because Roblox revises recent values: points marked `Projected` (estimates,
drawn as hollow dots) become final a few days later, and `NotStatisticallySignificant` points (too few players,
grey dots) stay as they are. Values are stored per day in the database, so the history keeps growing even past
what Roblox shows in the Creator Hub. Roblox keeps up to four years; `--days` can go that far once.

A series that fails (a metric Roblox does not have for this game yet, a quota) is reported and the others are
kept. A rejected key stops the fetch with a message about the permission. When Roblox answers that a query asked
for too many points, RoVibe splits the period in two and retries.

The window fetches by itself when it starts and the last fetch is older than `stats.auto_fetch_hours` (24 by
default, `0` to turn it off), and **Fetch now** fetches every game.

## 3. Reading

```bash
rovibe stats show --game my-game          # latest values, 7- and 28-day averages and their change
rovibe stats series --game my-game --metric d1 --days 90
rovibe stats summary --game my-game       # the text agents get from the stats_summary tool
rovibe stats metrics                      # the series RoVibe keeps and their Roblox names
```

| Key | Roblox metric | Shown as |
|---|---|---|
| `dau` | `DailyActiveUsers` | Daily players |
| `visits` | `Visits` | Visits |
| `bounce` | `RFYDuration0To60` | Home bounce: share of players from the Home recommendations who left within 60 s |
| `ptr` | `RFYPlayThroughRate` | Home play-through: share of Home impressions that became a play |
| `d1`, `d7`, `d30` | `ForwardD1Retention`… | Share of that day's new players who came back 1, 7, 30 days later |
| `playtime` | `AveragePlayTimeMinutesPerDAU` | Playtime per player (minutes a day) |
| `session` | `AverageSessionLengthMinutes` | Session length |
| `revenue`, `payers` | `DailyRevenue`, `PayingUsers` | Robux earned, paying players |
| `sources` | `DailyActiveUsers` by `AcquisitionSource` | Traffic sources |
| `events`, `event-values` | `CustomEventCount`, `CustomEventSumValue` by `CustomEventName` | The game's own events |
| `economy` | `EconomyTransactionAmount` by `FlowType`, `CurrencyType` | Currency earned and spent |
| `funnels` | `FunnelStepCompletionRate` by `FunnelName`, `FunnelStep` | Funnels, over the last 28 days |

The last four only have data once the game sends events: see [INSTRUMENT.md](INSTRUMENT.md). Roblox only accepts
event names, currencies and funnel names as filters, not as breakdowns: RoVibe first lists them
(`dimension-values`, the 25 biggest), then queries each one.

On the **Stats** page: pick a game (the sidebar selection follows) or **All games** to compare them side by side;
pick the period (28 days, 90 days, a year). Tiles show the 7-day average and its change against the 7 and 28 days
before (green when it is better, red when it is worse: a higher bounce is worse). Click a tile to chart it; hover
the chart for each day's value.

## 4. Annotations

```bash
rovibe stats annotate --game my-game --kind update --text "Update 1.2: new boats"            # today
rovibe stats annotate --game my-game --day 2026-11-14 --kind ad_campaign --text "Sponsored ads"
rovibe stats annotations --game my-game --days 90
rovibe stats unannotate 3
```

Kinds: `publish`, `update`, `ad_campaign`, `thumbnail`, `other`. `--note` links the annotation to a game memory
note. Memory notes of kind `update` ([MEMORY.md](MEMORY.md)) appear on the charts too, on their `updated` day, so an
agent that records a release in memory annotates the chart at the same time.

## 5. Agents

Agents read the numbers with the `stats_summary` MCP tool (about ten lines of text, allowed without a prompt; today's
live numbers with `live_summary`) and
add the game's own measurements with the RoVibe Stats module: [INSTRUMENT.md](INSTRUMENT.md).

## Configuration

```toml
[stats]
fetch_days = 35             # days re-fetched each time
auto_fetch_hours = 24       # the window fetches on start when older; 0 = never
instrument_on_import = true # add the Stats module after `game import-place`
```

## Limits

- Roblox computes analytics once a day: yesterday's values appear during the day, as estimates.
- Rates come as fractions (0.057 for 5.7 %), checked on real data; Roblox does not document it, so RoVibe still
  treats a series whose values all stay within 0–1 as fractions.
- A user-owned key works for experiences of a group where you have a role; group-owned keys do not offer the
  analytics permission (December 2026).
- Data store reading is not used for these numbers: everything above comes from Roblox's own analytics. Live
  stats only read (and delete) the entries of the `RoVibeLive` data store the Live module writes.

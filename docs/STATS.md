# Game stats

The **Stats** page (Game group, Ctrl+2) shows each game's **live numbers**, computed by RoVibe from what the game's Live module
records ([LIVE.md](LIVE.md)): players online, players and new players, sessions, playtime per player, session
length, bounce, D1/D7/D30 retention, the funnels, the game's own events and its currencies. Roblox's own analytics
(Home impressions, traffic sources, revenue…) are on the Creator Hub (create.roblox.com › the experience ›
Analytics): RoVibe no longer copies them.

## The page

- **A game** (the sidebar selection follows): its Live section, **Today** or **7 days**.
  - Tiles: players online, players, playtime per player, session length, bounce, D1, D7 and D30. The per-player
    numbers are coloured by how they compare with other Roblox games for Roblox's recommendations (hover a tile
    for the basis).
  - Players online (the last hour, or each hour of the last 7 days), one row per day (7 days), the **funnels**
    (one card each: a bar per step narrowing like a funnel, the share of step 1, the loss from the step before,
    and the biggest loss marked in red), the **events** (count, with a bar) and the **currencies** (earned,
    spent).
  - **Every number opens its chart**: the tiles, the players-online line, the day table's column headers, each
    funnel, each event, earned and spent. The chart shows **24 h** (hour by hour; players online every 15 min),
    **7 days**, **30 days**, **90 days** or **All** (day by day; players online hour by hour over 7 days), with
    the stretch just before as a dashed line and the change against it, the « good » level for Roblox's
    recommendations (dotted green, for graded numbers), and the annotations (publishes, updates…). Hover a point
    for its value, its sample (returned / cohort, players, sessions), the value before and the annotations of
    that day.
  - Retention charts plot each day's new players at their first day: the D30 point of 1 December is the share of
    the players new that day who played again on 31 December, shown once 31 December is over.
- **All games**: every game side by side (online now, players today and over 7 days, playtime, session, bounce,
  D1, D7, D30); click a game to open it.
- **Ask an agent to analyse…** starts an agent that reads the live numbers (7 days and today) and the game's
  design documents, and proposes the improvements that should move Roblox's recommendations most. It changes
  nothing until you choose.

The same chart on the command line:

```bash
rovibe live chart --game my-game --metric d30 --range 90d
rovibe live chart --game my-game --metric event:BossDefeated --range 7d --json
```

Metrics: `online`, `players`, `new`, `sessions`, `playtime`, `session`, `bounce`, `d1`, `d7`, `d30`,
`event:<name>`, `earned:<currency>`, `spent:<currency>`, `funnel:<name>`. Ranges: `24h`, `7d`, `30d`, `90d`, `all`.

## The Stats module, kept up to date

The game measures itself through the RoVibe Stats module ([INSTRUMENT.md](INSTRUMENT.md)): `Stats` (the game's
events, funnels, economy, progression; agents fill its tables), and RoVibe's own `Live` / `LiveAuto` (sessions
and players online) and `Feedback` (players' feedback, [FEEDBACK.md](FEEDBACK.md)).

`Live` carries a `VERSION` (3 since lobbies and matches, [LIVE.md](LIVE.md#lobbies-matches-and-other-places)). When RoVibe ships a newer one, the window replaces `Live`,
`LiveAuto` and `Feedback` in **every game's code folder** when it starts (`stats.update_live_module`, on by
default) and says so. It also refreshes each game's `rovibe-stats` skill, the agents' guide to the module, whenever
RoVibe ships a new one. `Stats`, the agents' file, is never touched. The game runs the new module from its next upload or publish. The page tells when the
published game still runs an older module (its servers report their version) or when the code folder holds an
older one (with the setting off): **Stats module ✓** updates it.

```bash
rovibe stats instrument --game my-game   # add the module (missing files only), update Live, refresh the skill
rovibe stats update-module               # bring every game's Live (and the agents' skill) up to date
rovibe stats update-module --game my-game
```

## Annotations

```bash
rovibe stats annotate --game my-game --kind update --text "Update 1.2: new boats"            # today
rovibe stats annotate --game my-game --day 2026-11-14 --kind ad_campaign --text "Sponsored ads"
rovibe stats annotations --game my-game --days 90
rovibe stats unannotate 3
```

Kinds: `publish`, `update`, `ad_campaign`, `thumbnail`, `other`. `--note` links the annotation to a game memory
note. Memory notes of kind `update` ([MEMORY.md](MEMORY.md)) appear on the charts too, on their `updated` day, so an
agent that records a release in memory annotates the chart at the same time. **Annotate…** on the page adds one.

## Keys

The page needs the `live` key ([LIVE.md](LIVE.md#the-key)); menu › **API keys…**, or **Add the key…** on the page:

```bash
rovibe stats key set live       # paste the key; it is read from stdin and not echoed
rovibe stats key show           # which keys exist and where they are kept, masked (abcd…wxyz)
rovibe stats key rm live
```

Keys are stored in the desktop keyring (Secret Service) when there is one, otherwise in
`~/.local/share/rovibe/keys/<name>` with mode 600, never in the config, the database, the journal or a log.
`ROVIBE_KEY_LIVE` in the environment overrides both (for scripts). An older `analytics` key still works for live
stats when it has their permissions and no `live` key is set.

Earlier versions read Roblox's analytics through Open Cloud and could install a daily timer for it:
`rovibe stats timer status` shows whether it is still there, `rovibe stats timer remove` removes it. The numbers
they stored stay in the database, unused.

## Players' feedback

The page's **Feedback** view (next to **Numbers**) lists what players told the games, sorted and answered by you or
an agent, with optional rewards: [FEEDBACK.md](FEEDBACK.md).

## Agents

Agents read the numbers with the `live_summary` MCP tool (today, or `days` for one line per day; allowed without a
prompt) and add the game's own measurements with the RoVibe Stats module: [INSTRUMENT.md](INSTRUMENT.md).

## Configuration

```toml
[stats]
instrument_on_import = true # add the Stats module after `game import-place`
update_live_module = true   # replace an older Live module in every game's code folder when the window starts
feedback_agent_replies = "send" # or "draft" (FEEDBACK.md)
feedback_hide_text = true       # the Feedback view shows agents' summaries instead of players' words
```

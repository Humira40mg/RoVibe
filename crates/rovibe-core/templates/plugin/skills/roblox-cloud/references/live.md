# The live game: settings, tests, numbers, servers

## Configs: change a number without publishing

A game that reads its settings from Roblox's configs (`ConfigService` in Luau) can have them changed from here: prices
in coins, drop rates, a boss's health, "event on". Repository name: `InExperienceConfig`.

1. Read the current values (`CreatorConfigsPublicApi_GetConfigRepositoryFull`).
2. Write a **draft** (`CreatorConfigsPublicApi_UpdateDraft`), show old → new to the user.
3. Publish the draft (`CreatorConfigsPublicApi_PublishDraft`) after their yes. Running servers take it within minutes.
4. Something wrong: `CreatorConfigsPublicApi_ListRevisions`, then restore the one before.

If the game does not use configs yet, that is work in the code first: propose it, one or two settings, not all.

## A/B tests

`cloud_api_find group: "Experiments"`. An experiment gives a config another value to a part of the players and compares.
Worth it with many players only: ask `PublicExperimentation_CalculateExperimentMde` first, and tell the user in plain words
what the test can and cannot see. One change per test, decided in advance: what we measure, for how long, what we do if
it wins. Do not stop it early because it looks good.

## Numbers

- **RoVibe's own** (`live_summary`, `live_errors`) are in real time: start there.
- **Roblox's** come a day late, but know what RoVibe cannot: where players come from, how many saw the page and
  played, and how the game stands against similar ones. `cloud_api_find query: "analytics metrics"`: the query is
  followed to its result for you. Then the benchmarks (`query: "benchmark"`) say whether a number is good, and the
  insights what Roblox itself recommends.
- Give a number with its comparison ("D1 4 %, similar games 7 %"), never alone.

## Servers

- **Logs of real servers**: list the servers of the place, take a `jobId` that crashed or ran out of memory, read its
  logs with `Filter: "severity == 3"` for errors. Better than guessing at a bug nobody can repeat in Studio.
- **Restart after an update**: old servers keep the old version until they empty. `Restarts_ForecastRestart` says what it
  would do; `Cloud_RestartUniverseServers` does it. It throws people out of their game: only after a yes, prefer letting servers
  empty themselves first (`bleedOffServers`), never during an event or the busiest hours.

## Messages and bans

They exist (`cloud_api_find`), RoVibe's key does not ask for them, and they touch real people. A ban is always the user's
decision, with the player's name, the reason and the length in their own words.

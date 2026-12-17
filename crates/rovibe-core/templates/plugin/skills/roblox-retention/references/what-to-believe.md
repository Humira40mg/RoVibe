# What to believe: a common-sense check of this book's sources

The tips in this book come from creators' videos [S1][S2][S3]: one game designer relaying his own games and
what other developers told him. That is valuable field experience, not research. Before turning a tip into a
rule for a game, sort it with this page. Checked against Roblox's own pages [R1][R2] in December 2026.

## Confirmed by Roblox's documentation

- Home recommendations rank with four top signals: playthrough rate (PTR), first-play bounce rate, play days per
  user, playtime per user; second tier includes qualified play sessions, co-play days, spend days and Robux
  per user [R1].
- Only players who first came from the Recommended for You sort count, not ads, friends or search [R1].
- Playtime counts at most **60 minutes per user, per game, per day** [R1].
- A **28-day** window split into day 1, days 2-7 and days 8-28 replaced the 7-day view on 2026-06-15 [R2].
- Bounce rate is read in two bins: under 60 seconds and 61-180 seconds [R1].
- The similar-experiences benchmarks **do not affect** the ranking; they only help spot a weak signal [R1].
- Nuance: the sources say "qualified PTR was removed". Roblox's own words are that it was **split into finer
  signals** (play-through, session quality, spend) [R2]. Same practical effect: the "a visit counts after 3-5
  minutes" rule is out of date.

Not verified (check the Creator Hub before relying on them): a change in impression and click counting on
2026-10-12; the Creator Rewards rule (Robux per paying player who stays 10 minutes); a test that blends retention
with spending. Stock-market stories in the videos are irrelevant to design.

## Holds up (common sense and wide agreement)

- Fix the highest leaking step of the funnel first, and only that one until it moves.
- Test on a fresh account and a cheap phone; check lag before rewriting onboarding (it is cheap to check and
  easy to misread as a tutorial problem).
- One hypothesis per update, written before building, with the metric it should move; revert when it doesn't.
- After any monetization change, check playtime, D1 and session length, not only revenue.
- Give every action feedback; keep the next goal visibly close; replace automated actions with new ones; a new
  mechanic beats a bigger multiplier.
- Fill waiting instead of removing it; don't leave a player alone on a server built for a crowd.
- Exact return times, a streak that forgives one missed day, rewards that ripen on a timer.
- Patch bugs and exploits at once; ship updates on a predictable day; be where players talk.
- Social play and long-term goals make games last; don't hand out rare items so often they lose their value.

## Treat as hypotheses

- **Single-game numbers.** "D1 went from 7% to 11% and players ×4 after removing unused assets", "halving bounce
  brought more impressions": one game, no control group, often during weekends, events or ad campaigns. They show
  that a cause is possible, not how big the effect will be for this game. Success stories are told by survivors.
- **"40% D1 gives ~3× the players of 25%."** No model is given. Retention compounds, so the direction is right;
  the multiplier is not a number to plan with.
- **Benchmarks.** The same source calls 15% D1 too low and later advises aiming for 8% D7; another calls 25% D1
  low. Use them as a rough compass only. The better yardstick is the dashboard's percentile against similar
  games, in the same genre, on the Home cohort.
- **Timing rules** (first upgrade within 5 min, next goal within 15, a new mechanic every ~30 min, 4 hours of
  content at launch) come from simulators, tycoons and incrementals. Good starting points there; wrong for an
  obby, a horror story or a round-based game. Confirm with progression funnels and a stopwatch log. "4 hours at
  launch" is an opinion that clashes with "launch, then iterate daily": for a small team, a solid core loop and a
  planned endgame matter more than hours of content.
- **"A habit takes 60-70 days, games live 30-45."** This looks like a loose reading of a study on personal habits
  (a median of about 66 days to make a daily behaviour automatic, with a huge spread), not about games. Don't
  use it as an argument.
- **Why stats drop after a peak.** The sources give three contradictory explanations (network effects in
  reverse, a widening audience, the algorithm first finding the core audience). Regression to the mean explains
  much of it too. What to do is the same in every version: a strong update, not waiting.
- **Shop auto-open on the 3rd try, 3-5 times per session**: community opinion, stated as such.
- **Best day and hour to ship**: the sources contradict each other and have no data. Use the game's own
  concurrent-players chart by hour and weekday; keep the same day.
- **A/B test or ship-and-check?** Both camps exist. With few players a split test takes weeks to say anything;
  a next-day check is fast but confused by weekdays. Middle way for small games: compare with the same weekday the
  week before, and avoid shipping during an event or an ad campaign.

## Use with care (young audience)

Most players are children. Streaks, limited-time items, "don't lose your progress" prompts, rewards for staying
idle and sunk-cost displays work because they pressure people. Use them to give a reason, not to trap:

- Idle and AFK rewards past an hour a day add nothing to recommendations and can push kids to leave a device
  running or stay up. Prefer rewards that ripen and wait for the player.
- A streak that forgives a missed day, and limited items that come back in some form, are kinder and still work.
- Paid random rewards (rolls, eggs, crates bought with Robux) fall under Roblox's paid random items rules: odds
  must be shown, and some countries forbid them (in Luau, `PolicyService:GetPolicyInfoForPlayerAsync` returns
  `ArePaidRandomItemsRestricted` per player). Check the current policy before selling one.
- Never fake scarcity, timers or giveaways; always show real winners.

## How an agent should use this page

When advising from this book, say which kind of tip it is: confirmed by Roblox, widely agreed, or one creator's
experience. Prefer the game's own numbers over any figure here. When a tip from this book conflicts with what the
game's data shows, trust the data and note the conflict in the game's memory.

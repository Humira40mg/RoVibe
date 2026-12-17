# Diagnose and measure

How to find where a game loses its new players, then fix it one change at a time. Tips from [S1] unless
tagged. How much to trust each figure: [what-to-believe](what-to-believe.md).

## What Roblox measures (check the Creator Hub, definitions change)

- **Home recommendations** rank games on four top signals [R1]: **PTR** (of the players who saw the game on
  Home, how many joined: packaging, icon, thumbnail, title), **first-play bounce rate**, **play days per user**
  (retention) and **playtime per user**. Second tier: qualified play sessions, co-play days, spend days, Robux
  per user.
- **Only players who first came from Home recommendations count** [R1]. Always filter bounce, retention and
  playtime by source = Home recommendations, or you read the wrong number.
- **28-day window** since 2026-06-15, split into day 1, days 2-7, days 8-28 [R2]: see
  [coming-back](coming-back.md).
- **Playtime is capped at 60 minutes per player, per game, per day** [R1]: see [playtime](playtime.md).
- **First-play bounce rate**: share of those new Home players who left during their first session, in two bins:
  within 60 seconds, and between 61 and 180 seconds. Lower is better. Analytics → Acquisition → Home
  recommendations.
- The old "qualified PTR" (a visit counted after a few minutes) was split into finer signals on 2026-06-15 [R2]:
  the "a play counts after 3-5 minutes" belief is out of date.
- The "similar experiences" benchmarks don't feed the ranking [R1]; use them to find your weakest signal.
- Sources report that impression and click counting changed on 2026-10-12 [S1][S2] (not confirmed): compare
  percentages across that date carefully.
- Why it matters so much on Roblox: nothing was downloaded, leaving takes two taps, and creators estimate that
  more than half of new players never return on day 2. D1 depends mostly on the tutorial and the first minutes.

## The twelve reasons new players leave

In one creator's review of 102 games, about two thirds had a first-minute problem (overload, text, a broken
tutorial, pop-ups, or no visible goal); five had almost none. Check each:

1. **Broken promise**: the game is not what its icon and title show (a generic field behind a themed icon).
2. **Lag**: long join, low frame rate, a phone that heats up. No tutorial saves it.
3. **Pop-ups at the door**: offers, rewards, invites, dozens of UI elements on join.
4. **Walls of text**: paragraphs of tutorial, a talking avatar in a corner.
5. **Everything at once**: many systems and unexplained buttons in the first minutes.
6. **No reason**: the player doesn't know why they do anything.
7. **No goal**: the player doesn't know what they are working towards.
8. **A small thing a child reads as broken**: a weapon to re-equip after death, an item that silently goes to the
   backpack, a prompt that says press but needs a hold, a rule not shown in the UI.
9. **An impossible step**: buy something without the money, stand still while something happens.
10. **A long walk to the fun**: too much walking, a first run that is too long, a first upgrade far too expensive.
11. **A shock on join**: a jump scare or a deafening death in the first seconds.
12. **Beaten up right away**: veterans wreck newcomers in the lobby or the first match.

## Where it breaks

Look at the new players' first-session retention curve (Analytics → Engagement, or RoVibe's live stats) before
touching anything:

- Sharp drop in the first 60 s → performance first: loading, memory, draw calls, lag on low-end phones.
  Test on a cheap Android phone if possible; otherwise Ctrl+Shift+F2 in Studio (microprofiler) or `studio_perf`.
  A cutscene with high bounce is checked for lag too.
- Drop after a few minutes but not in the first → onboarding.
- Good first session but low D1 and playtime → the core loop ([playtime](playtime.md)).
- Good D1 but low D7 and playtime → progression and reasons to come back ([coming-back](coming-back.md)).

Example [S1]: a game whose onboarding was redone many times without effect was losing players in random 7-8%
steps; the cause was gigabytes of unused assets (skins, cosmetics, event content) lagging low-end phones.
Removing them raised D1 from 7% to 11% and the average player count about fourfold, with no new feature.

## Measuring

1. **First-session curve**: share of new players still in after 30 s, 1 min, 5 min. One creator's healthy game
   kept 96% / 93% / 68%; some games keep only 20-30%. A reference point, not a target.
2. **Onboarding funnel**: mark the tutorial steps yourself, split small ("opened the shop", "bought the bat",
   "closed the shop" are three steps). The first step is always "joined". The biggest drop is the next fix (one
   creator's biggest drop was "grabbed the first egg": nothing on screen pointed at it). In RoVibe: `Stats.ONBOARDING`
   and `Stats.onboarding(player, step)`, see the `rovibe-stats` skill.
3. **Slice by device and by traffic source**: console and phone problems hide in the average.
4. **Tutorial completion rate**: high is not proof, low is a signal (one game at 26% made the player stand
   still while digging: taking control away makes them impatient).
5. **Timer trick**: the curve drops at 2:30? Play the tutorial with a timer and see what happens at 2:30.

## The child test

Play as a 7-year-old on a tablet whose parent is calling them to dinner: any "now what?" means they leave. The
average player is estimated around 9, on a phone, and far less attentive than a designer.

1. A fresh account, a phone, sound off.
2. Play as the child. Each time you think "now what?", note the second.
3. Let a child who has never seen the game play it. Explain nothing, stay quiet, watch.
4. Look on YouTube for recent videos of the game recorded by young players (few views, today's date) and watch
   where they get stuck.
5. Funnel every tiny step: the biggest hole is where the child left.

Warning sign: the game only makes sense when you explain it to a friend in voice chat. The tutorial must do that
job. Also study other games' openings: record the first minutes of top games and keep a library of them.

For an agent: `studio_film` records the first seconds of a play test, `studio_ui_check` checks the screen for a
phone, `studio_perf` measures; for a child's view, describe each second of the film as the child would and list
every "now what?".

## Iterating

- One hypothesis, one change, then check the funnel a day later. Not better: roll back and try the next idea.
- Fix one metric at a time: until bounce improves, work only on bounce.
- One creator reports that halving bounce rate (15% → 7%) brought noticeably more Home impressions and grew the
  player count from ~2,500 to ~4,000.

## Audit for today (a checklist to run on a game)

1. Find the bounce rate (Acquisition → Home recommendations) and compare with similar games.
2. Find where the first-session curve drops: first minute → lag; a few minutes in → tutorial.
3. Join with a fresh account on a phone, start a stopwatch: at second 10, are you doing what the title says?
4. Count the pop-ups on join: zero is ideal, one is the maximum.
5. For each line of tutorial text: could a path, an arrow or the camera say it instead?
6. Finish the sentence "The player does this because…".
7. Mark every tiny onboarding step as a funnel step, filter by device.
8. Let a child play and stay quiet.
9. One hypothesis, one change; check the numbers a day later.

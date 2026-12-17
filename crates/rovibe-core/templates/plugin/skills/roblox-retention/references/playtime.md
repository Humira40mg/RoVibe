# Average playtime: why players quit at minute 10

What keeps a player in the game after the first minute, and how to find the minute they leave. Tips from [S3]
unless tagged. Read [what-to-believe](what-to-believe.md) before quoting a number from here as a target.

## What Roblox counts [R1]

- **Playtime per user** is minutes per player **per day**, not per visit. **Session length** is playtime
  divided by sessions. 40 minutes a day in 15-20 minute sessions means the player came back two or three times
  that day: that is good news, not a short session problem.
- For Home recommendations Roblox counts **at most 60 minutes per player, per game, per day**, and only for
  players who first came from the Recommended for You sort (not ads, friends, search). Five hours of AFK from one
  player still count as one hour. Consequence: more different players reaching an hour, on more different days,
  beats a few players staying until midnight.
- Playtime sits in the top tier of signals with PTR, first-play bounce rate and play days per user. "Qualified
  play sessions per user" is a second-tier signal that filters out accidental clicks.
- The "similar experiences" benchmark is for comparison only: Roblox says it does not feed the ranking.

## The loop gets boring

The core loop is what the player does over and over (mine → sell → buy → upgrade). Four ways it dies:

1. **Actions feel like nothing.** Every hit, pickup and purchase needs a sound, a particle, a small camera kick,
   a number popping. "Walk up and hold E" is not gameplay: a short tap-tap minigame is.
2. **The same thing on repeat.** A loop makes sense in a few minutes and wears out in about half an hour. The best
   reward is **a new mechanic to play with**, not a bigger multiplier: after ~30 min of planting, watering unlocks
   and the loop gains a layer. A rebirth that only multiplies cash by 1.5 changes nothing. Look for the next
   mechanic in the game's own theme, and add variety inside the loop (a new character, a new build, a different
   run, real opponents).
3. **The game plays itself.** Each automation removes an action. When you automate something, give a new action
   in its place, or the loop gets poorer every hour.
4. **Friction.** A "buy one" button with no "max", a long drive before the fun, menus that eat minutes: one is
   nothing, ten turn the game into a chore. Also the opposite: four jump scares in a row is noise, not fun.

Test: would you play it alone, joining at random? If it is only fun with friends in voice chat, the loop is
missing something. Play your own game for an hour straight and note the minute you get bored.

## The next goal is too far

- A goal pulls only if the player can see the finish (goal gradient). Show something they can get **within
  10-15 minutes**; when they have it, show the next one ~30 minutes away. A goal an hour away is already too far.
- **First upgrade affordable within the first 5 minutes** (some genres: within 90 seconds).
- Balancing trick: raise every price 15% and let the player buy a "+15% money" upgrade right away. The economy
  barely changes and the first purchase happens instantly.
- Teach only the core loop first; teach the rest as mini tutorials when it is needed (5-10 minutes in). Don't
  explain rebirth half an hour before the player reaches it.
- **The wall at minute 10**: one game's D1 was bad because the next zone and upgrades became too expensive
  around minute 10 and one upgrade was not understood. The creator missed it because he tested on his own
  account with everything unlocked. Removing the wall roughly doubled D1 from Home. Test on a fresh account.
- **Too fast is a bug too**: if players see all your content in the first hour, they leave. One copied
  "auto roll" let kids reach the endgame in three hours and broke the economy; it was removed.
- Write a spreadsheet: every goal of the first hour with its time in minutes. Any gap over 15 minutes is a task.
  Ask players who brag in Discord how long they have played, and nerf when they go too fast.

## Nothing to want

- **Curiosity is the main reason to keep playing.** Show that something exists, not what it looks like:
  "unlocks at level 10" signs, a "?" on wave 10, dark silhouettes in the index. Don't spoil every weapon in an
  opening cutscene.
- Show a rare prize early: a roll that shows a dragon on the first spin teaches what to grind for; a roll that only
  shows common silhouettes teaches nothing.
- Players fear a reset that wipes progress. Make the first reset feel like an unlock you can do now.
- **A reason**: a small story or purpose (mine rocks to free an animal, beat the villain) helps young players.
- **A gate that makes sense**: if the player suddenly can't continue, the limit must be a resource they
  understand (dig power, stamina) and the step back must have a point.
- **Show what they have put in** when they might leave: total time, collection, level, "silver, next gold".
  A building that is 30% done is hard to walk away from.
- Count the future rewards your game shows: zero → add signs; everything at once → hide half.

## Shop, pop-ups and empty servers

- Don't open the Robux shop every time a player can't afford something. Community advice (not a test): a "not
  enough money" message first, the shop opens by itself on the third try, at most 3-5 times per session.
- No offer in the middle of a round or a fight.
- **After every new paid product, check playtime, D1 and session length, not only Robux.**
- Multiplayer sessions last longer (rivalry, neighbours, catching up) but **empty servers kill them**: a game
  built for a crowd is no fun with two players, early leavers empty the server, and it spirals down. Fill with
  bots that real players replace, and size servers to the real player count.
- Being watched makes people grind longer: plots side by side, leaderboards, clans and leagues.
- Join on a weekday: are you almost alone on a game made for a crowd?

## AFK, events and timers (disputed, see below)

- Random rewards keep people waiting (a rare island or a storm at an unknown time); a visible countdown "next
  event in 10:00" in the HUD keeps them until it fires. Four reward rhythms exist: fixed timers (crops),
  random drops (mutations), daily rewards, random events. Strong games mix them.
- Rewards for idling (runes, offline growth, an index completed by events) raise playtime in genres where they
  fit. The creator who used them warns it may not work in yours.
- Watch how people actually play: if players idle and get robbed, a base lock (free, then a paid 24-hour one)
  can become a best seller.
- **Where creators disagree**: some add timed gifts at 2, 3, 4, 10, 30 and 60 minutes; others say only a fun
  game and a reason to play keep people, and prefer progression that feels rewarding. Common ground: AFK is a
  bonus on top of a good game, never a replacement; past 60 minutes a day it adds nothing to recommendations,
  and a game with AFK but no good updates still dies. Ask: can something happen in my game a minute from now?

## Waiting, rounds and death

- A player knocked out at 40 seconds who watches for three minutes leaves. First check that they leave **right
  after dying** (not a normal funnel drop). Then: shorter rounds (more hazards as players drop), fewer players
  per server, and something for the dead to do (play as a ghost who can help or hinder, a practice area, an obby
  in the lobby, a minigame while training).
- A free revive makes rounds longer: it can make the problem worse.
- Prefer modes where nobody is out (points for time holding the objective) and maps that shrink.
- Pause timers when the player steps away (a trade timer that runs out while they are away makes them quit).
- **Waiting isn't the enemy, empty waiting is.** A monster knocking on doors one by one is tension and release;
  speeding everything up removed that and made a copy worse. Die on purpose in your game and time the wait: what
  can you do meanwhile? Nothing = a task. Where the line is: A/B test it.

## What is a good playtime?

No genre benchmarks exist; only single data points: ~20 min was celebrated by small creators, ~40 min a day in a
front-page hit, hours in a survival game with a weekly wipe. Compare with similar games on the dashboard, e.g.
aim for above the 50th percentile on every signal and the 90th on playtime. When a game grows, PTR can rise
while D1 and playtime fall (new, less fitting audiences). Still: when the numbers are bad, look in the game first,
not in the algorithm.

Out of date: "a visit only counts after 3-5 minutes" (old qualified PTR, split into finer signals on 2026-06-15
[R2]); "more hours is always better" (60-minute cap); "the algorithm looks at day 30" (it is a 28-day window
with D1, D2-7, D8-28 chunks [R1]).

## Find the minute they leave

1. **The chart**: Analytics → Engagement → new users' first-session retention (still in after 30 s, 1 min,
   5 min…). One big game kept 95% / 87% / 65%; some keep only 20-30% at 5 minutes.
2. **Read the drop** (see [diagnose-and-measure](diagnose-and-measure.md)): first 60 s → lag; first minutes →
   onboarding; good first session but low playtime and D1 → core loop; good D1 but low D7 and playtime →
   progression. Lag is easily mistaken for bad onboarding.
3. **Three clues before a change**: what players ask for (Discord, feedback), what the genre leader does, what
   the numbers show (e.g. a steep drop at 2:30; play to 2:30 with a timer and see what happens). One clue is a
   guess, three is a case. Then write "if I add/remove/improve X, playtime goes up because Y".
4. **Stopwatch log**: fresh account, write what unlocks at each minute; have two or three paid testers grind a
   few hours and keep the same log. Add funnel steps for progression too (first upgrade bought, second…): in
   one game only 60% bought the first upgrade and 26% the key upgrade.
5. **One hypothesis, one update**; a day later check playtime, D1 and session length, not just Robux. No better:
   revert. A/B tests are cleaner but slow; some creators ship their best guess and check after 24 hours.

In RoVibe: progression funnels via the game's Stats module (`rovibe-stats` skill), live numbers with
`live_summary`; `studio_film` to watch the minute the curve drops.

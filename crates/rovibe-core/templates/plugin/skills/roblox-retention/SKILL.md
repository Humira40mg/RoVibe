---
name: roblox-retention
description: >
  Game design for player retention on Roblox: why new players leave, how to build a first minute that keeps
  them, what keeps them playing past minute 10 and coming back on day 1, 7 and 30, how to read bounce rate,
  playtime, D1/D7/D30 and funnels to find the hole, and which creator advice to trust. Use when designing or
  reviewing an onboarding, a tutorial, a first reward, pop-ups, progression pacing, daily rewards, events,
  updates or live ops; when bounce rate, D1, D7, playtime or "players leave" comes up; or when asked "why do
  players quit", "améliore la rétention", "les joueurs partent", "fais le tutoriel", "revois l'onboarding",
  "le taux de rebond est trop haut", "pourquoi ils ne reviennent pas", "le temps de jeu est trop bas",
  "prépare la mise à jour".
---

# Roblox retention

A growing book of what keeps players in a Roblox game. Each topic is a reference file; read only the ones the
task needs. Most advice comes from creators' experience, not from Roblox: treat numbers as reference points,
check them against this game's own stats, and change one thing at a time.
[what-to-believe](references/what-to-believe.md) sorts what Roblox confirms, what is widely agreed and what is
one creator's anecdote: read it before presenting a figure as a target.

## The one idea

Players are lost at every step of a funnel: seen on Home → clicked (PTR) → stayed past the first minutes
(bounce) → kept playing (playtime, counted up to 60 min a day) → came back tomorrow (D1) → days 2-7 → days
8-28. Roblox ranks Home on that funnel over 28 days, counting only players who came from Home. A step high in
the funnel caps everything below it: a player who leaves in 40 seconds never sees level 10. **Fix the highest leaking step first**, and only
that step until it improves.

Where they leave tells you what to fix:

| Drop | Most likely cause | Read |
|---|---|---|
| Sharp drop in the first 60 s | Performance: loading, lag, memory, a phone heating up | [diagnose-and-measure](references/diagnose-and-measure.md) |
| Drop between 1 and ~3 min | Onboarding: the player did not get what to do or why | [first-minute](references/first-minute.md) |
| Good first session, bad playtime or D1 | Core loop: no feedback, same loop for too long, next goal too far, a wall around minute 10 | [playtime](references/playtime.md) |
| Good D1, bad D7 | Not enough content, progression that doesn't pull, nothing to come back for | [coming-back](references/coming-back.md) |
| Good D7, bad D30, or a slow decline after a peak | No long-term goal, not social, reskin updates, broken economy | [coming-back](references/coming-back.md) |
| Few clicks from Home (low PTR) | Thumbnail, icon, title: the `roblox-thumbnail-design` skill if present | — |

## Rules that hold in every game

1. **Keep the title's promise in the first 10 seconds.** The player spawns in the world (no menu, no logo),
   facing the first goal, and does the verb the title and icon promised. A game that is not what its icon
   shows is clickbait, and bounce rate measures exactly that.
2. **First reward before second 30, and make the first time louder than normal** (a bigger effect, a
   discovery banner, a strong item early). People remember the peak.
3. **Build it, don't write it.** Kids skip text and many players don't read your language. Teach with the
   world: a path that only goes one way, a glowing object, the camera, a picture on a sign. Text, if any, goes
   in the middle of the screen next to the action.
4. **One mechanic, one button, one goal at a time.** Teach the core loop only (get the thing, turn it into
   money, work up to more things), let the player feel each step, then set them free. Everything else comes
   later, on a trigger, when the player needs it.
5. **Explain why, show where to.** Within 30 to 90 seconds the player must be able to finish the sentence
   "I do this because…" and see a next goal that looks close.
6. **Nothing asks before it gives.** No shop, no "join the group", no paid offer at the door. At most one
   pop-up on join (zero is better); daily rewards and offers after the tutorial, never mid-round.
7. **Make it work on a cheap phone, a console and with the sound off.** Most players are on phones; console
   players are often forgotten and play a lot.
8. **Keep the next goal close and the loop changing.** The first upgrade within minutes, the next goal visible
   and reachable soon, and a new mechanic (not a bigger multiplier) when the loop starts to repeat.
9. **Give a concrete reason and an exact time to come back** ("ready in 6 hours", not "come back soon").
10. **Measure every small step, test with a child's eyes on a fresh account, change one thing with one target
    metric, check playtime and retention (not only Robux) after it.**

## How to use this book in RoVibe

- **Designing** a game, a tutorial or a first area: write the first-minute timeline (five boxes, 0-5 s,
  5-10 s, 10-30 s, 30-45 s, 45-60 s: what the player does, what they get) in the mission folder before building,
  and quote the game's GDD (its context documents) for the promise and the core verb. An empty box is a task.
- **Reviewing** a game or answering "players leave": run the audit in
  [diagnose-and-measure](references/diagnose-and-measure.md) (stats first, filtered on Home recommendations,
  then a play test as the kid), then report the three biggest leaks with the fix for each. Don't rewrite a tutorial without evidence of where
  players drop.
- **Measuring**: add onboarding funnel steps through the game's RoVibe Stats module (`rovibe-stats` skill);
  read live numbers with `live_summary`. Roblox's own bounce rate and retention are on the Creator Hub.
- **Seeing**: `studio_film` films the first seconds of a play test, `studio_ui_check` finds buttons too small for
  a phone or hidden under the top bar, `studio_perf` measures frame time, memory and draw calls.
- **Planning an update**: write the one metric it must move and why (see
  [coming-back](references/coming-back.md), "Every update is an experiment"), list the first hour's goals with
  their minutes (see [playtime](references/playtime.md)), and say when the result will be readable.
- When a rule here conflicts with what the user or the GDD wants, say so once, with the reason, and follow the
  user.

## Topics

| Topic | File | Status |
|---|---|---|
| The first minute: spawn, core verb, first reward, teaching without text, one mechanic at a time, why and goal, cutscenes, arrows, UI and pop-ups, phones and consoles, first PvP match | [references/first-minute.md](references/first-minute.md) | written |
| Diagnose and measure: Roblox's discovery metrics, the 12 reasons players leave, where it breaks, funnels, the child test, iterating | [references/diagnose-and-measure.md](references/diagnose-and-measure.md) | written |
| Average playtime: what Roblox counts, the loop, goal distance, the wall at minute 10, curiosity, pop-ups, empty servers, AFK and events, waiting, finding the minute players leave | [references/playtime.md](references/playtime.md) | written |
| Coming back: D1, D7, D30, why games die, daily rewards, week and month goals, social, live ops, events, shipping, updates as experiments | [references/coming-back.md](references/coming-back.md) | written |
| What to believe: what Roblox confirms, what holds up, what is anecdote, care with a young audience | [references/what-to-believe.md](references/what-to-believe.md) | written |
| Monetization without hurting retention | — | to come |
| Multiplayer and social: friends, servers, first PvP in depth | — | to come |

## Adding tips to this book

This book is meant to grow. When the user brings a new source (video, article, post-mortem) or a lesson from
their own game:

1. Put the advice in the topic file it belongs to, or create `references/<topic>.md` and add it to the table
   above. Keep SKILL.md short: only rules that hold in every game go in "Rules that hold in every game".
2. Write each tip as an action an agent can take or check, in your own words. Never paste a transcript.
3. Mark where it comes from with a source tag, e.g. `[S1]`, and add the source to [SOURCES.md](SOURCES.md).
   A tip from the user's own game uses `[user]` and the date.
4. When sources disagree, keep both sides under "Where creators disagree" and say what would settle it (an A/B
   test, a funnel).
5. Numbers from one game are examples, not targets: write "one creator saw…", not "you will get…".

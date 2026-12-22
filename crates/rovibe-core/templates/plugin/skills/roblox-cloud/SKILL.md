---
name: roblox-cloud
description: >
  Act on the game's page on Roblox and its live servers with RoVibe's cloud_* tools (Open Cloud): thumbnails,
  icon, events, name and description, translations, update news, passes, products, badges, configs, A/B
  tests, analytics, server logs, restarts. Use when asked to change or look at anything players see on
  roblox.com ("change the thumbnails", "make an event", "crée un événement", "how is my page doing"), before
  any cloud_api_* call, and after an update when the page should follow. Not for publishing a place (only the
  user does it) or for code inside the game.
---

# The game on Roblox, from outside

Players choose a game on its page before they ever run its code. These tools change that page for real: there is
no draft for most of it, and players see a change within minutes.

## The four rules

1. **Look first.** `cloud_overview` gives the whole page in one call: texts, players, thumbnails, events, shop,
   badges, news, and `to_improve`. Never ask the user something it answers.
2. **Say it before you do it.** Show the image or the exact text, say what changes and who sees it, and wait for
   a yes. One yes covers what you showed, not more.
3. **Keep the old value.** Read what is there and write it in your answer or mission report, so it can be put back.
4. **Check after.** Read the page again. Roblox moderates texts and images: a text may come back as `####`, an
   image may stay "Reviewing" for some minutes. Say so instead of saying it is done.

Without the user's `agent-cloud` key nothing works: tell them to open the menu, *API keys…*, *Cloud actions for
agents*, *Create on Roblox*. A 403 names the missing permission: give it to the user, do not look for a way around.

## Which tool

| To | Use |
|---|---|
| See everything | `cloud_overview` |
| Thumbnails of the game's own page, icon | `cloud_thumbnails_list`, `cloud_thumbnail_add`, `cloud_thumbnails_set`, `cloud_icon_set` |
| Thumbnails of Roblox's Home page (tested by Roblox) | `cloud_home_thumbnails`, `cloud_home_thumbnails_set` |
| Events | `cloud_events_list`, `cloud_event_save`, `cloud_event_delete` |
| Run Luau on the place without Studio | `cloud_luau_run` |
| Anything else | `cloud_api_find`, then `cloud_api_read` or `cloud_api_change` |

`cloud_api_find` searches Roblox's own list of operations, always up to date. Two or three words are enough
(`query: "create badge"`). Then ask for the one you want in full (`operation: "…"`) and **read its parameters and
body before calling it**: never guess a field. The game's ids are filled in for you.

Refused whatever you try: publishing or restoring a place, opening or closing the game, players' saves, spending
Robux, secrets, money, other games. If the user wants one of these, tell them where it is on the Creator Hub.

## Recipes

Open the page you need, not all three:

- [references/page.md](references/page.md): thumbnails and how to test them, events, name and description,
  translations, update news, group announcement.
- [references/shop.md](references/shop.md): game passes, developer products, badges.
- [references/live.md](references/live.md): configs changed without publishing, A/B tests, Roblox's analytics and
  benchmarks, server logs, restarting servers after an update.

## After an update

When the user has published an update, the page is often a version behind. Propose, in one message, only what fits:
a thumbnail that shows the new thing, one line in the description, a news line, an event if it has a date. The user
picks; you do it.

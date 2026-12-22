# The page: images, events, texts

## Thumbnails

Two different places, two different tools:

- **The game's page**: up to 10 images, in order. The first one is what most people see. Give each an alt text.
- **Roblox's Home page**: 1 to 5 active images, 16:9, 1920×1080 at most, 3 MB at most. With 2 or more, Roblox tests
  them and shows each player the one that makes them play. This is the cheapest gain a game can have.

How to make a set worth testing:

1. Take real pictures of the game: `studio_views` or `screen_capture`, from a player's angle, with the interface
   hidden. A thumbnail that shows something the game does not have breaks Roblox's rules and brings players who leave.
2. One idea per image, readable at the size of a phone card: one subject, large, against a calm background; strong
   contrast; three or four words at most, or none.
3. Make the images **different from each other** (another subject, another moment, another mood). Five variants of one
   picture teach nothing.
4. Show them to the user, then `cloud_home_thumbnails_set` with `files`. The active ones stay unless you give `keep`.
5. Leave a test alone for a week or two. Changing the images every day restarts the learning. `new_test: true` starts
   the numbers from zero: use it after a big update.

An image Roblox marks as spam or rejected is no longer shown: replace it.

## Events

`cloud_event_save` makes the event **private** unless told otherwise. Do it in two steps: private first, show the
user, then `visibility: "public"` once they say yes.

- Times are RFC 3339 **with** the time zone (`2026-12-24T18:00:00+01:00`). Ask for the user's time zone when unsure,
  and repeat the time in words.
- `images`: 16:9 files or image ids. An event without one is hardly seen.
- Title: what happens, not "Update 12". The description says what players get and until when.
- Announce it a few days before: players can ask to be notified. Nothing in the game may be missing on the day: the
  code is published by the user **before** the start, and turned on by the clock.
- After it: `cloud_events_list` with `include_past`, and compare the players of that day with the week before
  (`live_summary`).

## Name and description

`cloud_api_find operation: "Cloud_UpdatePlace"`: `displayName` and `description` of the start place, with `updateMask`
naming the fields you send. The page takes them from there.

- Description: first two lines say what the player does; then what is new; then the controls or codes. No lists of
  keywords, no promises of free Robux.
- Change the **name** only when the user asks for it in so many words: players look for the old one.
- Social links, devices and private server price are on the game itself (`Cloud_UpdateUniverse`).

## Translations

1. `cloud_api_read` the supported languages of the game, and whether Roblox translates them on its own. Automatic
   translation already covers the common languages: write by hand only the languages that count for this game.
2. Name and description in several languages: `cloud_api_find query: "name description games update languages"`.
3. Keep the game's own words (names of places, items) as they are inside the game.

## Update news and group announcement

- **News**: one short line sent to those who follow the game. Check the text first with
  `GameUpdateNotifications_FilterGameUpdateText`, then `GameUpdateNotifications_PublishGameUpdateNotification`. The body is just
  the text (a JSON string). It cannot be taken back, and Roblox limits how often: keep it for real updates.
  `cloud_overview` shows how many people saw the last ones and played.
- **Group announcement** (games of a group): make a draft, show it, publish the draft. The key needs the group's own
  permission, which RoVibe's link does not ask for.

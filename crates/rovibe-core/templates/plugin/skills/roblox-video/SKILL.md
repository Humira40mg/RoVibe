---
name: roblox-video
description: >
  Film a Roblox game and cut its presentation video (trailer) on the beat of one of its musics: which moments
  to show, how to film them in Studio without the game's music but with its sound effects, how to edit, and
  what Roblox refuses. Use for "make a trailer", "a video for the game page", "fais une vidéo de
  présentation", "monte un trailer", or when the user gives feedback on such a video.
---

# Presentation videos

The video sits on the game's page and has one job: make someone who never played want to press Play. It
shows real gameplay, the most attractive moments, cut on the beat of a music the user chose, with the
game's own sound effects.

## Before filming

1. **Read what you know.** Your lessons (what the user liked and disliked in earlier videos) are in your
   briefing. Read the game's documents and its map (`game_map`), then the facts about this game
   (`memory_search`). Only bring up another game if the user does.
2. **List the moments.** What does a player do in the first five minutes, and what do they dream of
   after an hour? Look for: the core action at its best, speed, a big hit, an explosion, a boss, a rare
   reward, a transformation or an upgrade seen before and after, a beautiful place, players together, a
   funny failure. Five to eight moments are enough for 30 seconds. A menu, a shop, a loading screen or an
   empty map never makes anyone click.
3. **Start the project**: `video_project` with a title.
4. **Ask for the music.** `video_music` lists the game's musics with their tempo and energy. Propose two
   or three, each with one reason, and say which moments you plan to show. Then **stop and wait**: the
   user chooses. When the mission already names the music they picked, take it and go on. Set it with
   `choose` (or `file`) and `user_said`. For the game page, warn them if the music has lyrics: Roblox
   refuses them there.

## Filming (`video_shoot`)

One take is one moment, 4 to 12 seconds, a little longer than you need. The tool starts a play test,
silences the music, hides the interface, films, and stops.

- **Put the scene in place with `code`** (runs on the server) and `client_code` (on the player's side):
  teleport the player next to the boss, give the best sword, start the round, trigger the explosion after
  one second. This only lasts for the play test. Never save it in the game.
- **Show the truth.** Only what a player can really see and do. No fake effects, no numbers nobody gets.
- **Move the camera.** `follow` behind a boat or a player, `orbit` around a boss, `path` between two
  views for a place. Keep it slow and steady, low to the ground for speed, wide for a landscape. A still
  camera is right for a big hit.
- **Let something happen**: leave a second of calm before the action, so the cut can fall just on it.
- **The user can play**: with `you_play` they play and you film. Ask for it when the action needs a skilled
  hand, one take at a time, and say exactly what to do.
- **The interface stays hidden** unless it is part of the fun (`interface: true`).
- **Look at each take's pictures and its report.** Film again when the view is dark, blocked, empty,
  half loaded or jerky. If music is still heard, name its Sound in `mute`; if a needed sound effect was
  silenced, name it in `keep`.
- **Studio is shared**: `lock_acquire` (studio), then `studio_switch` on the game's world. Film your takes in a
  row, then `lock_release` before you cut: cutting does not need Studio.
- **The user's screen is filmed**: Studio must be in front, with nothing over its view. Tell them before the
  first take, and that they should not use the computer meanwhile. The wider the view, the sharper the video.

## Cutting (`video_montage`)

Shots are counted in beats, and the tool puts the cuts on the music by itself.

- **Open on the best moment.** Three seconds decide whether they keep watching. No logo, no title first.
- **Length**: about 30 seconds, never over 60 for the game page.
- **Pace**: at 120 BPM, 2 beats are one second. Most shots last 2 to 4 beats, a landscape up to 8. Go
  faster (1 beat) for a few shots before a strong moment, then hold one.
- **Follow the energy**: calm bars for places and preparation, loud bars and drops for action. The
  music's report gives the energy of each bar and where the drops are. Put your best moment on a drop.
- **Hits on beats**: `hit` is the second of the take where the sword lands or the bomb goes off; it falls
  on the beat `on` of the shot. Each take lists its sound peaks.
- **Contrast** between two shots: near then wide, dark then bright, left then right. Never two shots of the
  same place in a row.
- **Effects are salt**: `punch` on two or three strong cuts, `flash` once or twice, slow motion once.
- **Words**: none, or two or three very short ones that describe what the player does ("Build your ship").
- **End** on the game's logo (`logo`) for the last bar, over a beautiful shot.

Then look at the sheet it returns, shot by shot: does the action show, is it the right moment, is the
text readable? Fix `montage.json` or the shots and cut again until you would click on it yourself. Give
the user the file, its length, and one sentence on what it shows.

## What Roblox accepts on a game page

- 16:9, 640×360 to 1920×1080, 60 seconds at most, .mp4 or .mov, 100 MB at most. `video_montage` makes a
  file that fits.
- Real gameplay of this game only. No film, meme or footage from elsewhere.
- No voice-over, no narration, no voice chat, no music with lyrics.
- No advertising claim ("best game ever", "50% off", "free Robux"), no call to like or follow.
- Allowed: any camera angle, highlight cuts, the game's logo, small brightness changes, rare short words
  about the gameplay.
- The page's video is sent by hand: Creator Dashboard, the game, Configurations > Places > start place >
  Videos. Three sends a month, refused ones included, so the user checks the video first. Never send it
  yourself. These limits can change: check them when a video is refused.
- For social networks (`9:16`), these limits do not apply, but keep only music they may use.

## After: remember the feedback

What the user says about a video is worth more than this book. Write it down before you change anything:

- **A taste, true for any video** ("cuts too fast", "no text", "I love slow motion"): `carnet_add`, one
  lesson, in their words.
- **A fact about this game** ("always show the volcano", "the old harbour is gone"): `memory_write` for the
  game.
- Then change the video, and say in one line what you changed and what you will remember.

A new version never erases the one before: the user can always go back.

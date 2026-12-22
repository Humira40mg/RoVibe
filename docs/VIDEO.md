# Presentation videos

An employee, the **video editor**, films your games and cuts videos that show their best gameplay moments, on the
beat of a music you choose, with the game's own sound effects.

## Asking for a video

Right-click the video editor in the office > **New video…** (or their board, or *Mission…* in the list):

- the game, where the video goes (the Roblox game page in 16:9, vertical 9:16, square) and its length;
- what to show, or nothing: the editor picks the moments;
- the music: listen to the game's musics and pick one, pick another one of the library or a file of the computer, or
  let the editor propose two or three. In that case nothing is filmed before you choose.

Talk to them like to anyone on the team: "the cuts are too fast", "show the boss first". A new version never replaces
the one before. The same dialog lists the videos already made: watch, open the folder, move to the trash.

## What they remember

- What you like and dislike in videos goes to their lessons (`CARNET.md`, right-click > *What they learned*), and holds
  for every game.
- What only concerns one game goes to the memory of that game.
- A conversation belongs to one game. The chat has a game menu; once they worked for another game, the next message
  starts a fresh conversation instead of going on with the old one.

## How a take is filmed (`video_shoot`)

1. A play test starts in the open Studio session. Nothing is saved in the game.
2. In the player's client, a script silences the music: sounds that the library knows as this game's musics, sounds
   whose name, group or folder says music, and long looped sounds. The editor can add names (`mute`) or protect some
   (`keep`). The interface is hidden, unless asked for.
3. The view is covered for a moment with a coloured card. RoVibe finds that card on the screen: this gives the exact
   place of the view and the exact moment the scene starts.
4. The view is recorded with `ffmpeg` at 60 images per second, and the sound of Studio alone with `parec`: a music
   playing in another program is not recorded.
5. The scene runs: the editor's code makes the moment happen, and the camera follows a player or an object, turns around
   it, or goes along a path. With `you_play`, you play.

Studio must be visible, with nothing over its view: the user is told by a notification. The wider the view, the sharper
the video (1280 pixels at least).

## How it is cut (`video_montage`)

RoVibe finds the tempo, the beats, the bars and the energy of the music. Shots last a number of beats; the moment that
matters in a take (a hit, an explosion) can be put right on a beat. The video starts on the loudest stretch of the music
unless `start_bar` says otherwise. The music is brought to -16 LUFS, the sound effects under it at -20 LUFS, and the music
steps back a little when they are loud. The result is H.264, 1080p, 60 images per second.

## Files

`exports/videos/<title>/` in the game's folder: `project.json`, `takes/`, `montage.json` (the shots, to change by hand if
you like) and `renders/v1.mp4`, `v2.mp4`…, each with a picture of its shots.

## What it needs

- `ffmpeg` with x264, and `parec` and `pactl` (PulseAudio tools, which work with PipeWire).
- An X11 session: Wayland does not let a program film a part of the screen without asking each time.
- `wmctrl` (or `xdotool`), optional: it brings Studio to the front, from another virtual desktop too, and goes back to
  yours after the take.

## Roblox's rules for the game page

16:9, 60 seconds and 100 MB at most, real gameplay only, no voice-over, no music with lyrics, no advertising claim. Three
uploads a month, refused ones included. RoVibe does not upload the video: Creator Dashboard > the game > Configurations >
Places > start place > Videos.

# Voice

Two ways to talk to agents instead of typing, and a microphone in every text field of the window. Both type into the session you are looking at; neither sends a
prompt for you unless you ask Claude Code to. And employees can read their replies to you aloud (section 4).

## 1. Claude Code's `/voice` (recommended)

Agent sessions in RoVibe are Claude Code running in a local terminal, so Claude Code's own dictation works there
as in any terminal. In a session, run:

```
/voice          # toggle, hold mode by default: hold Space to talk, release to stop
/voice tap      # tap Space to start, tap again to send
/voice off
```

What to know (from the [Claude Code documentation](https://code.claude.com/docs/en/voice-dictation)):

- It needs a **claude.ai sign-in** (not an API key) and a local microphone. Audio is sent to Anthropic for
  transcription; it does not use your Claude messages or tokens.
- On Linux it records with a built-in module, falling back to `arecord` (alsa-utils) or `rec` (SoX). If neither
  works, `/voice` prints the package to install.
- **Language**: dictation follows Claude Code's `language` setting (English when empty). Set it with `/config`, for
  example to `french`. The same setting also makes Claude answer in that language.
- Hold mode detects a held key from key repeat; RoVibe's terminals send key repeat normally. If holding Space does
  nothing, use `/voice tap`, or bind `voice:pushToTalk` to a modifier combination such as `meta+k` in
  `~/.claude/keybindings.json`.
- It is a recent Claude Code feature: if `/voice` is unknown, update Claude Code.
- The setting persists: `{"voice": {"enabled": true, "mode": "tap"}}` in your Claude Code user settings.
  RoVibe never edits that file.

## 2. RoVibe push-to-talk with whisper.cpp (optional, local, off by default)

For dictation that never leaves your computer, RoVibe can record while you hold a key in the window, transcribe
with [whisper.cpp](https://github.com/ggml-org/whisper.cpp) on your machine, and type the text into the focused
terminal (without pressing Enter). It works for any terminal tab, agent session or shell.

### Setup

1. A recorder: `arecord` (alsa-utils), `pw-record` (PipeWire) or `rec` (SoX). The first one found is used.
2. whisper.cpp, built from source (the program is `build/bin/whisper-cli`), and a ggml model, for example:
   ```bash
   git clone https://github.com/ggml-org/whisper.cpp && cd whisper.cpp
   cmake -B build && cmake --build build -j --config Release   # add -DGGML_CUDA=1 for an NVIDIA GPU
   sh ./models/download-ggml-model.sh base                       # or small / medium for better French
   ```
   Multilingual models (without `.en`) are needed for languages other than English.
3. In `config.toml`:
   ```toml
   [voice]
   push_to_talk = true
   key = "<Ctrl>space"        # GTK accelerator; hold it to record
   whisper = "~/whisper.cpp/build/bin/whisper-cli"
   model = "~/whisper.cpp/models/ggml-base.bin"
   language = "fr"            # or "auto"
   recorder = ""              # empty: first of arecord, pw-record, rec
   hold_space = true          # hold Space in a text field to dictate (see below)
   microphone = ""            # empty: the system's default input; else a source of `pactl list short sources`
   ```
4. Check, then restart the window:
   ```bash
   rovibe voice check
   rovibe voice record --seconds 4 /tmp/test.wav && rovibe voice transcribe /tmp/test.wav
   ```

### Use

Hold the key: the status bar shows **● REC**. Release it: **transcribing…**, then the text appears in the
focused text field (a mission, a chat message, a name…) or, when no field has the focus, in the current terminal,
ready to edit or send. With neither, the text is copied to the clipboard. The recording is deleted after
transcription. When something is missing, the status bar shows *not ready* and its tooltip says what.

The key is captured by the window before the terminal, so pick one that you do not need in terminals
(`<Ctrl>space` sends nothing useful to most programs).

## 3. The microphone in text fields

Every field where you write prose can be dictated, like Claude Code's voice mode: **hold Space** in it and talk,
let go to write it. A short press still types a space; a long one takes that space back and records. Or press the
field's small microphone, talk, press it again. The microphone is in missions and tasks, the hiring form, what you
expect from an employee, the chat with an employee, a mission report's "send back" note, replies to players'
feedback, names and descriptions of games, assets and servers, notes on the stats curve, and the game design
interview. The words are written at the cursor. Fields that hold a command, a path, a key, an ID or a password
have none.

While the words are being transcribed, the microphone turns into a spinning wheel. You can hold Space again at
once: the next part records while the first is transcribed, and the texts arrive in the order you said them
(transcriptions run one after another). `[voice] hold_space = false` turns holding Space off (the microphones
stay).

It uses the same whisper.cpp setup as push-to-talk (steps 1 to 3 above), but `push_to_talk` may stay off: the
buttons only need a recorder, whisper.cpp and a model. Until they are there, the button says what is missing.

- One recording at a time: starting another field's recording ends the first one, whose words still go into
  its own field.
- Holding Space dictates only once a recorder, whisper.cpp and a model are found; until then Space types as usual.
- Closing a dialog while it records still writes the words into the field (or the clipboard if it is gone).

### In Studio

RoVibe's Studio plugin panel (*Ask your team*) has a **🎙 Dictate** button under the text box. RoVibe, not
Studio, records this computer's microphone (`POST /dictate/start`, then `/dictate/stop` on the local bridge,
which answers the text), so Studio needs no microphone permission. A recording nobody stops ends after five
minutes. Reinstall the plugin after updating RoVibe (`rovibe studio plugin install`): the panel says when a newer
one exists.

### Language

`[voice] language = "auto"` (the default) dictates in the window's language (*Settings › Language*): whisper
guesses the language of a short sentence badly. Set a language code (`fr`, `en`…) to dictate in another one.
The game design interview dictates in its own language.

## 4. Replies read aloud

Employees can answer out loud. In an employee's chat, the speaker button under a reply reads it; press it again
to stop. The speaker in the chat's header reads their new replies by themselves while the window is open: the
last reply of a turn, once they have finished, not each step on the way. Only one thing is read at a time; a
reply that comes while another is read waits for its turn. Closing the chat stops reading.

Code blocks, web addresses, file lists and Markdown marks are not read; a very long reply is read up to about
6,000 characters.

### The voice: Piper

The voice is [Piper](https://github.com/OHF-Voice/piper1-gpl): small, on the processor (no graphics card), no
internet once installed, and the same for everyone. The first time you press a speaker (or *Settings › Reading
aloud › Install*), RoVibe installs it in its data folder:

- `piper-tts` in a Python environment (`~/.local/share/rovibe/speech/piper`, about 200 MB; needs `python3`
  with `venv`, on Debian and Ubuntu the `python3-venv` package);
- the voice of the window's language (`speech/voices/`, about 60 MB) from
  [rhasspy/piper-voices](https://huggingface.co/rhasspy/piper-voices): `en_US-lessac-medium`,
  `fr_FR-siwis-medium`, `es_ES-davefx-medium`, `pt_BR-faber-medium` or `de_DE-thorsten-medium`.

Sound goes to the first player found: `pw-play` (PipeWire), `paplay`, `aplay` or `ffplay`. Piper sends it
sentence by sentence, so the first words come at once.

From the command line:

```bash
rovibe voice speech-setup                       # or --voice fr_FR-tom-medium for another voice
rovibe voice speech-check
rovibe voice say "Salut, c'est Lina. J'ai fini le bouton Rejouer."
```

### Settings

*Settings › Reading aloud* has the speed and whether replies are read by themselves. Everything is in
`config.toml`:

```toml
[speech]
engine = "auto"     # auto: Piper when its voice is there, else espeak-ng; or piper, espeak, command, off
voice = ""          # empty: the window's language; or a Piper voice name, or a .onnx file (with its .onnx.json)
speed = 1.0         # 1.25 reads a quarter faster
player = ""         # empty: the first of pw-play, paplay, aplay, ffplay
piper = ""          # empty: the one RoVibe installed, else piper-tts on the PATH
command = ""        # engine "command": a shell command that reads the text on stdin and speaks it
auto_read = false   # the chat's header speaker
```

Another voice: download it with `rovibe voice speech-setup --voice <name>` (names on
[the voices page](https://huggingface.co/rhasspy/piper-voices)) and set `voice` to it.

Any other speech program, a bigger local model for example, can read instead: set `engine = "command"` and a
`command` that reads the text on stdin and plays it. It gets `ROVIBE_SPEECH_LANG` (`fr`…) and
`ROVIBE_SPEECH_SPEED` in its environment, and is stopped (killed) when you press stop.

### The microphone, and "Nothing heard"

RoVibe records the system's default input unless you pick another one in *Settings › Dictation › Microphone*
(`[voice] microphone`, a PipeWire/PulseAudio source name; recorded with `pw-record --target` or `parecord`).

A recording whose loudest sound stays near zero is not sent to whisper: you get *Nothing heard: the recording
from « … » is almost silent*, naming the input. Either nothing was said, or the microphone is muted (a headset's
button or arm) or is not the one you speak into. (On silence, whisper would otherwise make up a subtitle credit
such as « Sous-titres réalisés par la communauté d'Amara.org »; those lines are dropped too.)

### A busy graphics card

A whisper.cpp built for the graphics card (CUDA, Vulkan…) aborts when the card's memory is full, for example
while an agent generates voices or music with a large model (`GGML_ASSERT(buffer) failed`). RoVibe then runs it
again on the processor (`-ng`): a few seconds slower, but the words still come. It stays on the processor for five
minutes, then tries the graphics card again.

## 5. Voxtral instead of whisper.cpp (optional)

whisper.cpp stays the default. [Voxtral](https://mistral.ai/news/voxtral) (Mistral's speech model, for example
Voxtral Mini 3B in GGUF) can transcribe instead, through llama.cpp's server (`llama-server`, built with audio
support). It keeps words of another language as they are (a French sentence with English game terms in it) and is
fast on a graphics card. Nothing else changes: same microphone buttons, Space, push-to-talk key and Studio panel.

```toml
[voice]
engine = "voxtral"

[voice.voxtral]
server = "~/llama.cpp/build/bin/llama-server"     # empty: llama-server on the PATH
model = "~/models/Voxtral-Mini-3B-2507-Q4_K_M.gguf"
mmproj = "~/models/mmproj-Voxtral-Mini-3B-2507-Q8_0.gguf"
url = "http://127.0.0.1:8765"                      # default
args = ["-ngl", "99", "-c", "8192"]                # default; --host and --port come from url
idle_minutes = 10                                  # default; 0: never stop it
start_timeout_secs = 120                           # default
```

- **Only when it is there.** Voxtral is used when a server answers at `url`, or when the server program and both
  model files are found. Otherwise dictation stays with whisper.cpp, without an error. If Voxtral fails (its
  server cannot load the model, often a full graphics card), that recording goes to whisper.cpp when it is set up.
- **One server for everyone.** Before each recording is transcribed, RoVibe asks `GET /health`. A server that
  answers is used as it is, even one another dictation program started; one still loading is waited for. RoVibe
  starts its own only when nothing listens there, and never two at once (a lock in RoVibe's state folder). The
  model starts loading as soon as you start recording.
- **It stops only its own.** After `idle_minutes` without dictation, and when the window closes, RoVibe stops the
  server it started, never one another program started. Another program may stop its own at any time: RoVibe asks
  again before each transcription and starts one if needed.
- **Transcription, not chat.** RoVibe calls `POST /completion` with Voxtral's transcription prompt
  (`[INST]<audio>[/INST]lang:fr[TRANSCRIBE]`, the audio marker read from `GET /props`, the language from
  [Language](#language)), not `/v1/audio/transcriptions`, where Voxtral answers like a chat assistant.
- **Nothing kept.** The server's output goes nowhere, and the dictated text is never written to a log.

`rovibe voice check` shows which engine is used and whether a server answers.

# Voice

Two ways to talk to agents instead of typing. Both type into the session you are looking at; neither sends a
prompt for you unless you ask Claude Code to.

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
   ```
4. Check, then restart the window:
   ```bash
   rovibe voice check
   rovibe voice record --seconds 4 /tmp/test.wav && rovibe voice transcribe /tmp/test.wav
   ```

### Use

Hold the key: the status bar shows **● REC**. Release it: **transcribing…**, then the text appears in the
focused terminal, ready to edit or send. With no terminal open, the text is copied to the clipboard. The recording
is deleted after transcription. When something is missing, the status bar shows *not ready* and its tooltip says
what.

The key is captured by the window before the terminal, so pick one that you do not need in terminals
(`<Ctrl>space` sends nothing useful to most programs).

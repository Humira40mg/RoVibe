# Game design interview

Not everyone who builds games is a game designer. The game design interview gets a complete game design document
out of you without writing one: RoVibe asks every question a game design document needs, an AI game designer
helps you answer them, points out what does not hold together, and writes the document into the game's
[context documents](ADD_GAME.md#context-documents), where its agents read it before they build.

You decide. The AI proposes, reviews and writes; an answer counts only once you confirmed it, and the document is
written only when every question has a confirmed answer.

## Where

- **Add a game › A new game**: *Build its game design document with the AI* (on by default) opens the interview
  once the game is created.
- Any game, any time: its menu in the sidebar (**⋯** or right-click) › **Game design document…**. Answers are
  saved as you type; close the window and come back later.

## How it goes

1. **Your idea.** Tell it freely, in as many words as you like, typed or dictated. Contradictions are fine.
2. **✨ Fill in everything from my idea.** The AI proposes an answer to every question that has none, from your
   idea (the vision first, then the other sections, a few at a time). Proposals are marked *Proposed by the AI*.
3. **Go through the sections** (vision, core loop, first session, controls, mechanics, progression, economy,
   monetization, multiplayer, world, story, art, sound, UI, retention, discovery on Roblox, technical, scope).
   For each question: keep, change or replace the answer, then **✓ Confirm**. A typed or dictated answer is yours
   and counts at once.
   - **💡 Ideas**: three complete options for one question, fitted to the rest of your game, the recommended one
     marked. *Choose this one* puts it in the field (you can still edit it).
   - **✨ Propose the missing answers**: the AI drafts the empty answers of the section.
   - **🔍 Review this section**: the AI flags answers that are too vague to build, incoherent (with the answer they
     contradict), risky (fun, retention, fairness, a solo developer's scope) or missing, and writes a better answer
     for each: *Use this proposal* or *Keep mine*. It also adds follow-up questions the fixed ones do not cover
     (marked *AI question*; the bin removes one you do not need) and keeps the game's glossary (one word per thing).
4. **Review and write the document.** *Review the whole design* looks for contradictions between sections
   (income against prices, pacing against content, server size against modes…). The list below shows what still
   needs a confirmed answer; click one to go there. *Write the game design document* then writes it.

The AI knows what Roblox rewards and warns about it: most players are young and on phones, the first fun action
must come within seconds, retention (D1, D7) and playtime drive recommendations, monetization must stay fair,
valuable state belongs on the server, content that runs out in two or three hours loses players.

## Dictation

Every answer has a microphone button: press it, talk, press it again; the text goes in at the cursor. The
push-to-talk key works too (hold it in any answer). Both use RoVibe's local whisper.cpp dictation: set it up once
as in [VOICE.md](VOICE.md#2-rovibe-push-to-talk-with-whispercpp-optional-local-off-by-default) (the microphone
buttons need the recorder, whisper.cpp and a model, not `push_to_talk = true`, which is only for the key).

## The document

`docs/GDD.md` in the game's folder (`GDD (2).md` if you already had a `GDD.md` that RoVibe did not write): a title,
contents, a one-page summary, one chapter per section with the specifications agents need (rules, numbers,
tables of items, prices, unlocks, currency sources and sinks…), and the glossary. Details the AI had to add are
marked *(AI proposal)*. The parts are written in parallel: a few minutes.

To change the design, change the answers and write it again: the previous version is kept in
`docs/.rovibe-gdd/history/`. The interview itself is `docs/.rovibe-gdd/interview.json` (hidden: agents get the
document, not the raw answers).

## The AI

Claude Code in print mode (`claude -p`): your Claude Code sign-in, no tools, no MCP servers, one call per request
with everything answered so far. Settings, all optional:

```toml
[gdd]
model = ""          # empty: Claude Code's default; e.g. "opus" for the strongest designer
language = "auto"   # en, fr, es, pt or de; auto: the window's language (Settings, [ui] language)
timeout_min = 10    # longest wait for one answer
```

## Command line

```bash
rovibe gdd questions                       # sections and question ids
rovibe gdd status my-game                  # confirmed answers per section, the document
rovibe gdd answer my-game core.loop "Collect → sell → upgrade"
rovibe gdd draft my-game economy           # AI drafts, waiting for confirmation
rovibe gdd review my-game all              # or a section id
rovibe gdd show my-game                    # the answers as the AI reads them
rovibe gdd write my-game                   # docs/GDD.md
```

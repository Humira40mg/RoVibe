# The team: employees and missions

The **Team** page (second tab) replaces the old list of one agent per task. You hire employees, give them
missions and read their reports. What an employee is made of (profile, playbook, memory, reports, archives) is in
[MEMORY.md](MEMORY.md#employees); this page is about how they work.

## Hiring

**Recruit…** asks for a name, the CLI their sessions run (Claude Code, Codex, OpenCode, Antigravity or one of your
profiles: [AGENT_CLIS.md](AGENT_CLIS.md)), an optional specialty (empty: they do everything), a few character
traits, and one sentence in your words about what you expect from them. They read that sentence at every session
and never change it. *Learns on their own* off means the lessons they want to add to their playbook wait for your
yes. Same thing on the command line: `rovibe team hire Lea --expect "…" --cli agy`. Rights (`--right studio`,
`assets`, `publish`, `cloud`) are described in [MEMORY.md](MEMORY.md#employees).

### Model and effort

A Claude Code employee works with a model and an effort (`effortLevel`), set once per session: changing either in
the middle of a conversation makes some models read the whole conversation again without the cache.

- **Automatic** (the default): RoVibe picks from the specialty. Anything that creates or judges the game (code,
  3D in Blender, maps, VFX, UI, design, tests, or no specialty) gets **Opus at high effort**. Well-scoped reading
  and answering gets **Sonnet**: stats and players' feedback at medium effort, music and sound prompts at high
  effort. Proofreading gets **Haiku**. When a specialty names both kinds ("stats and code"), the strong one wins.
- **Your choice**: *Model* and *Effort* in **Recruit…**, or **Change…** on the *Model* row of their profile, or
  `rovibe team work lea --model sonnet --effort high` (`auto` goes back to RoVibe's pick).
- **While they work**: *From their next session*, or *Now, in a new conversation* (`--now`): RoVibe archives
  the conversation, writes the mission's handover note from it, ends the session and starts a new one on the new
  model that goes on with the same mission from that note (a chat starts again as a new chat that can search the
  old one). The new model never reads the old conversation, which would cost it in full.

Other CLIs keep their own default model unless you give one. Agents started without an employee use `[agents]
model` and `[agents] effort`.

### Their look in the office

Each employee gets a look at random when hired: a top among ten (t-shirt, ringer, sailor stripes, polo, sun
t-shirt, hoodie, turtleneck, overalls, shirt and tie, cardigan), two colours among sixteen, a skin tone, a hair
colour and style, sometimes glasses, a beard, a headband… It is kept in `_equipe/<employee>/apparence.json`, so
they look the same every day (an employee hired before gets one the first time the office shows them). Their
interns wear the same colours. A shirt never melts into the wall behind it: when their colour is too close to
their office's wall (or to the break room and its sofa), the office draws the next colour of the list that
stands out (ΔE ≥ 35, `crates/rovibe-core/src/look.rs`). The shuffle button on the profile's **Look in the office**
row, or `rovibe team look lea --new`, gives them new clothes and hair.

### Cloning an employee

To hire someone who already knows the job, pick an employee in **Clone** in the recruit dialog (or press
**Clone…** in a profile; `rovibe team hire Noe --from lea --expect "…"`). The form fills in with how they work:
CLI, model, specialty, character, games and learning, all still editable. The new employee then starts with:

- the lessons of their playbook (not those still waiting for your yes), marked `from lea`;
- the lines of their memory index (`MEMORY.md`) and their `notes/`;
- the books taken back from them in the library.

What stays theirs: name, look, the sentence of what you expect (pre-filled, but yours to rewrite), reports,
missions and archived sessions. Rights to publish and to touch the cloud are never copied: give them again if
the clone needs them. `PROFIL.md` records `cloned_from`. From then on both learn on their own; nothing links them.

## Missions

A mission is one piece of work, in `_equipe/<employee>/missions/<date>-<slug>/MISSION.md`. Each one runs in a fresh
session, so a session never carries the noise of the previous task:

- **Mission…** (or `rovibe agent start --employee lea --game boat-race --task "…"`) writes the mission and starts a
  session on it. Its briefing puts the mission first, then who they are, their playbook and the game memory.
- **Talk** opens the employee's running session, or starts one with no mission that waits for what you say.
- **Continue** on an open mission starts a fresh session that goes on with it
  (`rovibe agent start --employee lea --game boat-race --mission <id>`).
- **✓** closes the mission (`rovibe team missions lea --set <id>=done`). The employee does not close it: they say
  in their last answer that it is done.

Each mission also says what must pass before the employee may say it is done: "Before saying it is done" in the
dialog, `--check types,lint,build,playtest` on the command line (default `[checks] default`). A Claude Code
employee cannot stop while its change has new errors or a proof is missing; what passed is written in
`VERIFICATION.md` next to the mission ([`CHECKS.md`](CHECKS.md)).

**Kind of mission** at the top of the dialog fills the mission for you: *New feature*, *Fix a bug*, *Interface*,
*Performance*, *Stop cheaters*, *Review* (check someone else's work without changing it) or *Free*. Each kind writes
a short template to complete (what, how a player meets it), a "Done when" line and the checks that fit: a bug fix
starts with a scenario that shows the bug, an interface is checked with `studio_ui_check` and screenshots, a
performance mission measures with `studio_perf` before and after, *Stop cheaters* runs `studio_fuzz_remotes`. A
kind never overwrites what you typed.

Each open mission shows what it cost so far: the time its sessions ran (start to last activity) and the tokens of
their answers, read from Claude Code's transcripts (cache reads count for a tenth). The **Today** page adds them up
per employee.

## A tester

Give an employee the specialty **Tester** (or QA, Testeur…) and they check the others' work instead of writing
features: their briefing lists the team's latest finished missions on their games, with or without a
`VERIFICATION.md`, and tells them to run `code_check`, play it with `studio_test` (writing a scenario when none
covers it), look with `studio_views`, try what a player would do wrong, and report each problem with the steps,
the file and line and who should fix it. Someone who checks their own work finds it good.

## The video editor

RoVibe comes with one: the first time the window opens after the update, **Charlie** joins the team of each
environment that has games (`rovibe team video-editor`; once, and not when someone already has the specialty
**Video editor**, Monteur vidéo…). They film your games and cut presentation videos on the beat of the music you
choose. A mission for them opens the **New video** dialog; what you say about a video goes to their lessons; and
their conversations stay with the game they are about. See [`VIDEO.md`](VIDEO.md).

## Reports

An employee's answers are read in the chat, once: they are not copied anywhere else. The pile on their desk holds one
**report per day of work**, which puts in order everything you did together that day: what is done, what you decided,
the problems, what is left, and what only you can do. A section with nothing in it is left out.

- A small model writes it from the day's conversations (`[memory] coffee_model`, Haiku by default; one call, no tool),
  in the window's language, as short as it can without losing a name, a price or a file.
- It comes when you **Resolve** a conversation, when a session ends, or once the employee has been quiet for 30
  minutes (`report_after_min`). The window looks a minute after it opens and every 10 minutes, so the last session is
  caught up. **Write the report now**, under the pile, does not wait.
- Working again the same day writes that day's report again, whole. A day ends at 5 in the morning.
- It opens as a document: white A4 pages with a title and page numbers, real Markdown (tables, code, links), text you
  can select. The buttons at the top read it aloud or copy its Markdown.
- On the command line: `rovibe team pause-cafe lea --report`, `rovibe team reports lea`. `[memory] reports = false`
  turns them off. Employees on another CLI than Claude Code have none: RoVibe cannot read their conversations.

The files are `rapports/<day>-seance.md`. What older versions of RoVibe left in that folder (a copy of each last
answer) stays there but no longer shows.

## Checking a mission

Before you close a mission, open **what it changed** (the document icon on the mission, or a finished mission under
"Recently finished"; `rovibe team report lea <id>` on the command line). It shows:

- whether RoVibe's checks passed when the employee stopped (`VERIFICATION.md`, `proofs.json` next to the mission),
  or that nothing was checked;
- the screenshots of their last play test and camera views;
- every file of the game's code folder they changed, created or deleted, with its diff.

Then answer:

- **Accept** closes the mission.
- **Send back…** adds your note to the mission under "Feedback" (the next session reads it with the mission),
  opens it again and starts a fresh session on it (`--send-back "…"`). The previous verdict is kept aside as
  `VERIFICATION.previous.md`.
- **Undo the changes…** puts every file back as it was before the mission and removes the files it created
  (`--undo`). The employee's versions are kept in RoVibe's state folder
  (`missions/<employee>/<mission>/undone/`), so nothing is lost.

RoVibe keeps a file's original the first time an employee on a mission is about to change it with Claude Code's
edit tools (the `PreToolUse` check hook, so `[checks] enabled` must stay on), in
`<state>/missions/<employee>/<mission>/before/`, outside the memory vault. Files changed another way (a shell
command, Studio, another CLI) are not listed and are not undone; files over 10 MB are listed but not kept.

## Handover notes (RELAIS.md)

When a Claude Code session on a mission gets long, Claude Code shortens (compacts) the conversation. Just before,
RoVibe writes the mission's handover note from the transcript: where it stood (the last answer), what you said
lately (your corrections first of all), and the files changed. Right after the compaction the briefing comes back
with the mission and that note, so the shortened session starts again from what matters. The note is updated
again when the session ends, and the next session on the mission (**Continue**) reads it. The previous note is kept,
shortened, at the end of the new one.

Codex, OpenCode and Antigravity have no hooks: they get the mission and its last note in their first message, and
no note is written for them.

## The office

The Team page opens on the office, drawn in the window (no web view). Each floor holds three offices and an elevator;
the arrows, the floor pills in the header or the mouse wheel change floor, and a red dot on a pill means someone there
waits for you. At the start of each floor: the reception (**Recruit +**) and the break room, where employees without a
mission sit (three on the sofa, then "+N"). In an office:

| Click on | Opens |
| --- | --- |
| The employee | The messaging window: their conversation as bubbles, and a box to write to them |
| The screen | Their CLI, live, in a tab (or a new talk session when none runs) |
| The report pile (red badge = unread) | The reports of their days of work |
| The mission board | Their missions, and "New mission…" |
| The name plate | Their profile: CLI, specialty, character, hiring sentence, playbook, "Let go…" |

A **right click** on an employee or their desk (a long press on a touch screen) opens their menu: talk, change their
model and effort (Claude Code employees; now in a new conversation, or from their next session), what they learned,
profile and settings.

**What they learned** lists their playbook: when and how each lesson came (you, a session, a coffee break, a clone)
and how often it helped or misled. Accept a lesson that waits for your yes, teach one, or remove one with the bin:
it leaves CARNET.md and goes to OUBLIS.md, and `carnet_add` refuses it from then on (the employee's sessions and
their coffee break alike; same words, case and final punctuation aside). The forgotten lessons are listed under the
others with a button to put one back; teaching it yourself also takes it off the list. On the command line:
`rovibe team carnet lea --forget c3`, `--forgotten`, `--unforget "<text>"`.

A "?" bubble means the employee waits for you, a "!" bubble means they finished and you have not looked at their
answer yet (in the chat or on their screen). Below the office, **Waiting for you** lists the questions, who finished,
and the unread reports. The **List** switch shows the previous list view.

When an employee waits for an answer you do not need to give, **Resolve** it: the button on their line under
**Waiting for you**, in their messaging window or in their right-click menu (`rovibe team resolve <employee>`).
Their conversation is archived and, on a mission, its handover note written (the mission stays open); the session
stops, they go to the break room and their coffee break starts at once, due or not (not when coffee breaks are off
or one already runs). Writing to them later goes on with the same conversation.

While an employee works, their screen shows the newest picture in the game's captures folder taken during their
session (a play test, a camera view): a glance at the office tells you what they are looking at in Studio.

The messaging window sends to the running session (`rovibe agent send`, queued while the employee works). When no
session runs, the first message starts one as a conversation (`rovibe agent start --employee <slug> --chat`), which
is not a mission. It reads the conversation back from Claude Code's transcript (`rovibe agent chat <id>`); other CLIs
only have the CLI view.

Messages are shown as Markdown: tables (a wide one scrolls sideways), code blocks with a copy button, nested and
numbered lists, checkboxes, quotes, headings, links (web addresses, and files of the computer given by their full
path). Line breaks stay as written and HTML shows as text. The copy button under a reply copies it as written.

The box grows with the text up to about ten lines, then scrolls: Enter sends, Shift+Enter starts a new line. Pictures
and files go with a message: paste them (Ctrl+V, a screenshot or files copied in the file manager), drop them on the
window or pick them with the + button. They are copied to `~/.local/share/rovibe/attachments/<employee>/` (200 MB at
most each) and the message names them under `Attached files (read them):`, one `📎 <path>` line each; Claude Code
sessions get that folder as an extra directory, so reading them asks for no permission. The conversation shows the
pictures and the files of each message (a click opens them).

## Interns (sub-agents)

When a Claude Code employee starts a sub-agent (the `Agent` tool), an intern appears at the side table of their
office, wearing their colour, with the sub-agent's task as a tooltip, and leaves when it ends (hooks `PreToolUse`,
`SubagentStart`, `SubagentStop`; a session end sends every intern home). Its result goes to its boss. Other CLIs give no such signal: their sub-agents stay invisible.

The four interns come with their own model: the 3D artist (models in Blender) works with Opus at high effort; the
checker, the playtester and the audio intern with Sonnet at high effort. A sub-agent has its own conversation, so
its model never touches its boss's cache. `[agents.subagent_models]` changes them, as `rovibe-checker = "haiku"` or
`rovibe-audio = "opus:xhigh"`.

## Employees talk to each other

An employee can write to a colleague: a question they answer better, work theirs depends on, a problem found in it.
Their briefing lists the colleagues; the MCP tools are `team_list` and `team_message` ([MCP_TOOLS.md](MCP_TOOLS.md)).
The colleague gets it wherever they are:

| The colleague is | What happens |
| --- | --- |
| On a break (no session, or a finished turn) | RoVibe wakes them: in the same conversation when it ended less than an hour ago on the same game, otherwise in a new one (reading a long cold conversation again costs more; they can still search it). The background coffee break goes on beside it. |
| At work | They read it with the result of their next tool call (`rovibe team inbox`, a `PostToolUse` hook), answer, and go on. If their turn ends first, it is their next prompt. |
| Waiting for a colleague's answer | Their wait ends with the message, so two employees who ask each other something never block each other. |
| Waiting for you (a permission, a question) | They read it once you have answered. |

The asker's tool call waits up to 10 minutes, which costs no tokens; a later answer comes to them by itself. The answer
is what the colleague sends with `answer_to`, or their last message of the turn. If their session fails, is stopped
or cannot start, the asker is told. An answer that comes after the asker's session ended is in `team_list` of the next one.

The two may be in **different permission modes** (one in auto mode, the other asking you for everything):

- Messages go through RoVibe, not through Claude Code's own messages between sessions (`SendMessage`), which it holds
  back between a session that asks for permissions and one that skips them. An employee who tries `SendMessage` on a
  colleague is sent to `team_message`; their messages to sub-agents are untouched.
- `team_message` and `team_list` are pre-approved in every employee's session.
- A woken session keeps the permission mode it was last in, whatever `[agents] permission_mode` says for new ones. A new
  conversation takes the mode of the one it replaces, except `bypassPermissions`, which only you turn on.
- Each keeps their own permissions: what a colleague asks for still needs your approval where their mode asks for it, and
  an employee is told never to have a colleague do what was refused to them.
- When the colleague stands before a permission request for more than a minute, the asker is told and goes on; the
  answer comes later.

Good to know:

- Colleagues' messages say they are not from you and approve nothing in your name. Archives mark them
  `## colleague (not the user)`, so a coffee break does not take them for your wishes.
- A turn started by a colleague gives no "finished" sign or notification.
- You see it all: the messaging window of either one shows the exchange (teal bubbles), the office shows a bubble with the
  other's name, and `rovibe team messages [employee]` lists everything.
- `[agents] team_messages_per_hour` (20) is the most each employee may write in an hour; `0` turns it off.

Codex, OpenCode and Antigravity have no hooks: a message is typed into their terminal, they answer with the tool, and their
own calls wait 45 seconds by default.

## A team per game

The game selected in the sidebar shows its team: under the game, its employees and what they are doing (at work,
waits for you, finished, on a break; a click opens the messaging window), and the Team page shows the same people in
the office. Someone hired there joins that game's team (`rovibe team hire … --game <slug>`). Their profile's
**Lend…** button puts them on other games' teams too, or takes them back (`rovibe team edit <slug> --games a,b`).
An employee who lists no game (hired before teams were per game) is on every team until given one.

## Screens

The Team page has three views: **Office**, **List** and **Screens**. Screens holds the terminals: an employee's CLI
(click their computer), other sessions and shells, as tabs or side by side (Ctrl+Shift+G). There is no separate
Agents page any more.

## Archived games

A game's menu › **Archive this game…** takes it out of the list (`rovibe game archive <slug>`): its running sessions
are stopped (their conversations are kept), live stats and the Stats module leave it alone, and nothing else changes:
folders, memory, team and history stay. "Archived games", folded at the bottom of the sidebar, lists them; **Bring
back** (`rovibe game unarchive <slug>`) puts the game back with its team as it was.

## The old agent list

The update that brought the team marks every agent of the old list (agents without an employee). When the window
starts, it deletes them once, as `rovibe agent delete` would (stop, `claude rm`, forget), and opens the Team page.
Claude Code keeps their conversations in its own history (`claude --resume`). Agents started later without an
employee (Discord orchestrator, the Stats page's analysis) still appear in the sidebar.

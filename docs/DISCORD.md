# Discord bot and orchestrator

Talk to RoVibe from anywhere, through a Discord bot of your own. You write to the bot; an **orchestrator**
answers. It runs your agents: it gives your employees missions and messages, reads what they did, and tells you
when one finishes, waits or fails. Slash commands do the same without it: talk straight to one employee, look at
their screen, accept a mission, publish a game. Leave the computer on, walk away, and keep working from your
phone.

- **No network setup.** The bot only makes outgoing connections to Discord (a WebSocket to Discord's gateway
  and HTTPS calls to its API), like the Discord app itself. Nothing listens on your computer; no port to open on
  the router.
- **Only you.** The bot answers one Discord account, its owner. Messages from anyone else are dropped before
  anything reads them, in direct messages and in servers. Anyone else who types a slash command gets a private
  "this bot is private" notice and nothing else.
- **The token is a secret.** It lives in the desktop keyring (or a `0600` file without one), like the Open
  Cloud keys: never in the config, the database or the logs.

## Set it up

1. On [discord.com/developers](https://discord.com/developers/applications): **New Application**, then
   **Bot › Reset Token** and copy the token. On the same page, turn on **Message Content Intent**: it lets
   the bot read your messages in a server without being mentioned. (Without it the bot still answers your
   direct messages, your messages that mention it, and slash commands; it tells you so once.)
2. **OAuth2 › URL Generator**: scopes `bot` and `applications.commands`, permissions *Send Messages*,
   *Read Message History* and *Add Reactions*. Open the link and add the bot to a server you are in (a private
   server of your own is fine): Discord only lets a bot write to people it shares a server with.
   Or, without any server: **Installation › Installation Contexts › User Install**, open the install link
   and choose **Add to My Apps**. The bot then writes to you in direct messages, and its slash commands work
   there (and in any server or DM where you type `/`). The commands are declared for both kinds of
   installation, so nothing else has to be switched on.
3. In Discord: **Settings › Advanced › Developer Mode**, then right-click your name › **Copy User ID**.
4. In RoVibe: menu › **Discord bot…**: paste the token and your user id, Save (**Run the bot** is on by
   default).
   The bot runs **while RoVibe's window is open**: it starts with the window and stops when you close it.
   **Send me a test** checks everything: you get a direct message from the bot.

Then write anything to the bot, in a direct message or in your server.

From a terminal instead:

```sh
rovibe discord setup --owner <your user id> --token-stdin   # paste the token, then Ctrl+D
rovibe discord enable      # already done by setup; `disable` turns the bot off
rovibe discord test        # the bot sends you a direct message
rovibe discord status
```

The window starts the bot (`rovibe discord run --window <its pid>`) when it opens and stops it when it closes;
the kernel also ends the bot if the window's process dies. Only one bot runs at a time. Agents keep working
when the window closes; you just stop hearing from Discord until you open it again. `rovibe discord run` runs
the bot in a terminal instead, without the window (stop it with Ctrl+C). Its log is
`~/.local/state/rovibe/logs/discord.log` when the window runs it.

## In Discord

Write what you want done, as to a colleague: *"Add a daily reward to my-game, then tell me how it works"*,
*"What are the agents doing?"*, *"Tell the shop agent to also add a buy button"*. Every message from you gets
an answer, no prefix or mention needed. The bot reacts 👀 when it reads your message, types while the
orchestrator works, and answers in a reply.

### Talk straight to one agent

The orchestrator is not needed to talk to an employee (or to any other session). Their answer comes back in
their own words, in the same channel, when their turn ends; so does a question they stop on.

- **Reply** (Discord's Reply) to any message the bot posted for an agent: your reply goes to that agent.
- **`/talk agent`**: from now on every message you write in this channel goes to that agent. `/talk` alone goes back
  to the orchestrator. The setting is per channel, so a server can have one channel per employee.
- **`/send agent message`**, or the **Write** button under an agent, for one message.

An employee on a break is woken: the same conversation goes on when Claude Code can resume it, else a new one starts
on the game they last worked on (or the one given in the `game` option). One who is working reads the message when
their turn ends. Pictures and files sent with a message are saved on the computer and given to the agent. Agents
of another CLI ([`AGENT_CLIS.md`](AGENT_CLIS.md)) get the message, but do not tell RoVibe what they answer: `/read`
shows the end of their screen.

### Slash commands

Type `/` (descriptions in English or French, following your Discord language; the answers follow RoVibe's
language). Games, agents and models are suggested as you type.

| Command | What it does |
|---|---|
| `/agents [game]` | Everyone and what each is doing; the menu opens one, with buttons: Write, Talk here, See their screen, Resolve, Stop |
| `/talk [agent]` | This channel's messages go straight to that agent; alone: back to the orchestrator |
| `/send agent message [file] [game]` | One message to an agent |
| `/read agent [messages]` | The last thing they said, or the last messages of your conversation (up to 10) |
| `/screen agent` | The latest picture of their work in Studio |
| `/mission agent task [game] [file]` | Gives an employee a mission, in a fresh session |
| `/missions [agent]` | Open missions; the menu opens one: Accept, Send back (with what to redo), Continue |
| `/resolve agent` | Closes the conversation of an employee who waits for you: they go on a break |
| `/stop [agent]` | Stops an agent; alone: the orchestrator's current answer |
| `/model agent model [effort] [now]` | Changes the model an employee works with |
| `/games` | Your games, who works on each, unanswered feedback |
| `/publish game` | Checks the game, then publishes it to players once you press the button |
| `/stats game` | Players online now, today's numbers |
| `/feedback game` | What players wrote and nobody answered |
| `/today` | What the team did today and what it cost |
| `/report agent` | An employee's last report of a day of work |
| `/ask message` | Asks the orchestrator, like a plain message |
| `/new` | Starts a new conversation with the orchestrator |
| `/notify mode` | What you get when an agent finishes, waits or fails: the orchestrator's summary, the agent's own words, or nothing |
| `/help` | How to use the bot |

All but `/ask` act at once, without an orchestrator turn. `!agents`, `!stop`, `!new` and `!help` still work.

### Publish a game

`/publish` runs the same checks as the window's dialog ([`PUBLISH.md`](PUBLISH.md#publishing-to-players-you)): the
place is assembled, compared with the one on Roblox, and the bot shows what would go out and who is still working on
the game. Nothing is sent until you press **Publish to players**. The button works once, for 10 minutes, and only for
what was shown: if the game changed since, type `/publish` again. When the place on Roblox holds work the world does
not have, there is no button: that decision is made in the window.

### When agents finish

When an agent finishes, waits for something or fails, the orchestrator reads what it did and reports to you
in a few lines. When your request is not finished and the next step is clear, it gives the agent its next
task itself; when it is unclear, risky or costly, it asks you. To keep agents from bouncing work forever, it
does this at most `max_auto_turns` times in a row (6) without a message from you; after that you get plain
notices until you write again. `/notify` changes this; an agent you wrote to yourself always answers you directly,
never through the orchestrator.

When an agent wants to run a test with several players, the bot sends you the question with two buttons,
**Allow the test** and **Refuse**. RoVibe asks on your screen at the same time; the first answer counts, and the
message then says what became of it. The orchestrator cannot answer for you.
See [`STUDIO_PLUGIN.md`](STUDIO_PLUGIN.md#you-allow-each-test).

## How it works

- **The orchestrator** is a Claude Code conversation run one turn at a time (`claude -p --resume`) in
  `<state dir>/orchestrator/`. It cannot edit files or run commands: it has the `rovibe-orchestrator` MCP tools
  (`rovibe mcp --orchestrator`) and RoVibe's read-only tools (games, memory, stats, asset search).
- **Its tools:** `agents_overview` (games, employees and agents, states, last summaries, messages waiting),
  `agent_read` (an agent's full last answer and the end of its screen), `agent_start` (a mission for an employee, or
  a new agent on a game), `agent_send` (the next task or an answer, to an employee by name or to a session),
  `agent_stop`. Agents never get these tools. The orchestrator has none that publishes.
- **Commands and buttons** each run on their own thread: Discord wants a first answer within 3 seconds, and stopping
  or waking an agent takes longer. They call the same code as the window and the CLI. Everything is refused to
  anyone but the owner, buttons and forms included.
- **Following an answer.** Writing to an agent makes the bot *follow* it (`state.json`, so a restart forgets
  nothing): the end of its turn, its question or its failure is posted where you wrote, and is kept out of what the
  orchestrator is told. The bot also remembers which of its messages speak for whom, for your replies.
- **Publishing** is done by the window, never by the bot's process, which has no code for it: the bot asks through
  the pipe the window opened when it started it. A bot run from a terminal cannot publish.
- **Giving an agent a message.** A tmux agent gets it typed into its session. A Claude Code background session
  cannot be typed into from outside, so RoVibe stops it and resumes it with the message
  (`claude --bg --resume <session>`): the conversation goes on where it was. While such an agent is working,
  the message waits (table `agent_outbox`) and is delivered when its turn ends. An agent waiting on a
  permission prompt or a question cannot be answered from Discord: you are told what it asks, and whatever you
  want it to do instead replaces the pending question.
- **Events.** The bot checks the agents every few seconds (their hooks record what they do; Claude Code's list
  is checked every 20 s). Several agents finishing together make one orchestrator turn.
- **Unattended agents.** Nobody is at the computer to answer a permission prompt, so set a permission mode that
  keeps agents going (`acceptEdits` or `auto`) in **Agent settings…**, or only for agents started from Discord
  with `[discord] agent_permission_mode`.

## Settings

`~/.config/rovibe/config.toml`:

```toml
[discord]
enabled = true
owner_id = "123456789012345678"   # the only account the bot answers
# model = "sonnet"                # the orchestrator's model; default: Claude Code's
events = "orchestrator"           # or "notify" (the agents' own words), "off"; `/notify` changes it too
max_auto_turns = 6
turn_timeout_min = 15
# agent_permission_mode = "acceptEdits"
```

The bot reads its settings when it starts: saving them in the window restarts it. With `enabled = false` a
bot started by the window stops within 20 s. What `/notify` chose is kept with the bot's state, and holds until
`events` is changed here.

## Troubleshooting

- `rovibe discord status` shows whether the bot runs, the connection and the last error.
- *Discord refused the bot token*: reset it in the Developer Portal and paste it again.
- No direct message from the bot: it must share a server with you (step 2).
- The orchestrator answers "Not logged in" or similar: `claude` must be signed in for your user (run `claude`
  once in a terminal). The bot uses the window's `PATH` to find `claude`.

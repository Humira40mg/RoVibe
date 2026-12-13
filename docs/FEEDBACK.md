# Players' feedback

Players tell the game what is broken and what they want; you (or an agent) read it in RoVibe, sort it and
reply, with an optional reward. If you would rather not read players' words yourself, agents do it for you:
they write a neutral summary of each feedback, sort them, reply and decide on rewards, and the Feedback view
shows their summaries instead of the players' text.

## In the game

`Feedback` (`Feedback.luau` / `feedback.ts`) is added next to `Live` by `rovibe stats instrument`, and kept up to
date with it ([STATS.md](STATS.md)). It does nothing until the game's code calls it, so a game without a feedback
form is not affected. The player's side (a button, a form, how a reply is shown, what a reward gives) is the
game's own code: Stats page › Feedback › **Ask an agent to add a feedback form…** has an agent build it.

```lua
local Feedback = require(ServerScriptService.RoVibe.Feedback)

-- From a RemoteEvent the form fires (server side). Returns false and why: "empty", "cooldown", "too many".
local ok, why = Feedback.submit(player, "bug", text)      -- bug, suggestion, praise, other

-- What a reply may give, with a maximum per reply (sent to RoVibe; agents see it).
Feedback.setRewards({ { name = "Coins", max = 500 }, { name = "GoldenSail", max = 1 } })

-- A reply reached a player who is playing: show it, give the reward. Return false to keep it for later.
Feedback.onReply(function(player, reply)  -- reply = { id, text, kind, reward = { name, amount }? }
    Notify(player, reply.text)
    if reply.reward then GiveReward(player, reply.reward.name, reply.reward.amount) end
end)
```

Limits per player: 500 characters, one feedback a minute, 5 an hour per server.

## How it travels

- A feedback is an event of the live stats (`fb`): RoVibe reads it within seconds while it is open, or from the
  data store record when it opens ([LIVE.md](LIVE.md)). The rewards list travels the same way (`fr`, sent again
  every 10 minutes).
- A reply is appended to the data store entry `fb-<userId>` of `RoVibeLive`. The player's server reads it when
  they join and every minute while they play, hands each reply to `onReply` once, and tells RoVibe (`fd`): the
  Feedback view then says « Received by the player ».
- Sending replies needs two more permissions on the `live` key: **universe-datastores › Create entry and Update
  entry** (`universe-datastores.objects:create`, `universe-datastores.objects:update`). Reading feedback needs
  nothing more than live stats.

## In RoVibe

Stats page › **Feedback**: the feedback of the chosen game (or all games), newest first, filtered by what is left
to answer, new, drafts to approve, not sorted yet, replied or ignored, and by kind. Each card shows the kind, the
agent's priority and topic, the player, and either the agent's summary (players' words hidden, one click away)
or the text (switch « Show what players wrote »). **Reply…** writes a reply and picks a reward from the game's
list; **Ignore** and **Mark read** sort.

**Ask an agent to handle it…** starts an agent with the task: summarise and sort everything new, ignore spam
and insults, reply where it helps (in the player's language), reward only useful bug reports and suggestions
the game will use, then give you a short summary (bugs first) and write what matters in the game's memory.

Agents' replies go to the players at once, or wait as drafts you send with one click (« Agents' replies wait
for my yes »: `stats.feedback_agent_replies = "draft"`).

## Commands and tools

```bash
rovibe feedback list --game my-game                 # what is left to answer (--status all|new|drafts|untriaged…)
rovibe feedback list --game my-game --summaries     # agents' summaries in place of players' words
rovibe feedback show 12
rovibe feedback triage 12 --summary "Boat falls through the dock" --category physics --priority 1
rovibe feedback reply 12 "Thanks, we are on it!" --reward Coins --amount 50
rovibe feedback send-draft 12                       # send an agent's draft (--discard to drop it)
rovibe feedback mark 12 ignored
rovibe feedback rewards --game my-game
rovibe feedback count
```

Agents use the MCP tools `feedback_list`, `feedback_triage` and `feedback_reply` ([MCP_TOOLS.md](MCP_TOOLS.md)),
allowed without a prompt: you hand the feedback to them, and the draft setting decides whether their replies wait
for you.

## Configuration

```toml
[stats]
feedback_agent_replies = "send" # or "draft": agents' replies wait for your yes in the Feedback view
feedback_hide_text = true       # the view shows agents' summaries instead of players' words
```

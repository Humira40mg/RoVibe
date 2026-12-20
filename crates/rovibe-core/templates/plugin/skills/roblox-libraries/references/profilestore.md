# ProfileStore: player data that is never lost or duplicated

By loleris (MAD STUDIO), MIT. One profile per player, loaded once per server with a session lock: another server
cannot write it at the same time (no item duplication through trading or rejoining), it auto-saves and saves on
shutdown. Not for leaderboards or global state (use OrderedDataStore / MemoryStore).

## The pattern (server only)

```luau
local Players = game:GetService("Players")
local ServerScriptService = game:GetService("ServerScriptService")
local ProfileStore = require(ServerScriptService.ServerPackages.ProfileStore) -- where your project puts it

-- Every new field goes here: Reconcile() adds it to old profiles.
local TEMPLATE = {
	Coins = 0,
	Items = {},
	Settings = { Music = true },
}

local PlayerStore = ProfileStore.New("PlayerStore", TEMPLATE)
local Profiles: { [Player]: typeof(PlayerStore:StartSessionAsync("")) } = {}

local function onPlayerAdded(player: Player)
	local profile = PlayerStore:StartSessionAsync(`{player.UserId}`, {
		Cancel = function()
			return player.Parent ~= Players -- stop waiting if the player left
		end,
	})
	if profile == nil then
		player:Kick("Your data could not be loaded. Please rejoin.")
		return
	end
	profile:AddUserId(player.UserId) -- GDPR
	profile:Reconcile() -- fills fields added to TEMPLATE since the last visit
	profile.OnSessionEnd:Connect(function()
		Profiles[player] = nil
		player:Kick("Your data was loaded on another server. Please rejoin.")
	end)
	if player.Parent == Players then
		Profiles[player] = profile
	else
		profile:EndSession() -- left while loading
	end
end

for _, player in Players:GetPlayers() do
	task.spawn(onPlayerAdded, player)
end
Players.PlayerAdded:Connect(onPlayerAdded)
Players.PlayerRemoving:Connect(function(player)
	local profile = Profiles[player]
	if profile then
		profile:EndSession()
	end
end)
```

Change data by writing `profile.Data.Coins += 10`: it is saved by the next auto-save and at `EndSession`. Expose a
small module (`Data.get(player)`) instead of passing profiles around.

## Rules

- `Profile.Data` holds only strings, numbers, booleans, buffers and tables of them: no Instances, no Vector3 /
  Color3 / CFrame (store `{x, y, z}`), no functions, no arrays with holes, no tables mixing number and string keys.
- The key is the UserId as a string. Never rename the store (`"PlayerStore"`) after release: that is new, empty
  data for everyone.
- Never call DataStore functions on the same keys yourself.
- Other useful calls: `PlayerStore:GetAsync(key)` (read someone offline, no lock), `PlayerStore:MessageAsync(key,
  msg)` + `profile:MessageHandler(fn)` (gift to an offline player), `ProfileStore.OnError:Connect(fn)` (log
  errors), `profile:Save()` (rarely needed; auto-save exists).

## Testing

- In Studio, DataStores need *Game Settings > Security > Enable Studio Access to API Services*; otherwise
  ProfileStore works on its mock (data is not kept). `PlayerStore.Mock` is the same store on purpose in memory:
  use it in tests (`PlayerStore.Mock:StartSessionAsync(...)`).
- Never test on the live game's real data: the store name of a test place can differ (`"PlayerStore_Test"`).

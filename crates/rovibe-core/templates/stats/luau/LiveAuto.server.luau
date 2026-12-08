-- RoVibe live stats: sessions and players online, for every player, from the first published server.
-- Added by RoVibe; see Live.luau.
local Players = game:GetService("Players")
local Live = require(script.Parent.Live)

Players.PlayerAdded:Connect(Live.joined)
Players.PlayerRemoving:Connect(Live.left)
for _, player in Players:GetPlayers() do
	Live.joined(player)
end
Live.start()

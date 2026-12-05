-- RoVibe stats: starts the onboarding funnel for every player (step 1 of Stats.ONBOARDING).
-- Added by RoVibe; Roblox only counts the first time a player reaches a step.
local Players = game:GetService("Players")
local Stats = require(script.Parent.Stats)

local function joined(player: Player)
	Stats.onboarding(player, Stats.ONBOARDING[1])
end

Players.PlayerAdded:Connect(joined)
for _, player in Players:GetPlayers() do
	task.spawn(joined, player)
end

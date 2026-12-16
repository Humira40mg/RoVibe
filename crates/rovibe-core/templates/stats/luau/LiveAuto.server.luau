-- RoVibe live stats: sessions and players online, for every player, from the first published server;
-- game passes bought in the game; replies to players' feedback (Feedback.luau).
-- Added by RoVibe; see Live.luau.
local MarketplaceService = game:GetService("MarketplaceService")
local Players = game:GetService("Players")
local Live = require(script.Parent.Live)
local Feedback = require(script.Parent.Feedback)

Players.PlayerAdded:Connect(Live.joined)
Players.PlayerRemoving:Connect(Live.left)
MarketplaceService.PromptGamePassPurchaseFinished:Connect(Live.passBought)
for _, player in Players:GetPlayers() do
	Live.joined(player)
end
Live.start()
Feedback.start()

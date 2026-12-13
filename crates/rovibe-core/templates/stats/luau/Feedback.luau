--!strict
-- RoVibe player feedback: what players tell the game's developers (bug reports, suggestions, praise),
-- read and answered in RoVibe (by you or by an agent), with an optional reward.
-- Added by RoVibe (`rovibe stats instrument`). RoVibe keeps this file up to date with Live.luau: do not
-- edit it. The game's own code builds the player's side (a button, a form, how a reply is shown, what a
-- reward gives) and calls this module; see the `rovibe-stats` skill.
--
-- Unused until the game calls it. On the server:
--   Feedback.submit(player, "bug", text)          -- kinds: bug, suggestion, praise, other
--   Feedback.setRewards({ { name = "Coins", max = 500 }, { name = "GoldenBoat", max = 1 } })
--   Feedback.onReply(function(player, reply)       -- reply = { id, text, kind, reward = { name, amount }? }
--       -- show reply.text to the player, give reply.reward if there is one; return false to keep it for later
--   end)
--
-- A feedback travels like the live stats (Live.luau): RoVibe reads it within seconds while it is open,
-- or from the data store record when it opens. Replies come back through the data store `RoVibeLive`
-- (key `fb-<userId>`): the server of a player checks it when they join and every minute, hands each
-- reply to the `onReply` handler once, and tells RoVibe it was delivered.

local DataStoreService = game:GetService("DataStoreService")
local HttpService = game:GetService("HttpService")
local Players = game:GetService("Players")
local RunService = game:GetService("RunService")

local Live = require(script.Parent.Live) :: any

local Feedback = {}

Feedback.KINDS = { "bug", "suggestion", "praise", "other" }
Feedback.MAX_LENGTH = 500 -- characters kept of one feedback
Feedback.COOLDOWN_SECONDS = 60 -- between two feedbacks of one player
Feedback.MAX_PER_HOUR = 5 -- per player and server
Feedback.CHECK_SECONDS = 60 -- replies of the players online are looked for this often

export type Reward = { name: string, amount: number }
export type Reply = { id: string, text: string, kind: string?, reward: Reward? }

local inStudio = RunService:IsStudio()
local store: DataStore? = if inStudio then nil else DataStoreService:GetDataStore(Live.NAME)
local handler: ((Player, Reply) -> boolean?)? = nil
local rewards: string? = nil -- the catalog, sent again every 10 minutes (RoVibe keeps the newest)
local rewardsSent = 0
local sent: { [number]: { number } } = {} -- userId → times of their feedbacks this hour
local checking: { [number]: boolean } = {}
local warned: { [string]: boolean } = {}

local function warnOnce(message: string)
	if not warned[message] then
		warned[message] = true
		warn("[RoVibe feedback] " .. message)
	end
end

-- Sends a player's feedback to RoVibe. Returns true when it was accepted, or false and why
-- ("empty", "cooldown", "too many"), so the game can tell the player.
function Feedback.submit(player: Player, kind: string, text: string): (boolean, string?)
	kind = string.lower(kind or "other")
	if not table.find(Feedback.KINDS, kind) then
		kind = "other"
	end
	text = string.sub(string.gsub(text or "", "^%s+", ""), 1, Feedback.MAX_LENGTH)
	text = string.gsub(text, "%s+$", "")
	if text == "" then
		return false, "empty"
	end
	local now = os.time()
	local times = sent[player.UserId] or {}
	local recent = {}
	for _, t in times do
		if now - t < 3600 then
			table.insert(recent, t)
		end
	end
	if #recent > 0 and now - recent[#recent] < Feedback.COOLDOWN_SECONDS then
		return false, "cooldown"
	end
	if #recent >= Feedback.MAX_PER_HOUR then
		return false, "too many"
	end
	table.insert(recent, now)
	sent[player.UserId] = recent
	local id = string.lower(string.gsub(HttpService:GenerateGUID(false), "-", ""))
	Live.record("fb", player.UserId, id, kind, text, player.Name)
	if inStudio then
		print(("[RoVibe feedback] %s (%s): %s"):format(player.Name, kind, text))
	end
	return true, nil
end

-- What RoVibe (or an agent) may give with a reply: { { name = "Coins", max = 500 }, … }. `max` caps the
-- amount; the game's `onReply` handler decides what a name gives.
function Feedback.setRewards(list: { { name: string, max: number?, description: string? } })
	rewards = HttpService:JSONEncode(list)
	rewardsSent = os.time()
	Live.record("fr", 0, rewards)
end

-- Gives one reply to the game's handler; delivered once it returns anything but false.
local function deliver(player: Player, reply: Reply): boolean
	local h = handler
	if not h then
		return false
	end
	local ok, kept = pcall(h, player, reply)
	if not ok then
		warnOnce("onReply failed: " .. tostring(kept))
		return false
	end
	return kept ~= false
end

-- Takes the waiting replies of a player and hands them over; the ones not delivered go back.
local function check(player: Player)
	local s = store
	if not s or not handler or checking[player.UserId] then
		return
	end
	checking[player.UserId] = true
	local key = "fb-" .. player.UserId
	local ok, waiting = pcall(function()
		return s:GetAsync(key)
	end)
	if ok and type(waiting) == "table" and #waiting > 0 then
		local taken: { any } = {}
		local took = pcall(function()
			s:UpdateAsync(key, function(old: any)
				taken = if type(old) == "table" then old else {}
				return {}
			end)
		end)
		if took then
			local back = {}
			for _, r in taken do
				if type(r) == "table" and type(r.text) == "string" and player.Parent == Players then
					local reply: Reply = { id = tostring(r.id), text = r.text, kind = r.kind, reward = r.reward }
					if deliver(player, reply) then
						Live.record("fd", player.UserId, reply.id)
					else
						table.insert(back, r)
					end
				else
					table.insert(back, r)
				end
			end
			if #back > 0 then
				pcall(function()
					s:UpdateAsync(key, function(old: any)
						local all = if type(old) == "table" then old else {}
						for _, r in back do
							table.insert(all, r)
						end
						return all
					end)
				end)
			end
		end
	end
	checking[player.UserId] = nil
end

-- The game's handler for replies (show the text, give the reward). Return false to keep a reply for
-- later (the player is in a cutscene, the reward cannot be given now…).
function Feedback.onReply(f: (Player, Reply) -> boolean?)
	handler = f
	for _, player in Players:GetPlayers() do
		task.spawn(check, player)
	end
end

-- Called once by LiveAuto: looks for replies when a player joins and every CHECK_SECONDS.
function Feedback.start()
	Players.PlayerAdded:Connect(function(player)
		task.wait(5)
		check(player)
	end)
	Players.PlayerRemoving:Connect(function(player)
		sent[player.UserId] = nil
	end)
	task.spawn(function()
		while true do
			task.wait(Feedback.CHECK_SECONDS)
			if rewards and os.time() - rewardsSent >= 600 then
				rewardsSent = os.time()
				Live.record("fr", 0, rewards)
			end
			for _, player in Players:GetPlayers() do
				task.spawn(check, player)
			end
		end
	end)
end

return Feedback

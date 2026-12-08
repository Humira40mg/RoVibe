--!strict
-- RoVibe stats: the one place where this game sends analytics events to Roblox.
-- Added by RoVibe (`rovibe stats instrument`). Edit the tables below; RoVibe never rewrites this file.
--
-- Sessions, players online, retention and playtime are measured by `Live` (next to this file):
-- do not log those again. Log what only this game knows: its onboarding steps, its own events,
-- its currency, its levels. Every call goes to Roblox's analytics (daily) and to RoVibe's live
-- stats (seconds). Events are sent from the server, in published games only; in Studio they are
-- printed to the Output instead. See the `rovibe-stats` skill.

local AnalyticsService = game:GetService("AnalyticsService")
local RunService = game:GetService("RunService")

local Stats = {}

-- RoVibe's live stats, when Live.luau is next to this file.
local liveModule = script.Parent:FindFirstChild("Live")
local Live: any = if liveModule and liveModule:IsA("ModuleScript") then require(liveModule :: ModuleScript) :: any else nil

local function live(kind: string, player: Player, ...: any)
	if Live then
		Live.record(kind, player.UserId, ...)
	end
end

-- Every custom event name, declared once. Roblox keeps at most 100 distinct names per game:
-- keep names stable and put variations in custom fields (see Stats.event).
Stats.EVENTS = {
	-- "BossDefeated",
	-- "ItemCrafted",
}

-- Onboarding funnel: what a new player does first, in order. Step 1 is logged on join.
Stats.ONBOARDING = {
	"Joined",
	-- "SpawnedIn",
	-- "FirstMove",
	-- "TutorialDone",
}

-- Other funnels a player can go through many times (shop, upgrades…): name = ordered steps.
Stats.FUNNELS = {
	-- Shop = { "Opened", "ItemViewed", "PurchasePrompted", "Bought" },
} :: { [string]: { string } }

local inStudio = RunService:IsStudio()
local warned: { [string]: boolean } = {}

local function warnOnce(message: string)
	if not warned[message] then
		warned[message] = true
		warn("[RoVibe stats] " .. message)
	end
end

local function send(what: string, call: () -> ())
	if inStudio then
		print("[RoVibe stats] " .. what)
		return
	end
	local ok, err = pcall(call)
	if not ok then
		warnOnce(what .. " failed: " .. tostring(err))
	end
end

-- A custom event: `value` defaults to 1. `fields` holds up to three custom fields, for example
-- { [Enum.AnalyticsCustomFieldKeys.CustomField01.Name] = "Forest" }.
function Stats.event(player: Player, name: string, value: number?, fields: { [string]: any }?)
	if not table.find(Stats.EVENTS, name) then
		warnOnce(("event %q is not declared in Stats.EVENTS: not sent"):format(name))
		return
	end
	live("c", player, name, value or 1)
	send(("event %s %s = %s"):format(player.Name, name, tostring(value or 1)), function()
		AnalyticsService:LogCustomEvent(player, name, value or 1, fields)
	end)
end

-- One step of the onboarding funnel, by name (its number is its place in Stats.ONBOARDING).
function Stats.onboarding(player: Player, stepName: string)
	local step = table.find(Stats.ONBOARDING, stepName)
	if not step then
		warnOnce(("onboarding step %q is not in Stats.ONBOARDING: not sent"):format(stepName))
		return
	end
	live("o", player, step, stepName)
	send(("onboarding %s %d %s"):format(player.Name, step, stepName), function()
		AnalyticsService:LogOnboardingFunnelStepEvent(player, step, stepName)
	end)
end

-- One step of a recurring funnel. `sessionId` ties the steps of one attempt together
-- (for example HttpService:GenerateGUID(false) when the shop opens).
function Stats.funnel(player: Player, funnel: string, sessionId: string, stepName: string)
	local steps = Stats.FUNNELS[funnel]
	local step = steps and table.find(steps, stepName)
	if not step then
		warnOnce(("funnel step %q of %q is not in Stats.FUNNELS: not sent"):format(stepName, funnel))
		return
	end
	live("f", player, funnel, step, stepName, sessionId)
	send(("funnel %s %s %d %s"):format(player.Name, funnel, step, stepName), function()
		AnalyticsService:LogFunnelStepEvent(player, funnel, sessionId, step, stepName)
	end)
end

local function economy(
	flow: Enum.AnalyticsEconomyFlowType,
	player: Player,
	currency: string,
	amount: number,
	balance: number,
	transactionType: string?,
	sku: string?
)
	live("$", player, if flow == Enum.AnalyticsEconomyFlowType.Source then "+" else "-", currency, amount, balance, transactionType or "Gameplay")
	send(
		("economy %s %s %s %s (balance %s)"):format(player.Name, flow.Name, tostring(amount), currency, tostring(balance)),
		function()
			AnalyticsService:LogEconomyEvent(player, flow, currency, amount, balance, transactionType or "Gameplay", sku)
		end
	)
end

-- In-game currency earned (`balance` is the amount after the change).
function Stats.earn(player: Player, currency: string, amount: number, balance: number, transactionType: string?, sku: string?)
	economy(Enum.AnalyticsEconomyFlowType.Source, player, currency, amount, balance, transactionType, sku)
end

-- In-game currency spent.
function Stats.spend(player: Player, currency: string, amount: number, balance: number, transactionType: string?, sku: string?)
	economy(Enum.AnalyticsEconomyFlowType.Sink, player, currency, amount, balance, transactionType, sku)
end

-- Progress along a path of levels: status is "start", "complete" or "fail".
function Stats.progress(player: Player, path: string, level: number, status: string, levelName: string?)
	live("p", player, path, level, status)
	send(("progress %s %s %d %s"):format(player.Name, path, level, status), function()
		if status == "start" then
			AnalyticsService:LogProgressionStartEvent(player, path, level, levelName)
		elseif status == "complete" then
			AnalyticsService:LogProgressionCompleteEvent(player, path, level, levelName)
		elseif status == "fail" then
			AnalyticsService:LogProgressionFailEvent(player, path, level, levelName)
		else
			error("status must be start, complete or fail")
		end
	end)
end

return Stats

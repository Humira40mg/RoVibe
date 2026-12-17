--!strict
-- RoVibe live stats: this game's own numbers (players online, sessions, new players, retention,
-- funnels, events, economy), computed by RoVibe from what the servers record here.
-- Added by RoVibe (`rovibe stats instrument`). RoVibe keeps this file up to date: when it ships a newer
-- VERSION, it replaces this file (and LiveAuto) in the game's code. Do not edit it: edits would be lost.
--
-- Every server keeps a small buffer and, every DURABLE_SECONDS, appends it to the data store
-- `RoVibeLive`, in one entry per hour and shard (`h-<UTC hour>-s<shard>-p<part>`). That record is
-- always written, so RoVibe can stay closed all day: when it opens, it reads the day's entries in a
-- few seconds and deletes the finished hours. While RoVibe is open, each batch is also sent at once
-- (every FLUSH_SECONDS) to the MemoryStore queue `RoVibeLive`, so its numbers are seconds old.
-- RoVibe says it is open by writing the time of each read into the sorted map `RoVibeLive`.
-- Nothing is recorded until RoVibe has read this game once, and nothing more once RoVibe has been
-- away for two weeks (that mark expires). In Studio, nothing is sent: batches are printed.
--
-- The game's code does not call this module directly: `Stats` (events, funnels, economy, progress),
-- `Feedback` (players' feedback) and `LiveAuto` (joins, leaves, server shutdown) do.

local AssetService = game:GetService("AssetService")
local DataStoreService = game:GetService("DataStoreService")
local HttpService = game:GetService("HttpService")
local MarketplaceService = game:GetService("MarketplaceService")
local MemoryStoreService = game:GetService("MemoryStoreService")
local Players = game:GetService("Players")
local RunService = game:GetService("RunService")
local ScriptContext = game:GetService("ScriptContext")

local Live = {}

Live.VERSION = 5
Live.NAME = "RoVibeLive" -- queue, sorted map and data store name (RoVibe reads these)
Live.FLUSH_SECONDS = 10 -- a batch per server this often (also the heartbeat for players online)
Live.IDLE_FLUSH_SECONDS = 60 -- an empty server only says it is alive this often
Live.DURABLE_SECONDS = 60 -- the data store record is appended to this often
Live.SHARDS = 8 -- servers share an hour's entries by shard: one entry is written every few seconds at most
Live.MAX_ENTRY_BYTES = 200000 -- each append rewrites the entry: past this size it moves on to the next part
Live.QUEUE_TTL = 3600 -- queue items RoVibe has not read expire (the data store has them too)
Live.CONSUMER_FRESH = 60 -- RoVibe counts as open when it read the queue this recently
Live.CONSUMER_CHECK_SECONDS = 20
Live.MAX_EVENTS_PER_ITEM = 150 -- keeps a queue item well under MemoryStore's 32 KB
Live.MAX_BUFFERED = 20000 -- events or unsaved batches beyond this are dropped (and counted)
Live.PLACES_EVERY = 60 -- the game's places go in one batch out of this many (and in the first one)
Live.MAX_ERROR_KINDS = 40 -- distinct script errors kept per batch; more are counted together

local inStudio = RunService:IsStudio()
local server = if game.JobId ~= "" then game.JobId else "studio"
-- Not in Studio: an unpublished place cannot open data stores (and nothing is sent from Studio).
local queue: MemoryStoreQueue, map: MemoryStoreSortedMap, store: DataStore
if not inStudio then
	queue = MemoryStoreService:GetQueue(Live.NAME)
	map = MemoryStoreService:GetSortedMap(Live.NAME)
	store = DataStoreService:GetDataStore(Live.NAME)
end

local shard = 0
for i = 1, #server do
	shard = (shard * 31 + string.byte(server, i)) % 1000003
end
shard = shard % Live.SHARDS

type Event = { any }
type Batch = { [string]: any }

local events: { Event } = {}
local pending: { string } = {} -- encoded batches not yet in the data store
local parts: { [string]: number } = {} -- hour → current part of this shard's entry
local seq = 0
local dropped = 0
local lastSent = 0
local lastDurable = os.time()
local mode = "off" -- "off" (RoVibe never read this game, or gone two weeks), "open", "closed"
local warned: { [string]: boolean } = {}
local places: { { any } }? = nil -- every place of the game, { placeId, name }: RoVibe tells which send nothing

local function warnOnce(message: string)
	if not warned[message] then
		warned[message] = true
		warn("[RoVibe live] " .. message)
	end
end

local function now(): number
	return DateTime.now().UnixTimestampMillis / 1000
end

-- One event: { kind, time, userId, ... }. Kinds: s (session start, with the place the player was
-- teleported from when they came from another server of this game), e (session end, with its start),
-- c (custom event), o (onboarding step), f (funnel step), $ (economy), p (progression), r (Robux
-- spent on a game pass or developer product), x (a script error on this server, with how many times it
-- happened since the last batch), and from
-- Feedback: fb (a player's feedback), fr (the rewards replies may give), fd (a reply delivered).
local function push(event: Event)
	if mode == "off" and not inStudio then
		return
	end
	if #events >= Live.MAX_BUFFERED then
		table.remove(events, 1)
		dropped += 1
	end
	table.insert(events, event)
end

function Live.record(kind: string, userId: number, ...: any)
	push({ kind, math.floor(now() * 10) / 10, userId, ... })
end

-- Robux. Game passes bought in the game are seen by LiveAuto. Developer products go through the
-- game's own ProcessReceipt, so wrap it once:
--   MarketplaceService.ProcessReceipt = Live.purchases(function(receipt) ... end)
-- (or call Live.receipt(receipt) after granting). A receipt Roblox retries is counted once.
local items: { [string]: { name: string, price: number? } } = {}

local function itemInfo(id: number, infoType: Enum.InfoType): { name: string, price: number? }
	local key = infoType.Name .. ":" .. tostring(id)
	local known = items[key]
	if known then
		return known
	end
	local ok, info = pcall(function()
		return MarketplaceService:GetProductInfo(id, infoType)
	end)
	local found = { name = tostring(id), price = nil :: number? }
	if ok and type(info) == "table" then
		local t = info :: any
		found.name = if t.Name then tostring(t.Name) else found.name
		found.price = tonumber(t.PriceInRobux)
		items[key] = found
	end
	return found
end

function Live.receipt(receipt: { [string]: any })
	local user = tonumber(receipt.PlayerId)
	local id = tonumber(receipt.ProductId)
	local spent = tonumber(receipt.CurrencySpent)
	if not user or not id or not spent then
		return
	end
	if receipt.CurrencyType ~= nil and receipt.CurrencyType ~= Enum.CurrencyType.Robux then
		return
	end
	local t = math.floor(now() * 10) / 10
	-- Looking the name up yields: not inside the game's ProcessReceipt.
	task.spawn(function()
		push({ "r", t, user, spent, "product", id, itemInfo(id, Enum.InfoType.Product).name, tostring(receipt.PurchaseId) })
	end)
end

-- Wraps the game's ProcessReceipt: what it grants is counted, what it returns is unchanged.
function Live.purchases(handler: (receipt: { [string]: any }) -> Enum.ProductPurchaseDecision)
	return function(receipt: { [string]: any }): Enum.ProductPurchaseDecision
		local decision = handler(receipt)
		if decision == Enum.ProductPurchaseDecision.PurchaseGranted then
			pcall(Live.receipt, receipt)
		end
		return decision
	end
end

function Live.passBought(player: Player, passId: number, purchased: boolean)
	if not purchased then
		return
	end
	local t = math.floor(now() * 10) / 10
	task.spawn(function()
		local info = itemInfo(passId, Enum.InfoType.GamePass)
		push({ "r", t, player.UserId, info.price or 0, "pass", passId, info.name })
	end)
end

local sessions: { [number]: number } = {}

-- The place a player was teleported from, when they came from another server of this game (a lobby
-- sending them to a match, a match sending them back...): RoVibe then continues their session
-- instead of counting a new one (and the lobby's short stay is not a bounce).
local function teleportedFrom(player: Player): number?
	local ok, data = pcall(function()
		return player:GetJoinData()
	end)
	if not ok or type(data) ~= "table" then
		return nil
	end
	local info = data :: any
	local place = tonumber(info.SourcePlaceId)
	local universe = tonumber(info.SourceGameId)
	if place == nil or place == 0 or (universe ~= nil and universe ~= game.GameId) then
		return nil
	end
	return place
end

function Live.joined(player: Player)
	if sessions[player.UserId] then
		return
	end
	local t = math.floor(now() * 10) / 10
	sessions[player.UserId] = t
	local from = teleportedFrom(player)
	if from then
		push({ "s", t, player.UserId, from })
	else
		push({ "s", t, player.UserId })
	end
end

function Live.left(player: Player)
	local start = sessions[player.UserId]
	if not start then
		return
	end
	sessions[player.UserId] = nil
	Live.record("e", player.UserId, start)
end

local function batches(): { Batch }
	local out: { Batch } = {}
	local t = math.floor(now() * 10) / 10
	repeat
		local chunk = {}
		for _ = 1, math.min(#events, Live.MAX_EVENTS_PER_ITEM) do
			table.insert(chunk, table.remove(events, 1))
		end
		seq += 1
		local b: Batch = {
			v = Live.VERSION,
			s = server,
			n = seq,
			t = t,
			pl = game.PlaceId,
			pv = game.PlaceVersion,
			p = #Players:GetPlayers(),
			e = chunk,
		}
		if dropped > 0 then
			b.d = dropped
			dropped = 0
		end
		if places and seq % Live.PLACES_EVERY == 1 then
			b.u = places
		end
		table.insert(out, b)
	until #events == 0
	return out
end

-- Appends the pending batches (one JSON per line) to this hour's entry of this server's shard.
local function saveDurable(force: boolean)
	if #pending == 0 or (not force and os.time() - lastDurable < Live.DURABLE_SECONDS) then
		return
	end
	lastDurable = os.time()
	local data = table.concat(pending, "\n")
	local hour = os.date("!%Y%m%d%H", os.time())
	for _ = 1, 10 do
		local part = parts[hour] or 0
		local key = ("h-%s-s%d-p%d"):format(hour, shard, part)
		local full = false
		local ok, err = pcall(function()
			store:UpdateAsync(key, function(old: string?)
				if old == nil then
					return data
				elseif #old + #data + 1 > Live.MAX_ENTRY_BYTES then
					full = true
					return nil -- cancels: this part is full
				end
				return old .. "\n" .. data
			end)
		end)
		if ok and not full then
			pending = {}
			return
		elseif ok then
			parts[hour] = part + 1
		else
			warnOnce("record not saved (kept for the next try): " .. tostring(err))
			if #pending > Live.MAX_BUFFERED then -- a server that cannot save for hours: keep the newest
				dropped += #pending - Live.MAX_BUFFERED
				pending = table.move(pending, #pending - Live.MAX_BUFFERED + 1, #pending, 1, {})
			end
			return
		end
	end
end

local function send(force: boolean)
	local idle = #events == 0 and #Players:GetPlayers() == 0
	if not force and idle and os.time() - lastSent < Live.IDLE_FLUSH_SECONDS then
		saveDurable(force)
		return
	end
	lastSent = os.time()
	if inStudio then
		for _, b in batches() do
			print(("[RoVibe live] batch %d: %d players, %d events"):format(b.n, b.p, #b.e))
		end
		return
	end
	if mode == "off" then
		return
	end
	for _, b in batches() do
		local json = HttpService:JSONEncode(b)
		if mode == "open" then
			-- Seconds-old numbers while RoVibe is open; the data store gets the batch too.
			local ok, err = pcall(function()
				queue:AddAsync(json, Live.QUEUE_TTL)
			end)
			if not ok then
				warnOnce("queue: " .. tostring(err))
			end
		end
		table.insert(pending, json)
	end
	saveDurable(force)
end

-- Is RoVibe open? It writes `consumer` = the time of its last read into the sorted map.
local function checkConsumer()
	if inStudio then
		return
	end
	local ok, value = pcall(function()
		return map:GetAsync("consumer")
	end)
	if not ok then
		return -- keep the current mode
	end
	local last = tonumber(value)
	if last == nil then
		mode = "off"
		events = {}
	elseif os.time() - last <= Live.CONSUMER_FRESH then
		mode = "open"
	else
		mode = "closed"
	end
end

-- The places of this game (a lobby, its match places...). RoVibe compares them with the places whose
-- servers send batches: a place without this module loses its players' sessions (a player sent from
-- the lobby to it looks like they quit after the lobby).
local function listPlaces()
	local list = {}
	local ok, err = pcall(function()
		local pages = AssetService:GetGamePlacesAsync()
		while true do
			for _, place in pages:GetCurrentPage() do
				table.insert(list, { place.PlaceId, place.Name })
			end
			if pages.IsFinished or #list >= 200 then
				break
			end
			pages:AdvanceToNextPageAsync()
		end
	end)
	if ok then
		places = list
	else
		warnOnce("places of the game not listed: " .. tostring(err))
	end
end

-- Called once by LiveAuto.
-- Script errors of this server, counted until the next batch: { message, script, first trace line, count }.
local errors: { [string]: { any } } = {}
local errorKinds = 0

local function onError(message: string, trace: string, origin: Instance?)
	local where = if origin then origin:GetFullName() else "?"
	local short = string.sub(message, 1, 300)
	local key = where .. "|" .. short
	local known = errors[key]
	if known then
		known[4] += 1
		return
	end
	if errorKinds >= Live.MAX_ERROR_KINDS then
		key = "?|other errors"
		known = errors[key]
		if known then
			known[4] += 1
			return
		end
		short, where, trace = "other errors", "?", ""
	end
	errorKinds += 1
	local line = string.match(trace or "", "^[^\n]*") or ""
	errors[key] = { short, where, string.sub(line, 1, 200), 1 }
end

local function pushErrors()
	if errorKinds == 0 then
		return
	end
	local t = math.floor(now() * 10) / 10
	for _, e in errors do
		push({ "x", t, 0, e[1], e[2], e[3], e[4] })
	end
	errors = {}
	errorKinds = 0
end

function Live.start()
	checkConsumer()
	ScriptContext.Error:Connect(onError)
	if not inStudio then
		task.spawn(listPlaces)
	end
	task.spawn(function()
		local lastCheck = os.clock()
		while true do
			task.wait(Live.FLUSH_SECONDS)
			if os.clock() - lastCheck >= Live.CONSUMER_CHECK_SECONDS then
				lastCheck = os.clock()
				checkConsumer()
			end
			pushErrors()
			send(false)
		end
	end)
	game:BindToClose(function()
		for _, player in Players:GetPlayers() do
			Live.left(player)
		end
		pushErrors()
		send(true) -- saves the record at once
	end)
end

return Live

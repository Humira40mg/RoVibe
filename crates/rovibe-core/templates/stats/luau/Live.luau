--!strict
-- RoVibe live stats: this game's own real-time numbers (players online, sessions, new players,
-- retention, funnels, events, economy), seen in RoVibe about 15 seconds later.
-- Added by RoVibe (`rovibe stats instrument`). RoVibe never rewrites this file.
--
-- Every server keeps a small buffer and sends it every FLUSH_SECONDS to a MemoryStore queue,
-- which RoVibe empties through Open Cloud. When RoVibe is not running (computer off), batches go to a
-- DataStore instead, every BACKLOG_SECONDS, and RoVibe catches up when it starts again. Nothing is
-- sent until RoVibe has read this game once, and nothing more once RoVibe has been away for two
-- weeks (the mark RoVibe leaves when it reads expires). In Studio, nothing is sent: batches are
-- printed to the Output.
--
-- The game's code does not call this module directly: `Stats` (events, funnels, economy, progress)
-- and `LiveAuto` (joins, leaves, server shutdown) do.

local DataStoreService = game:GetService("DataStoreService")
local HttpService = game:GetService("HttpService")
local MemoryStoreService = game:GetService("MemoryStoreService")
local Players = game:GetService("Players")
local RunService = game:GetService("RunService")

local Live = {}

Live.VERSION = 1
Live.NAME = "RoVibeLive" -- queue, sorted map and data store name (RoVibe reads these)
Live.FLUSH_SECONDS = 10 -- a batch per server this often (also the heartbeat for players online)
Live.IDLE_FLUSH_SECONDS = 60 -- an empty server only says it is alive this often
Live.BACKLOG_SECONDS = 120 -- RoVibe away: one data store entry per server this often
Live.QUEUE_TTL = 3 * 24 * 3600 -- queue items RoVibe has not read expire after this (seconds)
Live.CONSUMER_FRESH = 60 -- RoVibe counts as running when it read the queue this recently
Live.CONSUMER_CHECK_SECONDS = 20
Live.MAX_EVENTS_PER_ITEM = 150 -- keeps a queue item well under MemoryStore's 32 KB
Live.MAX_BUFFERED = 20000 -- beyond this the oldest events are dropped (and counted)

local inStudio = RunService:IsStudio()
local server = if game.JobId ~= "" then game.JobId else "studio"
-- Not in Studio: an unpublished place cannot open data stores (and nothing is sent from Studio).
local queue: MemoryStoreQueue, map: MemoryStoreSortedMap, store: DataStore
if not inStudio then
	queue = MemoryStoreService:GetQueue(Live.NAME)
	map = MemoryStoreService:GetSortedMap(Live.NAME)
	store = DataStoreService:GetDataStore(Live.NAME)
end

type Event = { any }
type Batch = { [string]: any }

local events: { Event } = {}
local backlog: { Batch } = {}
local seq = 0
local dropped = 0
local lastSent = 0
local lastBacklog = os.time()
local mode = "off" -- "off" (RoVibe never read this game), "queue" (RoVibe running), "backlog"
local warned: { [string]: boolean } = {}

local function warnOnce(message: string)
	if not warned[message] then
		warned[message] = true
		warn("[RoVibe live] " .. message)
	end
end

local function now(): number
	return DateTime.now().UnixTimestampMillis / 1000
end

-- One event: { kind, time, userId, ... }. Kinds: s (session start), e (session end, with its start),
-- c (custom event), o (onboarding step), f (funnel step), $ (economy), p (progression).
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

local sessions: { [number]: number } = {}

function Live.joined(player: Player)
	if sessions[player.UserId] then
		return
	end
	local t = math.floor(now() * 10) / 10
	sessions[player.UserId] = t
	push({ "s", t, player.UserId })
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
		table.insert(out, b)
	until #events == 0
	return out
end

local function saveBacklog(force: boolean)
	if #backlog == 0 or (not force and os.time() - lastBacklog < Live.BACKLOG_SECONDS) then
		return
	end
	-- Data store values hold up to 4 MB: a few minutes of batches fit in one entry.
	local key = ("b-%d-%s-%d"):format(os.time(), string.sub((string.gsub(server, "-", "")), 1, 12), seq)
	local items = backlog
	local ok, err = pcall(function()
		store:SetAsync(key, HttpService:JSONEncode(items))
	end)
	if ok then
		backlog = {}
		lastBacklog = os.time()
	else
		warnOnce("backlog not saved (kept for the next try): " .. tostring(err))
		if #backlog > 2000 then -- a server that cannot save for hours: keep the newest
			backlog = table.move(backlog, #backlog - 999, #backlog, 1, {})
		end
	end
end

local function send(force: boolean)
	local idle = #events == 0 and #Players:GetPlayers() == 0
	if not force and idle and os.time() - lastSent < Live.IDLE_FLUSH_SECONDS then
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
		local sent = false
		if mode == "queue" then
			sent = pcall(function()
				queue:AddAsync(HttpService:JSONEncode(b), Live.QUEUE_TTL)
			end)
		end
		if not sent then
			table.insert(backlog, b)
		end
	end
	saveBacklog(force)
end

-- Is RoVibe reading? It writes `consumer` = the time of its last read into the sorted map.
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
		mode = "queue"
	else
		mode = "backlog"
	end
end

-- Called once by LiveAuto.
function Live.start()
	checkConsumer()
	task.spawn(function()
		local lastCheck = os.clock()
		while true do
			task.wait(Live.FLUSH_SECONDS)
			if os.clock() - lastCheck >= Live.CONSUMER_CHECK_SECONDS then
				lastCheck = os.clock()
				checkConsumer()
			end
			send(false)
		end
	end)
	game:BindToClose(function()
		for _, player in Players:GetPlayers() do
			Live.left(player)
		end
		send(true) -- in backlog mode (or if the queue refuses), this saves the backlog at once
	end)
end

return Live

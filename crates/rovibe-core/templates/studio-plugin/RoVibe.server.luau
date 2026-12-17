--!nocheck
-- RoVibe's Studio plugin, written by `rovibe studio plugin install`. Do not edit: RoVibe replaces it.
--
-- It talks to RoVibe on this computer only (http://localhost:__PORT__, `rovibe studio bridge`):
-- - jobs from RoVibe's agents: a multiplayer test (StudioTestService, plugins only), a snapshot of the
--   world and the differences since;
-- - a panel where you ask an employee for something about what you selected.
-- Studio asks once whether the plugin may reach localhost: allow it. (Studio refuses "127.0.0.1" with
-- "Trust check failed": the address must be written "localhost".)

local HttpService = game:GetService("HttpService")
local RunService = game:GetService("RunService")
local Selection = game:GetService("Selection")
local StudioTestService = game:GetService("StudioTestService")

-- Plugins also load in the play test's server and clients: only the edit window talks to RoVibe.
if not RunService:IsEdit() then
	return
end

local BASE = "http://localhost:__PORT__"
local VERSION = __VERSION__

local function request(method, path, body)
	local ok, res = pcall(function()
		return HttpService:RequestAsync({
			Url = BASE .. path,
			Method = method,
			Headers = { ["Content-Type"] = "application/json" },
			Body = body and HttpService:JSONEncode(body) or nil,
		})
	end)
	if not ok then
		return nil, tostring(res)
	end
	local decoded = nil
	pcall(function()
		decoded = HttpService:JSONDecode(res.Body)
	end)
	if not res.Success then
		return nil, (decoded and decoded.error) or res.StatusMessage
	end
	return decoded
end

---------------------------------------------------------------------------------------------------
-- World snapshots

local ROOTS = {
	"Workspace", "ReplicatedStorage", "ReplicatedFirst", "ServerScriptService", "ServerStorage",
	"StarterGui", "StarterPack", "StarterPlayer", "Lighting", "SoundService", "Teams",
}
local MAX_INSTANCES = 300000
local snapshots = {}

local function hash(s)
	local h = 5381
	for i = 1, #s, 997 do
		local chunk = { string.byte(s, i, math.min(i + 996, #s)) }
		for _, b in chunk do
			h = bit32.band(h * 33 + b, 0x7fffffff)
		end
	end
	return #s .. ":" .. h
end

local function fingerprint(i)
	local f = {}
	if i:IsA("BasePart") then
		f.position = tostring(i.Position) .. tostring(i.Orientation)
		f.size = tostring(i.Size)
		f.look = tostring(i.Color) .. i.Material.Name .. tostring(i.Transparency) .. tostring(i.Reflectance)
		f.physics = tostring(i.Anchored) .. tostring(i.CanCollide) .. tostring(i.CanTouch) .. tostring(i.Massless)
	end
	if i:IsA("LuaSourceContainer") then
		local ok, src = pcall(function()
			return i.Source
		end)
		if ok then
			f.source = hash(src)
		end
	end
	if i:IsA("GuiObject") then
		f.ui = tostring(i.Position) .. tostring(i.Size) .. tostring(i.Visible) .. tostring(i.ZIndex)
	end
	if i:IsA("TextLabel") or i:IsA("TextButton") or i:IsA("TextBox") then
		f.text = i.Text
	end
	if i:IsA("ValueBase") then
		f.value = tostring(i.Value)
	end
	if i:IsA("Light") then
		f.light = tostring(i.Brightness) .. tostring(i.Color) .. tostring(i.Enabled)
	end
	if i:IsA("Sound") then
		f.sound = i.SoundId .. tostring(i.Volume)
	end
	local attrs = {}
	for k, v in i:GetAttributes() do
		table.insert(attrs, k .. "=" .. tostring(v))
	end
	if #attrs > 0 then
		table.sort(attrs)
		f.attributes = table.concat(attrs, ";")
	end
	local tags = i:GetTags()
	if #tags > 0 then
		table.sort(tags)
		f.tags = table.concat(tags, ",")
	end
	f.class = i.ClassName
	return f
end

local function snapshot()
	local map, count = {}, 0
	local function walk(inst, path)
		count += 1
		if count > MAX_INSTANCES then
			return
		end
		map[path] = fingerprint(inst)
		local seen = {}
		for _, c in inst:GetChildren() do
			local n = c.Name
			seen[n] = (seen[n] or 0) + 1
			local p = path .. "." .. n
			if seen[n] > 1 then
				p = p .. "#" .. seen[n]
			end
			walk(c, p)
		end
	end
	for _, name in ROOTS do
		local ok, svc = pcall(function()
			return game:GetService(name)
		end)
		if ok and svc then
			walk(svc, name)
		end
	end
	return map, count
end

local function diff(before, after)
	local added, removed, changed = {}, {}, {}
	local LIMIT = 300
	for p, f in after do
		local b = before[p]
		if not b then
			if #added < LIMIT then
				table.insert(added, p .. " (" .. f.class .. ")")
			end
		else
			local what = {}
			for k, v in f do
				if b[k] ~= v then
					table.insert(what, k)
				end
			end
			for k in b do
				if f[k] == nil then
					table.insert(what, k)
				end
			end
			if #what > 0 and #changed < LIMIT then
				table.sort(what)
				table.insert(changed, { path = p, what = what })
			end
		end
	end
	for p, f in before do
		if not after[p] and #removed < LIMIT then
			table.insert(removed, p .. " (" .. f.class .. ")")
		end
	end
	table.sort(added)
	table.sort(removed)
	table.sort(changed, function(a, b)
		return a.path < b.path
	end)
	return added, removed, changed
end

---------------------------------------------------------------------------------------------------
-- Jobs

local busy = false

local function runJob(job)
	local args = job.args or {}
	if job.kind == "snapshot" then
		local map, count = snapshot()
		snapshots[args.name or "default"] = map
		return { ok = true, count = count, truncated = count > MAX_INSTANCES }
	elseif job.kind == "diff" then
		local before = snapshots[args.name or "default"]
		if not before then
			return { ok = false, error = "no snapshot named " .. tostring(args.name or "default") .. ": take one first" }
		end
		local after, count = snapshot()
		local added, removed, changed = diff(before, after)
		local nAdded, nRemoved, nChanged = 0, 0, 0
		for p in after do
			if not before[p] then
				nAdded += 1
			end
		end
		for p in before do
			if not after[p] then
				nRemoved += 1
			end
		end
		for p, f in after do
			local b = before[p]
			if b then
				for k, v in f do
					if b[k] ~= v then
						nChanged += 1
						break
					end
				end
			end
		end
		if args.keep == false then
			snapshots[args.name or "default"] = nil
		end
		return {
			ok = true, count = count, added = added, removed = removed, changed = changed,
			added_count = nAdded, removed_count = nRemoved, changed_count = nChanged,
		}
	elseif job.kind == "multiplayer" then
		if StudioTestService.EditModeActive == false then
			return { ok = false, error = "a play test is already running: stop it first" }
		end
		local holder = Instance.new("Script")
		holder.Name = "RoVibeScenario"
		holder.Source = args.source
		holder.Parent = game:GetService("ServerScriptService")
		local ok, res = pcall(function()
			return StudioTestService:ExecuteMultiplayerTestAsync(args.players, { rovibe = args.token })
		end)
		holder:Destroy()
		if not ok then
			return { ok = false, error = tostring(res) }
		end
		return { ok = true, value = res }
	end
	return { ok = false, error = "unknown job " .. tostring(job.kind) }
end

---------------------------------------------------------------------------------------------------
-- The panel

local CREAM = Color3.fromRGB(243, 227, 195)
local INK = Color3.fromRGB(58, 36, 22)
local WOOD = Color3.fromRGB(58, 36, 22)
local ORANGE = Color3.fromRGB(232, 98, 44)
local MUSTARD = Color3.fromRGB(242, 179, 61)

local toolbar = plugin:CreateToolbar("RoVibe")
local button = toolbar:CreateButton("RoVibe", "Ask your RoVibe team about what you selected", "")
button.ClickableWhenViewportHidden = true

local widget = plugin:CreateDockWidgetPluginGuiAsync(
	"RoVibePanel",
	DockWidgetPluginGuiInfo.new(Enum.InitialDockState.Right, false, false, 320, 460, 260, 320)
)
widget.Title = "RoVibe"
button.Click:Connect(function()
	widget.Enabled = not widget.Enabled
end)

local root = Instance.new("ScrollingFrame")
root.Size = UDim2.fromScale(1, 1)
root.BackgroundColor3 = WOOD
root.BorderSizePixel = 0
root.AutomaticCanvasSize = Enum.AutomaticSize.Y
root.CanvasSize = UDim2.new()
root.ScrollBarThickness = 6
root.Parent = widget
local pad = Instance.new("UIPadding")
pad.PaddingTop, pad.PaddingBottom = UDim.new(0, 10), UDim.new(0, 10)
pad.PaddingLeft, pad.PaddingRight = UDim.new(0, 10), UDim.new(0, 10)
pad.Parent = root
local list = Instance.new("UIListLayout")
list.Padding = UDim.new(0, 8)
list.SortOrder = Enum.SortOrder.LayoutOrder
list.Parent = root

local order = 0
local function label(text, size, color, font)
	order += 1
	local l = Instance.new("TextLabel")
	l.LayoutOrder = order
	l.BackgroundTransparency = 1
	l.Size = UDim2.new(1, 0, 0, 0)
	l.AutomaticSize = Enum.AutomaticSize.Y
	l.TextWrapped = true
	l.TextXAlignment = Enum.TextXAlignment.Left
	l.Font = font or Enum.Font.GothamMedium
	l.TextSize = size
	l.TextColor3 = color
	l.Text = text
	l.Parent = root
	return l
end

local function pill(text, color, textColor)
	order += 1
	local b = Instance.new("TextButton")
	b.LayoutOrder = order
	b.Size = UDim2.new(1, 0, 0, 32)
	b.BackgroundColor3 = color
	b.TextColor3 = textColor
	b.Font = Enum.Font.GothamBold
	b.TextSize = 14
	b.Text = text
	b.AutoButtonColor = true
	local c = Instance.new("UICorner")
	c.CornerRadius = UDim.new(1, 0)
	c.Parent = b
	b.Parent = root
	return b
end

local labels = {
	title = "Ask your team", connected = "Connected to RoVibe", offline = "RoVibe is not running",
	who = "Who?", game = "Game", placeholder = "What should they do? (about the selection, if any)",
	selection = "Selected: {n}", send = "Give the mission", sent = "Mission given to {name}.",
	update = "A newer RoVibe plugin exists: run `rovibe studio plugin install`.",
	none = "Nobody in the team yet: hire someone in RoVibe.",
	dictate = "🎙 Dictate", stop = "■ Stop and write", transcribing = "Transcribing…",
	nothing = "Nothing heard",
}

local title = label(labels.title, 20, MUSTARD, Enum.Font.GothamBlack)
local status = label(labels.offline, 12, CREAM)
local gameLabel = label(labels.game, 12, CREAM)
local gameRow = Instance.new("Frame")
order += 1
gameRow.LayoutOrder = order
gameRow.BackgroundTransparency = 1
gameRow.Size = UDim2.new(1, 0, 0, 0)
gameRow.AutomaticSize = Enum.AutomaticSize.Y
gameRow.Parent = root
local gameGrid = Instance.new("UIGridLayout")
gameGrid.CellSize = UDim2.new(0.5, -4, 0, 28)
gameGrid.CellPadding = UDim2.new(0, 6, 0, 6)
gameGrid.Parent = gameRow
local whoLabel = label(labels.who, 12, CREAM)
local whoRow = gameRow:Clone()
order += 1
whoRow.LayoutOrder = order
whoRow.Parent = root

order += 1
local box = Instance.new("TextBox")
box.LayoutOrder = order
box.Size = UDim2.new(1, 0, 0, 110)
box.BackgroundColor3 = CREAM
box.TextColor3 = INK
box.PlaceholderColor3 = Color3.fromRGB(140, 110, 80)
box.Font = Enum.Font.Gotham
box.TextSize = 14
box.TextWrapped = true
box.MultiLine = true
box.ClearTextOnFocus = false
box.TextXAlignment = Enum.TextXAlignment.Left
box.TextYAlignment = Enum.TextYAlignment.Top
box.PlaceholderText = labels.placeholder
box.Text = ""
local boxCorner = Instance.new("UICorner")
boxCorner.CornerRadius = UDim.new(0, 12)
boxCorner.Parent = box
local boxPad = pad:Clone()
boxPad.Parent = box
box.Parent = root

-- Dictation: RoVibe records this computer's microphone and whisper.cpp writes what was said.
local mic = pill(labels.dictate, Color3.fromRGB(90, 53, 32), CREAM)
local recording = false

local selLabel = label("", 12, CREAM)
local send = pill(labels.send, ORANGE, CREAM)
local result = label("", 13, MUSTARD)

local team = { games = {}, employees = {} }
local chosenGame, chosenWho = nil, nil

local function fill(text, values)
	return (string.gsub(text, "{(%w+)}", function(k)
		return values[k] ~= nil and tostring(values[k]) or "{" .. k .. "}"
	end))
end

local function selectionPaths()
	local out = {}
	for _, s in Selection:Get() do
		table.insert(out, s:GetFullName() .. " (" .. s.ClassName .. ")")
	end
	return out
end

local function refreshSelection()
	selLabel.Text = fill(labels.selection, { n = #Selection:Get() })
end
Selection.SelectionChanged:Connect(refreshSelection)

local function chips(row, items, chosen, onPick)
	for _, c in row:GetChildren() do
		if c:IsA("TextButton") then
			c:Destroy()
		end
	end
	for _, it in items do
		local b = Instance.new("TextButton")
		b.Text = it.name
		b.Font = Enum.Font.GothamBold
		b.TextSize = 13
		b.TextTruncate = Enum.TextTruncate.AtEnd
		local on = chosen == it.slug
		b.BackgroundColor3 = on and MUSTARD or Color3.fromRGB(90, 53, 32)
		b.TextColor3 = on and INK or CREAM
		local c = Instance.new("UICorner")
		c.CornerRadius = UDim.new(1, 0)
		c.Parent = b
		b.MouseButton1Click:Connect(function()
			onPick(it.slug)
		end)
		b.Parent = row
	end
end

local function redraw()
	title.Text = labels.title
	gameLabel.Text = labels.game
	whoLabel.Text = labels.who
	box.PlaceholderText = labels.placeholder
	send.Text = labels.send
	if not recording then
		mic.Text = labels.dictate
	end
	chips(gameRow, team.games, chosenGame, function(slug)
		chosenGame = slug
		redraw()
	end)
	local people = {}
	for _, e in team.employees do
		local games = e.games or {}
		local fits = #games == 0 or chosenGame == nil or table.find(games, chosenGame) ~= nil
		if fits then
			table.insert(people, e)
		end
	end
	if #people == 0 then
		whoLabel.Text = labels.none
	end
	chips(whoRow, people, chosenWho, function(slug)
		chosenWho = slug
		redraw()
	end)
	refreshSelection()
end

local function loadTeam()
	local t = request("GET", "/team")
	if not t then
		return false
	end
	team = t
	for k, v in t.labels or {} do
		labels[k] = v
	end
	if not chosenGame then
		for _, g in team.games do
			if g.place_id ~= nil and g.place_id == game.PlaceId then
				chosenGame = g.slug
			end
		end
		if not chosenGame and #team.games == 1 then
			chosenGame = team.games[1].slug
		end
	end
	if not chosenWho and #team.employees == 1 then
		chosenWho = team.employees[1].slug
	end
	if (t.plugin_version or 0) > VERSION then
		result.Text = labels.update
	end
	redraw()
	return true
end

widget:GetPropertyChangedSignal("Enabled"):Connect(function()
	if widget.Enabled then
		loadTeam()
	end
end)

local function micIdle()
	recording = false
	mic.Text = labels.dictate
	mic.BackgroundColor3 = Color3.fromRGB(90, 53, 32)
	mic.Active = true
end

mic.MouseButton1Click:Connect(function()
	if not mic.Active then
		return
	end
	if not recording then
		local r, err = request("POST", "/dictate/start")
		if not r then
			result.Text = tostring(err)
			return
		end
		recording = true
		result.Text = ""
		mic.Text = labels.stop
		mic.BackgroundColor3 = Color3.fromRGB(200, 52, 28)
		return
	end
	mic.Active = false
	mic.Text = labels.transcribing
	local r, err = request("POST", "/dictate/stop")
	micIdle()
	if not r then
		result.Text = tostring(err)
	elseif not r.text or r.text == "" then
		result.Text = labels.nothing
	else
		local before = box.Text
		if before ~= "" and not string.match(before, "%s$") then
			before ..= " "
		end
		box.Text = before .. r.text
	end
end)

widget:GetPropertyChangedSignal("Enabled"):Connect(function()
	if not widget.Enabled and recording then
		request("POST", "/dictate/cancel")
		micIdle()
	end
end)

send.MouseButton1Click:Connect(function()
	if not chosenGame or not chosenWho or box.Text == "" then
		result.Text = labels.placeholder
		return
	end
	send.Active = false
	local r, err = request("POST", "/ask", {
		game = chosenGame, employee = chosenWho, text = box.Text, selection = selectionPaths(),
	})
	send.Active = true
	if r then
		result.Text = fill(labels.sent, { name = r.name })
		box.Text = ""
	else
		result.Text = tostring(err)
	end
end)

---------------------------------------------------------------------------------------------------
-- The poll loop

local connected = nil
local lastError = nil
task.spawn(function()
	while true do
		local q = "/poll?v=" .. VERSION .. "&placeId=" .. tostring(game.PlaceId)
			.. "&place=" .. HttpService:UrlEncode(game.Name)
		local r, err = request("GET", q)
		if r == nil then
			-- Say why: RoVibe not running, or Studio refusing the request (permission, trust check).
			local why = tostring(err)
			if connected ~= false or why ~= lastError then
				connected = false
				lastError = why
				status.Text = labels.offline .. "\n(" .. why .. ")"
				warn("[RoVibe] cannot reach RoVibe at " .. BASE .. ": " .. why)
			end
			task.wait(5)
		else
			if connected ~= true then
				connected = true
				status.Text = labels.connected
				if widget.Enabled then
					loadTeam()
				end
			end
			if r.job and not busy then
				busy = true
				local ok, answer = pcall(runJob, r.job)
				if not ok then
					answer = { ok = false, error = tostring(answer) }
				end
				request("POST", "/result/" .. r.job.id, answer)
				busy = false
			end
		end
	end
end)

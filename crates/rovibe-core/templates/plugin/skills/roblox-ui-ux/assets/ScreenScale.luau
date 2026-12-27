--!strict
-- One size factor for the whole interface, from a phone to a TV.
--
-- Design every screen in pixels for 1920x1080. This module multiplies every pixel value of an attached ScreenGui
-- (sizes, positions, text, padding, gaps, corners, strokes, shadows) by one factor, and again whenever the screen
-- changes. Scale values (0 to 1) are left alone. It does not use UIScale, which miscounts with AutomaticSize.
--
--   ScreenScale.attach(screenGui)                   -- once per ScreenGui, from a LocalScript
--   ScreenScale.set(frame, "Size", UDim2.fromOffset(300, 80))   -- a lasting change made by code, in design pixels
--   ScreenScale.px(24)                              -- design pixels to screen pixels (Vide, Fusion, React)
--   ScreenScale.changed:Connect(function(factor) end)

local GuiService = game:GetService("GuiService")

local REFERENCE = Vector2.new(1920, 1080)
local SMALLEST = 0.6 -- phones: body text of 24 stays above 14 px
local LARGEST = 3
local TV_BOOST = 1.25 -- a TV is watched from the sofa
local MAX_TEXT = 100 -- Roblox's own limit for TextSize

-- The pixel properties of each class. Scale parts of UDim and UDim2 are never touched.
local PIXELS: { [string]: { string } } = {
	GuiObject = { "Size", "Position" },
	TextLabel = { "TextSize" },
	TextButton = { "TextSize" },
	TextBox = { "TextSize" },
	ScrollingFrame = { "CanvasSize", "ScrollBarThickness" },
	ImageLabel = { "SliceScale" },
	ImageButton = { "SliceScale" },
	UIPadding = { "PaddingTop", "PaddingBottom", "PaddingLeft", "PaddingRight" },
	UIListLayout = { "Padding" },
	UIGridLayout = { "CellSize", "CellPadding" },
	UICorner = { "TopLeftRadius", "TopRightRadius", "BottomLeftRadius", "BottomRightRadius" },
	UIStroke = { "Thickness" },
	UIShadow = { "BlurRadius", "Offset", "Spread" },
	UISizeConstraint = { "MinSize", "MaxSize" },
	UITextSizeConstraint = { "MinTextSize", "MaxTextSize" },
}
local TEXT = { TextSize = true, MinTextSize = true, MaxTextSize = true }
local FRACTIONS = { SliceScale = true, Thickness = true }

local ScreenScale = {}

local factor = 1
local attached: { [ScreenGui]: boolean } = {}
local changedEvent = Instance.new("BindableEvent")
ScreenScale.changed = changedEvent.Event

local function compute(): number
	local camera = workspace.CurrentCamera
	local screen = if camera then camera.ViewportSize else REFERENCE
	local f = math.min(screen.X / REFERENCE.X, screen.Y / REFERENCE.Y)
	if GuiService.ViewportDisplaySize == Enum.DisplaySize.Large then
		f *= TV_BOOST
	end
	return math.floor(math.clamp(f, SMALLEST, LARGEST) * 100 + 0.5) / 100
end

local function scaled(value: any, by: number, property: string): any
	local kind = typeof(value)
	if kind == "UDim2" then
		return UDim2.new(value.X.Scale, math.round(value.X.Offset * by), value.Y.Scale, math.round(value.Y.Offset * by))
	elseif kind == "UDim" then
		return UDim.new(value.Scale, math.round(value.Offset * by))
	elseif kind == "Vector2" then
		return value * by
	elseif TEXT[property] then
		return math.clamp(math.round(value * by), 1, MAX_TEXT)
	elseif FRACTIONS[property] then
		return value * by
	end
	return math.round(value * by)
end

local function same(a: any, b: any): boolean
	if type(a) == "number" and type(b) == "number" then
		return math.abs(a - b) < 0.001
	end
	return a == b
end

-- The design values are kept in attributes, so a clone of an element already scaled is not scaled twice.
local function apply(instance: Instance, property: string, before: number?)
	local target = instance :: any
	local current = target[property]
	local key = "Design" .. property
	local design = instance:GetAttribute(key)
	if design == nil or before == nil or not same(current, scaled(design, before, property)) then
		design = current -- first time, or changed by code since: this is the new design value
		instance:SetAttribute(key, design)
	end
	target[property] = scaled(design, factor, property)
end

local function scaleInstance(instance: Instance)
	if instance:IsA("UIStroke") and instance.StrokeSizingMode == Enum.StrokeSizingMode.ScaledSize then
		return -- already follows its parent
	end
	local before = instance:GetAttribute("DesignFactor") :: number?
	local touched = false
	for class, properties in PIXELS do
		if instance:IsA(class) then
			touched = true
			for _, property in properties do
				apply(instance, property, before)
			end
		end
	end
	if touched then
		instance:SetAttribute("DesignFactor", factor)
	end
end

local function refresh()
	local new = compute()
	if new == factor then
		return
	end
	factor = new
	for gui in attached do
		for _, instance in gui:GetDescendants() do
			scaleInstance(instance)
		end
	end
	changedEvent:Fire(factor)
end

function ScreenScale.factor(): number
	return factor
end

function ScreenScale.px(designPixels: number): number
	return math.round(designPixels * factor)
end

function ScreenScale.attach(gui: ScreenGui)
	if attached[gui] then
		return
	end
	attached[gui] = true
	for _, instance in gui:GetDescendants() do
		scaleInstance(instance)
	end
	gui.DescendantAdded:Connect(scaleInstance)
	gui.Destroying:Connect(function()
		attached[gui] = nil
	end)
end

function ScreenScale.set(instance: Instance, property: string, designValue: any)
	local target = instance :: any
	target:SetAttribute("Design" .. property, designValue)
	target[property] = scaled(designValue, factor, property)
end

local cameraConnection: RBXScriptConnection? = nil
local function watchCamera()
	if cameraConnection then
		cameraConnection:Disconnect()
	end
	local camera = workspace.CurrentCamera
	if camera then
		cameraConnection = camera:GetPropertyChangedSignal("ViewportSize"):Connect(refresh)
	end
	refresh()
end
workspace:GetPropertyChangedSignal("CurrentCamera"):Connect(watchCamera)
GuiService:GetPropertyChangedSignal("ViewportDisplaySize"):Connect(refresh)
watchCamera()

return ScreenScale

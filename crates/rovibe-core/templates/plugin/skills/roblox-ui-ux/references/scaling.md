# Scaling and layouts that cannot overlap

## Contents

- Why the usual ways fail
- The method: design pixels and one factor
- Text sizes
- Room on the smallest screen
- Layouts to copy
- Text that must fit
- Around Roblox's own interface
- Repairing an existing interface
- Test on real screen sizes

## Why the usual ways fail

| Usual way | What happens |
|---|---|
| Pixels only (`UDim2.fromOffset`) | Right on the author's screen, huge on a phone, tiny in 4K |
| `Scale` only | Boxes stretch with the screen's shape; margins and corners don't follow |
| `TextScaled` everywhere | Each label picks its own size from its box and its length: ten labels, ten sizes. It also ignores the player's text size setting [R4] |
| `UIScale` = screen / 1080 | On a phone everything becomes 0.36 times the size: unreadable. And developers keep reporting wrong sizes when it is combined with `AutomaticSize` [D1] |

## The method: design pixels and one factor

1. Copy [ScreenScale.luau](../assets/ScreenScale.luau) (relative to this book's folder) into the game's client code, unless
   the game already has a module that does this.
2. Design in pixels **for 1920×1080**, and call `ScreenScale.attach(screenGui)` once for each ScreenGui.
3. The module multiplies every pixel value by one factor and does it again when the screen changes:

| Screen | Factor | Body text (24) | Button (74 high) |
|---|---|---|---|
| Phone, 844×390 | 0.6 (the floor) | 14 px | 44 px |
| Tablet, 1180×820 | 0.61 | 15 px | 45 px |
| Computer, 1920×1080 | 1 | 24 px | 74 px |
| TV, 1920×1080 | 1.25 | 30 px | 93 px |
| Monitor, 3840×2160 | 2 | 48 px | 148 px |

Use `Scale` for the **place** of a block on the screen (its corner, its centre, its share of the width) and design pixels
for what is **inside** it (text, padding, gaps, buttons). `AnchorPoint` always matches the corner a block is attached to.

- Code that changes a size later in an attached ScreenGui uses `ScreenScale.set(frame, "Size", …)`, in design pixels.
- Movement: animate `Position` with `Scale` values, or a `UIScale` for a press or a pop (on a box of fixed size).
- With Vide, Fusion or React, do not attach. Put the factor in a source or state updated by `ScreenScale.changed`, and
  write sizes as `px(24)`. A game that already styles with `StyleSheet` can change its tokens with `StyleQuery` instead [R3].
- `BillboardGui` and `SurfaceGui` are not screens: size a billboard in studs (`Scale`) with a `UISizeConstraint` so its
  text stays readable from the distance it is meant for, and set `MaxDistance`.

## Text sizes

Five roles, in design pixels, in the theme module. Nothing else in the code sets a `TextSize`.

| Role | Size | For |
|---|---|---|
| caption | 21 | timers, small notes. The smallest text allowed |
| body | 24 | descriptions, list rows |
| button | 28 | buttons, tabs, prices |
| heading | 36 | names of sections, important numbers |
| title | 52 | the screen's title |

With ScreenScale, the caption is 12.6 px on a phone, 21 px at 1080p and 26 px on a TV. The 18 px (computer) and 26 px (TV)
minimums are Xbox's accessibility guideline [X1]; 12 px on a phone is this book's floor (Roblox's own is 9 [R1]).
A longer text is a reason to cut words or let the box grow, never to go under the caption size.

Use `TextSize`, not `TextScaled`: it is regular from one label to the next, and Roblox enlarges it for players who ask for larger text [R4].
That is one more reason for boxes to grow. Only exception: a short text inside a fixed shape (a number in a round badge), with a
`UITextSizeConstraint` (minimum 21, maximum its role's size).

## Room on the smallest screen

At a factor of 0.6, a small phone (667×375) holds only about **1100×520 design pixels** below the top bar, not 1920×1080 (and a phone held upright is only 650 wide). So:

- a panel takes a share of the screen with a maximum, and its content scrolls;
- a HUD shows less on a phone (icons without labels, secondary buttons in one menu), but no feature disappears;
- count your rows: at 74 px each plus gaps, five fit on a phone, not nine.

## Layouts to copy

`theme` is the game's theme module; colours come from it. All sizes are design pixels.

**A panel that fits everywhere**: 90 % of a phone, never larger than 1100×720 on a computer.

```lua
local panel = Instance.new("Frame")
panel.AnchorPoint = Vector2.new(0.5, 0.5)
panel.Position = UDim2.fromScale(0.5, 0.5)
panel.Size = UDim2.fromScale(0.9, 0.88)

local limit = Instance.new("UISizeConstraint")
limit.MaxSize = Vector2.new(1100, 720)
limit.Parent = panel

local column = Instance.new("UIListLayout") -- header, content, footer: they cannot overlap
column.FillDirection = Enum.FillDirection.Vertical
column.HorizontalFlex = Enum.UIFlexAlignment.Fill
column.SortOrder = Enum.SortOrder.LayoutOrder
column.Padding = UDim.new(0, 16)
column.Parent = panel

local content = Instance.new("ScrollingFrame") -- takes the height the header and footer leave
content.LayoutOrder = 2
content.Size = UDim2.fromScale(1, 0)
content.CanvasSize = UDim2.new()
content.AutomaticCanvasSize = Enum.AutomaticSize.Y
content.ScrollingDirection = Enum.ScrollingDirection.Y
content.BackgroundTransparency = 1
content.Parent = panel

local grow = Instance.new("UIFlexItem")
grow.FlexMode = Enum.UIFlexMode.Fill
grow.Parent = content
```

**A row whose texts cannot touch**: the name takes the room that is left and wraps; the price keeps its own width.

```lua
local row = Instance.new("Frame")
row.Size = UDim2.new(1, 0, 0, 74)
row.AutomaticSize = Enum.AutomaticSize.Y -- grows when the name wraps

local line = Instance.new("UIListLayout")
line.FillDirection = Enum.FillDirection.Horizontal
line.VerticalAlignment = Enum.VerticalAlignment.Center
line.SortOrder = Enum.SortOrder.LayoutOrder
line.Padding = UDim.new(0, 16)
line.Parent = row

local name = Instance.new("TextLabel")
name.LayoutOrder = 1
name.Size = UDim2.new()
name.AutomaticSize = Enum.AutomaticSize.Y
name.TextWrapped = true
name.TextXAlignment = Enum.TextXAlignment.Left
name.TextSize = theme.text.body
name.Parent = row

local fill = Instance.new("UIFlexItem")
fill.FlexMode = Enum.UIFlexMode.Fill
fill.Parent = name

local price = Instance.new("TextLabel")
price.LayoutOrder = 2
price.AutomaticSize = Enum.AutomaticSize.XY
price.TextSize = theme.text.button
price.Parent = row
```

**A HUD whose sides cannot meet**: one row across the screen, three groups in it.

```lua
local top = Instance.new("Frame")
top.Size = UDim2.fromScale(1, 0)
top.AutomaticSize = Enum.AutomaticSize.Y
top.BackgroundTransparency = 1

local spread = Instance.new("UIListLayout")
spread.FillDirection = Enum.FillDirection.Horizontal
spread.HorizontalFlex = Enum.UIFlexAlignment.SpaceBetween
spread.Wraps = true -- a narrow screen moves a group below instead of over
spread.Padding = UDim.new(0, 24)
spread.Parent = top
-- children: left group, centre group, right group, each with AutomaticSize.XY and its own UIListLayout
```

**A grid**: `UIGridLayout` with a fixed `CellSize` in design pixels (for example 180×220) in a scrolling frame. The number of columns follows the
width by itself. Do not compute columns by hand.

## Text that must fit

In this order:

1. **Shorten the words.** "Buy" beats "Purchase this item".
2. **Format numbers**: `1.2K`, `34.5M`. One function for the whole game.
3. **Let the box grow** (`AutomaticSize` with `TextWrapped`) when the layout can take it.
4. **Cut with an ellipsis** (`TextTruncate = Enum.TextTruncate.AtEnd`) for what the player did not write or can read elsewhere: another
   player's name, a long title. Never a price, a button or an instruction.

Two texts at the same place at different times (a combo and a warning) share one slot that shows one at a time, or one list that pushes the older
one up. A pop-up hides the HUD behind it (a dimmed background or `Enabled = false`): two layers of text are never read together.

Text directly over the 3D world changes background all the time: give it a backing (a soft dark or light patch of the game's material) or a
shadow (`UIShadow` with `Mode = Text`). A text stroke is accepted here, because it is there to read the text and not to decorate a box.

## Around Roblox's own interface

- `ScreenGui.ScreenInsets = CoreUISafeInsets` (the default) keeps buttons away from the top bar and the camera notch. `None` is only for a
  background image without anything to press [R2].
- On touch screens the thumbstick is at the bottom left and the jump button at the bottom right: keep both free. Good places for thumbs are the
  sides, just above them [R6].
- Leaderboard, chat and backpack take room too: hide the ones the game does not use (`StarterGui:SetCoreGuiEnabled`), check the HUD with the
  others open.
- `ResetOnSpawn = false` on every ScreenGui whose state must survive a death.
- Which ScreenGui is on top is `DisplayOrder`: HUD, then menus, then pop-ups, then notifications. Write the numbers once, in the theme module.

## Repairing an existing interface

1. Run `studio_ui_check` on the three screens and keep the lists: that is the work to do.
2. Interface in pixels, made for a computer: attach ScreenScale. If it was drawn for another size than 1920×1080, change `REFERENCE`.
3. Interface in `Scale` with `TextScaled`: give each label its role's `TextSize`, and turn off `TextScaled`. If the mission is too small for that,
   add `UITextSizeConstraint` to labels and `UIAspectRatioConstraint` to icons and buttons.
4. Elements placed by hand that collide: put them in the same parent with a list. Moving one of them by a few pixels only moves the bug to another
   screen.
5. Run the checks again. A repair keeps the look of the interface unless the mission asks for a new one.

## Test on real screen sizes

`studio_ui_check` reads the screen of the play test at its current size. Change that size between two checks with Studio's device simulator, from the
Studio MCP's `execute_luau` in the **Edit** data model, play mode stopped, `studio` lock held [R5]:

```lua
local simulator = game:GetService("StudioDeviceSimulatorService")
return simulator:GetDeviceListAsync() -- the ids this Studio knows
```

```lua
local simulator = game:GetService("StudioDeviceSimulatorService")
simulator:SetDeviceAsync("iphone_16") -- an id from the list above, this one is an example
simulator:SetOrientationAsync(Enum.ScreenOrientation.LandscapeRight)
simulator:SetScalingModeAsync(Enum.DeviceSimulatorScalingMode.FitToWindow)
return simulator:GetResolutionAsync() -- make sure it changed
```

1. A phone in landscape (portrait too if the game allows it), then `studio_ui_check`.
2. A computer at 1920×1080, then `studio_ui_check`.
3. A TV from the list if there is one, else 3840×2160 with `SetResolutionAsync(3840, 2160)`, then `studio_ui_check`.
4. `simulator:StopSimulationAsync()`, always, even after an error: the user finds their Studio as they left it.

The first line of each answer gives the screen's size: if it did not change, the check does not count. If this Studio refuses the service, say so in the
report and ask the user for a screenshot of the device emulator rather than claiming the phone was checked.

Put the longest content on screen for these checks (a scenario or a few lines of `execute_luau` on the client), open each menu, and look at the pictures:
the tool sees rectangles, not beauty.

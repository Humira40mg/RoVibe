# Vide: screens that update by themselves

By centau, MIT (`centau/vide` 0.4.x), inspired by Solid. A screen is a function that returns instances;
properties given as functions are re-run when the sources they read change. No manual "update the label".
A game already on Fusion, React (roact) or plain instances keeps it: one UI library per game.

```luau
local vide = require(ReplicatedStorage.Packages.vide)
local create, source, derive, show = vide.create, vide.source, vide.derive, vide.show

local coins = source(0) -- read: coins(); write: coins(10)

local function CoinCounter()
	return create "TextLabel" {
		Size = UDim2.fromScale(0.2, 0.08),
		Position = UDim2.fromScale(0.02, 0.02),
		BackgroundTransparency = 1,
		TextScaled = true,
		Text = function() -- re-runs when coins changes
			return `{coins()} coins`
		end,
	}
end

local function Shop(props: { open: () -> boolean })
	return show(props.open, function()
		return create "Frame" {
			Size = UDim2.fromScale(0.5, 0.6),
			AnchorPoint = Vector2.new(0.5, 0.5),
			Position = UDim2.fromScale(0.5, 0.5),
			create "UICorner" { CornerRadius = UDim.new(0, 12) }, -- children: entries without a key
			create "TextButton" {
				Text = "Buy",
				Activated = function() -- events: a function under the event name
					coins(coins() - 10)
				end,
			},
		}
	end)
end

local open = source(false)
vide.mount(function()
	return create "ScreenGui" { ResetOnSpawn = false, CoinCounter(), Shop { open = open } }
end, Players.LocalPlayer.PlayerGui)
```

| Call | Use |
|---|---|
| `source(v)` | a value that can change: `s()` reads, `s(v)` writes |
| `derive(fn)` | a value computed from sources, cached |
| `effect(fn)` | side effect re-run when its sources change |
| `create "Class" { props, children }` | an instance |
| `show(source, component, fallback?)` | a part shown only while `source()` is truthy |
| `switch(source) { [value] = component }` | one of several parts |
| `indexes(source, fn)` / `values(source, fn)` | a list of parts from a table, by key or by value |
| `spring(source, period?, damping?)` | an animated value |
| `cleanup(fn)` | run when the part goes away |
| `mount(component, target)` | builds a tree; returns a function that destroys it |

Rules: read sources inside functions (`Text = function() return coins() end`), not once (`Text = coins()` never
updates); keep data in sources fed by the server (a remote updates `coins`), never read the UI to know the state;
check every screen with `studio_ui_check` (phone, computer, TV). Sizes, text roles, layouts and style: the `roblox-ui-ux` book. The
example above only shows Vide's syntax.

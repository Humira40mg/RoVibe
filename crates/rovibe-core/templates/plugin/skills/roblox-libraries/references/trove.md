# Trove: clean everything a thing created, at once

By Sleitnick (RbxUtil), MIT. A list of things to clean: connections are disconnected, instances destroyed,
functions called, threads cancelled, promises cancelled. One `trove:Clean()` when the round ends, the tool is
unequipped or the player leaves: no leaks (luauperf reports connections never disconnected).

```luau
local Trove = require(ReplicatedStorage.Packages.Trove)

local function startRound(map: Model)
	local trove = Trove.new()

	trove:Connect(RunService.Heartbeat, function(dt)
		-- per-frame work of this round only
	end)
	local arena = trove:Clone(map) -- destroyed by Clean()
	arena.Parent = workspace
	trove:Add(task.delay(120, endRound)) -- a thread: cancelled by Clean()
	trove:Add(function()
		print("round cleaned") -- a function: called by Clean()
	end)

	return trove -- the caller keeps it and calls trove:Clean() at the end
end
```

| Call | What it does |
|---|---|
| `Trove.new()` | a new trove |
| `trove:Add(thing, method?)` | tracks an Instance, connection, function, thread, table with `Destroy`/`Disconnect` (or `method`); returns it |
| `trove:Connect(signal, fn)` | connects and tracks the connection |
| `trove:Once(signal, fn)` | the same, once |
| `trove:Clone(instance)` | clones and tracks the clone |
| `trove:Construct(Class, ...)` | `Class.new(...)` and tracks the object |
| `trove:BindToRenderStep(name, priority, fn)` | client only; unbound by Clean() |
| `trove:AddPromise(promise)` | cancels the promise on Clean() |
| `trove:Extend()` | a child trove, cleaned with this one |
| `trove:AttachToInstance(instance)` | Clean() when the instance is destroyed |
| `trove:Remove(thing)` | cleans one thing now and stops tracking it |
| `trove:Clean()` / `trove:Destroy()` | cleans everything (the trove can be reused after Clean) |

One trove per lifetime (a round, a character, an open menu), owned by the code that starts that lifetime.

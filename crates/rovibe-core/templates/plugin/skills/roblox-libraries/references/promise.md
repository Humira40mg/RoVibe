# Promise: waiting, retrying and timing out without bugs

By evaera, MIT (`evaera/promise` 4.x). A Promise is a piece of async work that resolves or rejects once. It
replaces hand-written `pcall` + `task.wait` loops and threads nobody can cancel.

```luau
local Promise = require(ReplicatedStorage.Packages.Promise)

-- Wrap a call that yields or errors.
local function getPrice(id: number)
	return Promise.new(function(resolve, reject, onCancel)
		local ok, info = pcall(MarketplaceService.GetProductInfo, MarketplaceService, id, Enum.InfoType.Product)
		if ok then resolve(info.PriceInRobux) else reject(info) end
	end)
end

getPrice(123)
	:timeout(10)                                   -- rejects after 10 s
	:andThen(function(price) label.Text = `{price} R$` end)
	:catch(function(err) warn("price failed:", tostring(err)) end)

-- Retry 3 times, 2 s apart.
Promise.retryWithDelay(getPrice, 3, 2, 123)

-- In code that may yield: get the value directly.
local ok, price = getPrice(123):await()           -- never errors; ok is false on failure
```

| Call | Use |
|---|---|
| `Promise.new(function(resolve, reject, onCancel) … end)` | wrap work |
| `Promise.resolve(v)` / `Promise.reject(e)` | an already finished promise |
| `Promise.try(fn, ...)` | run `fn` now; an error becomes a rejection |
| `Promise.promisify(fn)` | turns a yielding function into one that returns a promise |
| `Promise.delay(s)` | resolves after `s` seconds |
| `Promise.all({...})` / `Promise.allSettled` / `Promise.race` / `Promise.any` | several at once |
| `Promise.retry(fn, times, ...)` / `Promise.retryWithDelay(fn, times, seconds, ...)` | retries |
| `p:andThen(ok, fail?)` / `p:catch(fn)` / `p:finally(fn)` | chain |
| `p:timeout(s)` | reject when too slow |
| `p:cancel()` | stop it (runs `onCancel`, cancels chained promises) |
| `p:await()` → `ok, ...` / `p:expect()` → `...` or error | yield for the result |

Rules: always end a chain with `:catch` (an unhandled rejection only warns); cancel what belongs to something that
is gone (`trove:AddPromise(p)`); do not `:await()` inside a `RunService` callback.

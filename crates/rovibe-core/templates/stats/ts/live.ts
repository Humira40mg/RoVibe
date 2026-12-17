// RoVibe live stats: this game's own numbers (players online, sessions, new players, retention,
// funnels, events, economy), computed by RoVibe from what the servers record here.
// Added by RoVibe (`rovibe stats instrument`). RoVibe keeps this file up to date: when it ships a newer
// VERSION, it replaces this file (and live-auto) in the game's code. Do not edit it: edits would be lost.
//
// Every server appends its batches every DURABLE_SECONDS to the data store `RoVibeLive`, one entry per
// hour and shard (`h-<UTC hour>-s<shard>-p<part>`): always written, so RoVibe can stay closed all day
// and read the day's entries in a few seconds when it opens. While RoVibe is open, each batch also goes
// at once to the MemoryStore queue `RoVibeLive`, so its numbers are seconds old. Nothing is recorded
// until RoVibe has read this game once, nor once RoVibe has been away two weeks. In Studio, batches are
// printed instead. See Live.luau for the details; the game's code goes through `stats`, not this file.

import {
	AssetService,
	DataStoreService,
	HttpService,
	MarketplaceService,
	MemoryStoreService,
	Players,
	RunService,
	ScriptContext,
} from "@rbxts/services";

const VERSION = 5;
const NAME = "RoVibeLive"; // queue, sorted map and data store name (RoVibe reads these)
const FLUSH_SECONDS = 10;
const IDLE_FLUSH_SECONDS = 60;
const DURABLE_SECONDS = 60;
const SHARDS = 8;
const MAX_ENTRY_BYTES = 200000;
const QUEUE_TTL = 3600;
const CONSUMER_FRESH = 60;
const CONSUMER_CHECK_SECONDS = 20;
const MAX_EVENTS_PER_ITEM = 150;
const MAX_BUFFERED = 20000;
const PLACES_EVERY = 60; // the game's places go in one batch out of this many (and in the first one)

const inStudio = RunService.IsStudio();
const server = game.JobId !== "" ? game.JobId : "studio";
// Not in Studio: an unpublished place cannot open data stores (and nothing is sent from Studio).
const queue = inStudio ? undefined : MemoryStoreService.GetQueue(NAME);
const map = inStudio ? undefined : MemoryStoreService.GetSortedMap(NAME);
const store = inStudio ? undefined : DataStoreService.GetDataStore(NAME);

type Batch = Record<string, unknown>;
let shard = 0;
for (let i = 1; i <= server.size(); i++) shard = (shard * 31 + (string.byte(server, i)[0] ?? 0)) % 1000003;
shard %= SHARDS;

let events: unknown[][] = [];
let pending: string[] = [];
const parts = new Map<string, number>();
let seq = 0;
let dropped = 0;
let lastSent = 0;
let lastDurable = os.time();
let mode: "off" | "open" | "closed" = "off";
const warned = new Set<string>();
const sessions = new Map<number, number>();
let places: [number, string][] | undefined; // every place of the game: RoVibe tells which send nothing

function warnOnce(message: string) {
	if (!warned.has(message)) {
		warned.add(message);
		warn(`[RoVibe live] ${message}`);
	}
}

const now = () => math.floor(DateTime.now().UnixTimestampMillis / 100) / 10;

/** One event: [kind, time, userId, ...]. Kinds: s (with the place a teleported player came from), e (with its start), c, o, f, $, p, x (a script error, counted), fb, fr, fd (see Live.luau). */
function push(event: unknown[]) {
	if (mode === "off" && !inStudio) return;
	if (events.size() >= MAX_BUFFERED) {
		events.remove(0);
		dropped += 1;
	}
	events.push(event);
}

export function record(kind: string, userId: number, ...rest: unknown[]) {
	push([kind, now(), userId, ...rest]);
}

/** The place a player was teleported from, when they came from another server of this game (lobby → match):
 * RoVibe then continues their session instead of counting a new one (and the lobby's short stay is not a bounce). */
// Robux. Game passes bought in the game are seen by live-auto. Developer products go through the
// game's own ProcessReceipt, so wrap it once:
//   MarketplaceService.ProcessReceipt = purchases((receipt) => { ... });
// (or call receipt(info) after granting). A receipt Roblox retries is counted once.
const items = new Map<string, { name: string; price?: number }>();

function itemInfo(id: number, infoType: Enum.InfoType): { name: string; price?: number } {
	const key = `${infoType.Name}:${id}`;
	const known = items.get(key);
	if (known) return known;
	const [ok, info] = pcall(() => MarketplaceService.GetProductInfo(id, infoType));
	const found: { name: string; price?: number } = { name: tostring(id) };
	if (ok && typeIs(info, "table")) {
		const t = info as unknown as { Name?: string; PriceInRobux?: number };
		if (t.Name !== undefined) found.name = tostring(t.Name);
		found.price = t.PriceInRobux;
		items.set(key, found);
	}
	return found;
}

export function receipt(info: ReceiptInfo) {
	if (info.CurrencyType !== Enum.CurrencyType.Robux) return;
	const t = now();
	// Looking the name up yields: not inside the game's ProcessReceipt.
	task.spawn(() => {
		push(["r", t, info.PlayerId, info.CurrencySpent, "product", info.ProductId, itemInfo(info.ProductId, Enum.InfoType.Product).name, tostring(info.PurchaseId)]);
	});
}

/** Wraps the game's ProcessReceipt: what it grants is counted, what it returns is unchanged. */
export function purchases(handler: (info: ReceiptInfo) => Enum.ProductPurchaseDecision) {
	return (info: ReceiptInfo): Enum.ProductPurchaseDecision => {
		const decision = handler(info);
		if (decision === Enum.ProductPurchaseDecision.PurchaseGranted) pcall(receipt, info);
		return decision;
	};
}

export function passBought(player: Player, passId: number, purchased: boolean) {
	if (!purchased) return;
	const t = now();
	task.spawn(() => {
		const info = itemInfo(passId, Enum.InfoType.GamePass);
		push(["r", t, player.UserId, info.price ?? 0, "pass", passId, info.name]);
	});
}

function teleportedFrom(player: Player): number | undefined {
	const [ok, data] = pcall(() => player.GetJoinData());
	if (!ok || !typeIs(data, "table")) return undefined;
	const join = data as { SourcePlaceId?: unknown; SourceGameId?: unknown };
	const place = typeIs(join.SourcePlaceId, "number") ? join.SourcePlaceId : undefined;
	const universe = typeIs(join.SourceGameId, "number") ? join.SourceGameId : undefined;
	if (place === undefined || place === 0 || (universe !== undefined && universe !== game.GameId)) return undefined;
	return place;
}

export function joined(player: Player) {
	if (sessions.has(player.UserId)) return;
	const t = now();
	sessions.set(player.UserId, t);
	const from = teleportedFrom(player);
	push(from !== undefined ? ["s", t, player.UserId, from] : ["s", t, player.UserId]);
}

export function left(player: Player) {
	const start = sessions.get(player.UserId);
	if (start === undefined) return;
	sessions.delete(player.UserId);
	record("e", player.UserId, start);
}

function batches(): Batch[] {
	const out: Batch[] = [];
	const t = now();
	do {
		const chunk = events.filter((_, i) => i < MAX_EVENTS_PER_ITEM);
		events = events.filter((_, i) => i >= MAX_EVENTS_PER_ITEM);
		seq += 1;
		const b: Batch = { v: VERSION, s: server, n: seq, t, pl: game.PlaceId, pv: game.PlaceVersion, p: Players.GetPlayers().size(), e: chunk };
		if (dropped > 0) {
			b.d = dropped;
			dropped = 0;
		}
		if (places !== undefined && seq % PLACES_EVERY === 1) b.u = places;
		out.push(b);
	} while (events.size() > 0);
	return out;
}

/** Appends the pending batches (one JSON per line) to this hour's entry of this server's shard. */
function saveDurable(force: boolean) {
	if (pending.size() === 0 || (!force && os.time() - lastDurable < DURABLE_SECONDS)) return;
	lastDurable = os.time();
	const data = pending.join("\n");
	const hour = os.date("!%Y%m%d%H", os.time());
	for (let attempt = 0; attempt < 10; attempt++) {
		const part = parts.get(hour) ?? 0;
		const key = `h-${hour}-s${shard}-p${part}`;
		let full = false;
		const [ok, err] = pcall(() =>
			store!.UpdateAsync(key, (old: unknown) => {
				if (!typeIs(old, "string")) return $tuple(data);
				if (old.size() + data.size() + 1 > MAX_ENTRY_BYTES) {
					full = true;
					return $tuple(undefined);
				}
				return $tuple(`${old}\n${data}`);
			}),
		);
		if (ok && !full) {
			pending = [];
			return;
		} else if (ok) {
			parts.set(hour, part + 1);
		} else {
			warnOnce(`record not saved (kept for the next try): ${tostring(err)}`);
			if (pending.size() > MAX_BUFFERED) {
				dropped += pending.size() - MAX_BUFFERED;
				pending = pending.filter((_, i) => i >= pending.size() - MAX_BUFFERED);
			}
			return;
		}
	}
}

function send(force: boolean) {
	const idle = events.size() === 0 && Players.GetPlayers().size() === 0;
	if (!force && idle && os.time() - lastSent < IDLE_FLUSH_SECONDS) return saveDurable(force);
	lastSent = os.time();
	if (inStudio) {
		for (const b of batches()) print(`[RoVibe live] batch ${b.n}: ${b.p} players, ${(b.e as unknown[]).size()} events`);
		return;
	}
	if (mode === "off") return;
	for (const b of batches()) {
		const json = HttpService.JSONEncode(b);
		if (mode === "open") {
			const [ok, err] = pcall(() => queue!.AddAsync(json, QUEUE_TTL));
			if (!ok) warnOnce(`queue: ${tostring(err)}`);
		}
		pending.push(json);
	}
	saveDurable(force);
}

/** Is RoVibe open? It writes `consumer` = the time of its last read into the sorted map. */
function checkConsumer() {
	if (inStudio) return;
	const [ok, value] = pcall(() => map!.GetAsync("consumer"));
	if (!ok) return;
	const last = tonumber(value);
	if (last === undefined) {
		mode = "off";
		events = [];
	} else mode = os.time() - last <= CONSUMER_FRESH ? "open" : "closed";
}

/** Called once by live-auto.server. */
/** The places of this game (a lobby, its match places...): RoVibe compares them with the places whose servers
 * send batches, as a place without this module loses its players' sessions. */
function listPlaces() {
	const list: [number, string][] = [];
	const [ok, err] = pcall(() => {
		const pages = AssetService.GetGamePlacesAsync();
		for (;;) {
			for (const place of pages.GetCurrentPage()) list.push([place.PlaceId, place.Name]);
			if (pages.IsFinished || list.size() >= 200) break;
			pages.AdvanceToNextPageAsync();
		}
	});
	if (ok) places = list;
	else warnOnce(`places of the game not listed: ${err}`);
}

/** Distinct script errors kept per batch; more are counted together. */
const MAX_ERROR_KINDS = 40;
/** Script errors of this server until the next batch: [message, script, first trace line, count]. */
let errors = new Map<string, [string, string, string, number]>();

function onError(message: string, trace: string, origin?: Instance) {
	let where = origin ? origin.GetFullName() : "?";
	let short = message.sub(1, 300);
	let key = `${where}|${short}`;
	const known = errors.get(key);
	if (known) {
		known[3] += 1;
		return;
	}
	let line = (trace.match("^[^\n]*")[0] as string | undefined) ?? "";
	if (errors.size() >= MAX_ERROR_KINDS) {
		key = "?|other errors";
		const other = errors.get(key);
		if (other) {
			other[3] += 1;
			return;
		}
		short = "other errors";
		where = "?";
		line = "";
	}
	errors.set(key, [short, where, line.sub(1, 200), 1]);
}

function pushErrors() {
	if (errors.size() === 0) return;
	const t = now();
	for (const [, e] of errors) push(["x", t, 0, e[0], e[1], e[2], e[3]]);
	errors = new Map();
}

export function start() {
	checkConsumer();
	ScriptContext.Error.Connect(onError);
	if (!inStudio) task.spawn(listPlaces);
	task.spawn(() => {
		let lastCheck = os.clock();
		for (;;) {
			task.wait(FLUSH_SECONDS);
			if (os.clock() - lastCheck >= CONSUMER_CHECK_SECONDS) {
				lastCheck = os.clock();
				checkConsumer();
			}
			pushErrors();
			send(false);
		}
	});
	game.BindToClose(() => {
		for (const player of Players.GetPlayers()) left(player);
		pushErrors();
		send(true);
	});
}

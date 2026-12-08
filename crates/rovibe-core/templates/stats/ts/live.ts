// RoVibe live stats: this game's own real-time numbers (players online, sessions, new players,
// retention, funnels, events, economy), seen in RoVibe about 15 seconds later.
// Added by RoVibe (`rovibe stats instrument`). RoVibe never rewrites this file.
//
// Every server keeps a small buffer and sends it every FLUSH_SECONDS to a MemoryStore queue, which
// RoVibe empties through Open Cloud. When RoVibe is not running (computer off), batches go to a
// DataStore instead, every BACKLOG_SECONDS, and RoVibe catches up when it starts again. Nothing is
// sent until RoVibe has read this game once, and nothing more once RoVibe has been away for two weeks
// (the mark RoVibe leaves when it reads expires). In Studio, batches are printed instead.
//
// The game's code does not call this file directly: `stats` and `live-auto.server` do.

import { DataStoreService, HttpService, MemoryStoreService, Players, RunService } from "@rbxts/services";

const VERSION = 1;
const NAME = "RoVibeLive"; // queue, sorted map and data store name (RoVibe reads these)
const FLUSH_SECONDS = 10;
const IDLE_FLUSH_SECONDS = 60;
const BACKLOG_SECONDS = 120;
const QUEUE_TTL = 3 * 24 * 3600;
const CONSUMER_FRESH = 60;
const CONSUMER_CHECK_SECONDS = 20;
const MAX_EVENTS_PER_ITEM = 150;
const MAX_BUFFERED = 20000;

const inStudio = RunService.IsStudio();
const server = game.JobId !== "" ? game.JobId : "studio";
// Not in Studio: an unpublished place cannot open data stores (and nothing is sent from Studio).
const queue = inStudio ? undefined : MemoryStoreService.GetQueue(NAME);
const map = inStudio ? undefined : MemoryStoreService.GetSortedMap(NAME);
const store = inStudio ? undefined : DataStoreService.GetDataStore(NAME);

type Batch = Record<string, unknown>;
let events: unknown[][] = [];
let backlog: Batch[] = [];
let seq = 0;
let dropped = 0;
let lastSent = 0;
let lastBacklog = os.time();
let mode: "off" | "queue" | "backlog" = "off";
const warned = new Set<string>();
const sessions = new Map<number, number>();

function warnOnce(message: string) {
	if (!warned.has(message)) {
		warned.add(message);
		warn(`[RoVibe live] ${message}`);
	}
}

const now = () => math.floor(DateTime.now().UnixTimestampMillis / 100) / 10;

/** One event: [kind, time, userId, ...]. Kinds: s, e (with its start), c, o, f, $, p (see Live.luau). */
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

export function joined(player: Player) {
	if (sessions.has(player.UserId)) return;
	const t = now();
	sessions.set(player.UserId, t);
	push(["s", t, player.UserId]);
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
		out.push(b);
	} while (events.size() > 0);
	return out;
}

function saveBacklog(force: boolean) {
	if (backlog.size() === 0 || (!force && os.time() - lastBacklog < BACKLOG_SECONDS)) return;
	const key = `b-${os.time()}-${server.gsub("-", "")[0].sub(1, 12)}-${seq}`;
	const items = backlog;
	const [ok, err] = pcall(() => store!.SetAsync(key, HttpService.JSONEncode(items)));
	if (ok) {
		backlog = [];
		lastBacklog = os.time();
	} else {
		warnOnce(`backlog not saved (kept for the next try): ${tostring(err)}`);
		if (backlog.size() > 2000) backlog = backlog.filter((_, i) => i >= backlog.size() - 1000);
	}
}

function send(force: boolean) {
	const idle = events.size() === 0 && Players.GetPlayers().size() === 0;
	if (!force && idle && os.time() - lastSent < IDLE_FLUSH_SECONDS) return;
	lastSent = os.time();
	if (inStudio) {
		for (const b of batches()) print(`[RoVibe live] batch ${b.n}: ${b.p} players, ${(b.e as unknown[]).size()} events`);
		return;
	}
	if (mode === "off") return;
	for (const b of batches()) {
		let sent = false;
		if (mode === "queue") [sent] = pcall(() => queue!.AddAsync(HttpService.JSONEncode(b), QUEUE_TTL));
		if (!sent) backlog.push(b);
	}
	saveBacklog(force);
}

/** Is RoVibe reading? It writes `consumer` = the time of its last read into the sorted map. */
function checkConsumer() {
	if (inStudio) return;
	const [ok, value] = pcall(() => map!.GetAsync("consumer"));
	if (!ok) return;
	const last = tonumber(value);
	if (last === undefined) {
		mode = "off";
		events = [];
	} else mode = os.time() - last <= CONSUMER_FRESH ? "queue" : "backlog";
}

/** Called once by live-auto.server. */
export function start() {
	checkConsumer();
	task.spawn(() => {
		let lastCheck = os.clock();
		for (;;) {
			task.wait(FLUSH_SECONDS);
			if (os.clock() - lastCheck >= CONSUMER_CHECK_SECONDS) {
				lastCheck = os.clock();
				checkConsumer();
			}
			send(false);
		}
	});
	game.BindToClose(() => {
		for (const player of Players.GetPlayers()) left(player);
		send(true);
	});
}

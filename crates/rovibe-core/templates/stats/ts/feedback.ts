// RoVibe player feedback: what players tell the game's developers (bug reports, suggestions, praise),
// read and answered in RoVibe (by you or by an agent), with an optional reward.
// Added by RoVibe (`rovibe stats instrument`). RoVibe keeps this file up to date with live.ts: do not
// edit it. The game's own code builds the player's side (a button, a form, how a reply is shown, what a
// reward gives) and calls this module; see Feedback.luau and the `rovibe-stats` skill.
//
//   submit(player, "bug", text)                      // kinds: bug, suggestion, praise, other
//   setRewards([{ name: "Coins", max: 500 }])
//   onReply((player, reply) => { /* show reply.text, give reply.reward; return false to keep it */ })

import { DataStoreService, HttpService, Players, RunService } from "@rbxts/services";
import { record } from "./live";

export const KINDS = ["bug", "suggestion", "praise", "other"];
const MAX_LENGTH = 500;
const COOLDOWN_SECONDS = 60;
const MAX_PER_HOUR = 5;
const CHECK_SECONDS = 60;

export interface Reward {
	name: string;
	amount: number;
}
export interface Reply {
	id: string;
	text: string;
	kind?: string;
	reward?: Reward;
}

const inStudio = RunService.IsStudio();
const store = inStudio ? undefined : DataStoreService.GetDataStore("RoVibeLive");
let handler: ((player: Player, reply: Reply) => boolean | void) | undefined;
let rewards: string | undefined;
let rewardsSent = 0;
const sent = new Map<number, number[]>();
const checking = new Set<number>();
const warned = new Set<string>();

function warnOnce(message: string) {
	if (!warned.has(message)) {
		warned.add(message);
		warn(`[RoVibe feedback] ${message}`);
	}
}

/** Sends a player's feedback to RoVibe: [true] when accepted, else [false, "empty" | "cooldown" | "too many"]. */
export function submit(player: Player, kind: string, text: string): [boolean, string?] {
	kind = kind.lower();
	if (!KINDS.includes(kind)) kind = "other";
	text = (text.match("^%s*(.-)%s*$")[0] as string | undefined) ?? "";
	text = text.sub(1, MAX_LENGTH);
	if (text === "") return [false, "empty"];
	const t = os.time();
	const recent = (sent.get(player.UserId) ?? []).filter((x) => t - x < 3600);
	if (recent.size() > 0 && t - recent[recent.size() - 1] < COOLDOWN_SECONDS) return [false, "cooldown"];
	if (recent.size() >= MAX_PER_HOUR) return [false, "too many"];
	recent.push(t);
	sent.set(player.UserId, recent);
	const id = HttpService.GenerateGUID(false).gsub("-", "")[0].lower();
	record("fb", player.UserId, id, kind, text, player.Name);
	if (inStudio) print(`[RoVibe feedback] ${player.Name} (${kind}): ${text}`);
	return [true];
}

/** What RoVibe (or an agent) may give with a reply; `max` caps the amount. */
export function setRewards(list: { name: string; max?: number; description?: string }[]) {
	rewards = HttpService.JSONEncode(list);
	rewardsSent = os.time();
	record("fr", 0, rewards);
}

function deliver(player: Player, reply: Reply): boolean {
	if (!handler) return false;
	const [ok, kept] = pcall(handler, player, reply);
	if (!ok) {
		warnOnce(`onReply failed: ${tostring(kept)}`);
		return false;
	}
	return kept !== false;
}

function check(player: Player) {
	if (!store || !handler || checking.has(player.UserId)) return;
	checking.add(player.UserId);
	const key = `fb-${player.UserId}`;
	const [ok, waiting] = pcall(() => store.GetAsync(key)[0]);
	if (ok && typeIs(waiting, "table") && (waiting as unknown[]).size() > 0) {
		let taken: defined[] = [];
		const [took] = pcall(() =>
			store.UpdateAsync(key, (old: unknown) => {
				taken = typeIs(old, "table") ? (old as defined[]) : [];
				return $tuple([] as defined[]);
			}),
		);
		if (took) {
			const back: defined[] = [];
			for (const r of taken) {
				const x = r as Partial<Reply>;
				if (typeIs(x, "table") && typeIs(x.text, "string") && player.Parent === Players) {
					const reply: Reply = { id: tostring(x.id), text: x.text, kind: x.kind, reward: x.reward };
					if (deliver(player, reply)) record("fd", player.UserId, reply.id);
					else back.push(r);
				} else back.push(r);
			}
			if (back.size() > 0) {
				pcall(() =>
					store.UpdateAsync(key, (old: unknown) => {
						const all: defined[] = typeIs(old, "table") ? [...(old as defined[])] : [];
						for (const r of back) all.push(r);
						return $tuple(all);
					}),
				);
			}
		}
	}
	checking.delete(player.UserId);
}

/** The game's handler for replies (show the text, give the reward); return false to keep one for later. */
export function onReply(f: (player: Player, reply: Reply) => boolean | void) {
	handler = f;
	for (const player of Players.GetPlayers()) task.spawn(check, player);
}

/** Called once by live-auto: looks for replies when a player joins and every CHECK_SECONDS. */
export function start() {
	Players.PlayerAdded.Connect((player) => {
		task.wait(5);
		check(player);
	});
	Players.PlayerRemoving.Connect((player) => sent.delete(player.UserId));
	task.spawn(() => {
		for (;;) {
			task.wait(CHECK_SECONDS);
			if (rewards !== undefined && os.time() - rewardsSent >= 600) {
				rewardsSent = os.time();
				record("fr", 0, rewards);
			}
			for (const player of Players.GetPlayers()) task.spawn(check, player);
		}
	});
}

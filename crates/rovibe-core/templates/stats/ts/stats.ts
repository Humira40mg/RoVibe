// RoVibe stats: the one place where this game sends analytics events to Roblox.
// Added by RoVibe (`rovibe stats instrument`). Edit the lists below; RoVibe never rewrites this file.
//
// Sessions, players online, retention and playtime are measured by `live` (next to this file):
// do not log those again. Log what only this game knows. Every call goes to Roblox's analytics
// (daily) and to RoVibe's live stats (seconds). Events are sent from the server, in published games
// only; in Studio they are printed instead. See the `rovibe-stats` skill.

import { AnalyticsService, RunService } from "@rbxts/services";
import { record } from "./live";

/** Every custom event name, declared once (Roblox keeps at most 100 per game). */
export const EVENTS: string[] = [
	// "BossDefeated",
];

/** Onboarding funnel: what a new player does first, in order. Step 1 is logged on join. */
export const ONBOARDING: string[] = [
	"Joined",
	// "SpawnedIn", "FirstMove", "TutorialDone",
];

/** Other funnels a player can go through many times: name → ordered steps. */
export const FUNNELS: Record<string, string[]> = {
	// Shop: ["Opened", "ItemViewed", "PurchasePrompted", "Bought"],
};

const inStudio = RunService.IsStudio();
const warned = new Set<string>();

function warnOnce(message: string) {
	if (!warned.has(message)) {
		warned.add(message);
		warn(`[RoVibe stats] ${message}`);
	}
}

function send(what: string, call: () => void) {
	if (inStudio) {
		print(`[RoVibe stats] ${what}`);
		return;
	}
	const [ok, err] = pcall(call);
	if (!ok) warnOnce(`${what} failed: ${tostring(err)}`);
}

/** A custom event; `value` defaults to 1. */
export function event(player: Player, name: string, value = 1, fields?: Record<string, unknown>) {
	if (!EVENTS.includes(name)) return warnOnce(`event "${name}" is not declared in EVENTS: not sent`);
	record("c", player.UserId, name, value);
	send(`event ${player.Name} ${name} = ${value}`, () => AnalyticsService.LogCustomEvent(player, name, value, fields));
}

/** One step of the onboarding funnel, by name. */
export function onboarding(player: Player, stepName: string) {
	const step = ONBOARDING.indexOf(stepName) + 1;
	if (step === 0) return warnOnce(`onboarding step "${stepName}" is not in ONBOARDING: not sent`);
	record("o", player.UserId, step, stepName);
	send(`onboarding ${player.Name} ${step} ${stepName}`, () =>
		AnalyticsService.LogOnboardingFunnelStepEvent(player, step, stepName),
	);
}

/** One step of a recurring funnel; `sessionId` ties the steps of one attempt together. */
export function funnel(player: Player, name: string, sessionId: string, stepName: string) {
	const step = (FUNNELS[name] ?? []).indexOf(stepName) + 1;
	if (step === 0) return warnOnce(`funnel step "${stepName}" of "${name}" is not in FUNNELS: not sent`);
	record("f", player.UserId, name, step, stepName, sessionId);
	send(`funnel ${player.Name} ${name} ${step} ${stepName}`, () =>
		AnalyticsService.LogFunnelStepEvent(player, name, sessionId, step, stepName),
	);
}

/** In-game currency earned (`balance` after the change). */
export function earn(player: Player, currency: string, amount: number, balance: number, transactionType = "Gameplay", sku?: string) {
	record("$", player.UserId, "+", currency, amount, balance, transactionType);
	send(`economy ${player.Name} Source ${amount} ${currency}`, () =>
		AnalyticsService.LogEconomyEvent(player, Enum.AnalyticsEconomyFlowType.Source, currency, amount, balance, transactionType, sku),
	);
}

/** In-game currency spent. */
export function spend(player: Player, currency: string, amount: number, balance: number, transactionType = "Gameplay", sku?: string) {
	record("$", player.UserId, "-", currency, amount, balance, transactionType);
	send(`economy ${player.Name} Sink ${amount} ${currency}`, () =>
		AnalyticsService.LogEconomyEvent(player, Enum.AnalyticsEconomyFlowType.Sink, currency, amount, balance, transactionType, sku),
	);
}

/** Progress along a path of levels. */
export function progress(player: Player, path: string, level: number, status: "start" | "complete" | "fail", levelName?: string) {
	record("p", player.UserId, path, level, status);
	send(`progress ${player.Name} ${path} ${level} ${status}`, () => {
		if (status === "start") AnalyticsService.LogProgressionStartEvent(player, path, level, levelName);
		else if (status === "complete") AnalyticsService.LogProgressionCompleteEvent(player, path, level, levelName);
		else AnalyticsService.LogProgressionFailEvent(player, path, level, levelName);
	});
}

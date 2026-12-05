// RoVibe stats: starts the onboarding funnel for every player (step 1 of ONBOARDING).
// Added by RoVibe; Roblox only counts the first time a player reaches a step.
import { Players } from "@rbxts/services";
import { ONBOARDING, onboarding } from "./stats";

const joined = (player: Player) => onboarding(player, ONBOARDING[0]);
Players.PlayerAdded.Connect(joined);
for (const player of Players.GetPlayers()) task.spawn(joined, player);

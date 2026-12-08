// RoVibe live stats: sessions and players online, for every player, from the first published server.
// Added by RoVibe; see live.ts.
import { Players } from "@rbxts/services";
import { joined, left, start } from "./live";

Players.PlayerAdded.Connect(joined);
Players.PlayerRemoving.Connect(left);
for (const player of Players.GetPlayers()) joined(player);
start();

// RoVibe live stats: sessions and players online, for every player, from the first published server;
// replies to players' feedback (feedback.ts).
// Added by RoVibe; see live.ts.
import { Players } from "@rbxts/services";
import { joined, left, start } from "./live";
import { start as startFeedback } from "./feedback";

Players.PlayerAdded.Connect(joined);
Players.PlayerRemoving.Connect(left);
for (const player of Players.GetPlayers()) joined(player);
start();
startFeedback();

// RoVibe live stats: sessions and players online, for every player, from the first published server;
// game passes bought in the game; replies to players' feedback (feedback.ts).
// Added by RoVibe; see live.ts.
import { MarketplaceService, Players } from "@rbxts/services";
import { joined, left, passBought, start } from "./live";
import { start as startFeedback } from "./feedback";

Players.PlayerAdded.Connect(joined);
Players.PlayerRemoving.Connect(left);
MarketplaceService.PromptGamePassPurchaseFinished.Connect(passBought);
for (const player of Players.GetPlayers()) joined(player);
start();
startFeedback();

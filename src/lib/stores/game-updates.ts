import { listGameUpdates, type GameUpdate } from "../services/game-updates";
import { createResource, derivedData } from "./resource";

export const gameUpdates = createResource<GameUpdate[]>([], listGameUpdates);

// Updates belong to one installed copy, so every view matches them by game id only.
export const gameUpdatesByGameId = derivedData(gameUpdates, (data) => new Map(data.map((update) => [update.gameId, update])));

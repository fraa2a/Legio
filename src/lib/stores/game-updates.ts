import { listGameUpdates, type GameUpdate } from "../services/game-updates";
import { createResource, derivedData } from "./resource";

export const gameUpdates = createResource<GameUpdate[]>([], listGameUpdates);

export const gameUpdatesByGameId = derivedData(gameUpdates, (data) => {
  const index = new Set<string>();
  for (const update of data) index.add(update.gameId);
  return index;
});

export const gameUpdatesBySteamAppId = derivedData(gameUpdates, (data) => {
  const index = new Set<number>();
  for (const update of data) index.add(update.steamAppId);
  return index;
});

import { derived } from "svelte/store";
import { listGameUpdates, type GameUpdate } from "../services/game-updates";
import { createResource } from "./resource";

export const gameUpdates = createResource<GameUpdate[]>([], listGameUpdates);

export const gameUpdatesByGameId = derived(gameUpdates, (state) => {
  const index = new Set<string>();
  for (const update of state.data) index.add(update.gameId);
  return index;
});

export const gameUpdatesBySteamAppId = derived(gameUpdates, (state) => {
  const index = new Set<number>();
  for (const update of state.data) index.add(update.steamAppId);
  return index;
});

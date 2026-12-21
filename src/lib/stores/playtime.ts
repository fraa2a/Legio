import { derived, get } from "svelte/store";
import { recentGames } from "../features/home/home-model";
import { getPlaytimeSummaries, getRecentGameIds, type PlaytimeSummary } from "../services/playtime";
import type { Game } from "../services/local-state";
import { games } from "./games";
import { hasRunningGame } from "./launch";
import { createResource, derivedData } from "./resource";
import { notifyResourceErrors } from "./resource-notifications";
import { windowActive } from "./window-activity";

export const recentGameIds = createResource<string[]>([], getRecentGameIds);
export const playtime = createResource<PlaytimeSummary[]>([], getPlaytimeSummaries);

export const playtimeByGame = derivedData(
  playtime,
  (data) => new Map<string, PlaytimeSummary>(data.map((summary) => [summary.gameId, summary])),
);

// Shared recent-games projection memoized on underlying data references so Home, Sidebar,
// and ambient background do not recompute on status-only resource transitions.
let lastGames: Game[] | null = null;
let lastPlaytime: PlaytimeSummary[] | null = null;
let lastRecentIds: string[] | null = null;
let lastRecentList: ReturnType<typeof recentGames> = [];

export const recentGamesList = derived(
  [games, playtime, recentGameIds],
  ([$games, $playtime, $recentGameIds]) => {
    if ($games.data !== lastGames || $playtime.data !== lastPlaytime || $recentGameIds.data !== lastRecentIds) {
      lastGames = $games.data;
      lastPlaytime = $playtime.data;
      lastRecentIds = $recentGameIds.data;
      lastRecentList = recentGames($games.data, $playtime.data, $recentGameIds.data);
    }
    return lastRecentList;
  },
);

// Refresh playtime and recent games when a game session starts or finishes.
let wasRunning = false;
hasRunningGame.subscribe((running) => {
  if (running !== wasRunning) {
    wasRunning = running;
    void playtime.reload();
    void recentGameIds.reload();
  }
});

// Polls live playtime only while the window is active and at least one game is running.
export function startActivePlaytimeRefresh(intervalMilliseconds = 30000): () => void {
  let timer: ReturnType<typeof setInterval> | null = null;
  const sync = (): void => {
    if (timer !== null) {
      clearInterval(timer);
      timer = null;
    }
    if (get(windowActive) && get(hasRunningGame)) {
      timer = setInterval(() => void playtime.load(), intervalMilliseconds);
    }
  };
  const stopActive = windowActive.subscribe(sync);
  const stopRunning = hasRunningGame.subscribe(sync);
  return () => {
    stopActive();
    stopRunning();
    if (timer !== null) clearInterval(timer);
  };
}

notifyResourceErrors(playtime, "Impossibile leggere il tempo di gioco.");
notifyResourceErrors(recentGameIds, "Impossibile leggere i giochi recenti.");

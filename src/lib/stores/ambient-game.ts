import { derived } from "svelte/store";
import { activeSection, selectedGameId, selectedStoreGame } from "./navigation";
import { games } from "./games";
import { recentGamesList } from "./playtime";

// The Steam app whose artwork colors the ambient background: the open game page, the last
// played game on the home, otherwise none.
export const ambientSteamAppId = derived(
  [activeSection, selectedGameId, selectedStoreGame, games, recentGamesList],
  ([$section, $gameId, $storeGame, $games, $recent]): number | null => {
    if ($section === "store") return $storeGame?.steamAppId ?? null;
    if ($section === "library") return $gameId === null ? null : $games.data.find((game) => game.id === $gameId)?.steamAppId ?? null;
    if ($section === "home") return $recent[0]?.game.steamAppId ?? null;
    return null;
  },
);

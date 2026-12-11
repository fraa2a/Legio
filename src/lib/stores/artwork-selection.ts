import { derived } from "svelte/store";
import { describeApplicationError, logApplicationEvent } from "../services/application-log";
import { invoke } from "../services/invoke";
import { games } from "./games";
import { activeSection, selectedGameId, selectedStoreGame } from "./navigation";

export function startArtworkSelectionTracking(): () => void {
  let desired: number | null = null;
  let sent: number | null | undefined;
  let running = false;
  let stopped = false;
  async function deliver(): Promise<void> {
    if (running) return;
    running = true;
    try {
      while (desired !== sent) {
        const appId = desired;
        try { await invoke("set_artwork_game", { steamAppId: appId }); }
        catch (error: unknown) { logApplicationEvent("warn", "command_error", `Artwork selection update unavailable: ${describeApplicationError(error)}`); }
        sent = appId;
      }
    } finally { running = false; }
  }
  const selected = derived([activeSection, selectedStoreGame, selectedGameId, games], ([section, store, gameId, library]) => section === "store" ? store?.steamAppId ?? null : section === "library" ? library.data.find(game => game.id === gameId)?.steamAppId ?? null : null);
  const unsubscribe = selected.subscribe(appId => { if (stopped) return; desired = appId; void deliver(); });
  return () => { stopped = true; unsubscribe(); desired = null; void deliver(); };
}

import { getModProfileSize, type ModProfile } from "../../services/modding";
import {
  bindGame,
  ensureCatalog,
  loadModdableGames,
  loadOnce,
  modLaunchStatus,
  modProfiles,
  modUpdates,
} from "../../stores/modding";
import { setLeaveGuard } from "../../stores/navigation";
import { toMessage } from "../../utils/errors";

/** Measures a mod profile's disk usage with cancellation when the profile changes. */
export function trackProfileSize(
  profileId: string | null,
  onSize: (bytes: number | null) => void,
): () => void {
  if (profileId === null) {
    onSize(null);
    return () => {};
  }
  let cancelled = false;
  getModProfileSize(profileId).then(
    (bytes) => { if (!cancelled) onSize(bytes); },
    (error: unknown) => {
      console.warn("Could not measure the mod profile", error);
      if (!cancelled) onSize(null);
    },
  );
  return () => { cancelled = true; };
}

/** Coordinates moddable-game loading, leave guard, auto-binding, and catalog/profile sync. */
export function createGameModsLifecycle(
  getGameId: () => string,
  options: {
    isDirty: () => boolean;
    onDiscardRequest: (proceed: () => void) => void;
    onBindError: (message: string) => void;
  },
) {
  let autoBindAttempted = false;

  function mount(): () => void {
    void loadModdableGames();
    return setLeaveGuard((proceed) => {
      if (!options.isDirty()) return false;
      options.onDiscardRequest(proceed);
      return true;
    });
  }

  function syncBinding(
    gameState: string | null,
    hasBinding: boolean,
    ecosystemGameId: string | null,
  ): void {
    if (hasBinding || gameState !== "ready" || ecosystemGameId === null || autoBindAttempted) {
      return;
    }
    autoBindAttempted = true;
    bindGame(getGameId(), ecosystemGameId).catch((error: unknown) => {
      options.onBindError(toMessage(error));
    });
  }

  function syncGameResources(hasBinding: boolean): void {
    if (!hasBinding) return;
    const gameId = getGameId();
    loadOnce(modProfiles(gameId));
    void modLaunchStatus(gameId).load();
  }

  function syncCatalog(ecosystemGameId: string | null): void {
    if (ecosystemGameId !== null) {
      void ensureCatalog(ecosystemGameId);
    }
  }

  function refreshUpdates(profile: ModProfile | null): void {
    if (profile !== null) {
      void modUpdates(profile.id).reload();
    }
  }

  return {
    mount,
    syncBinding,
    syncGameResources,
    syncCatalog,
    refreshUpdates,
  };
}

import { dismissToast, showToast, toast } from "./toast";
import { windowActive, windowVisible } from "./window-activity";
import { t } from "../i18n";
import { get, writable } from "svelte/store";
import {
  cancelGameLaunch,
  inspectSteamGameLaunch,
  listGameLaunchStates,
  onGameLaunchStates,
  onShortcutLaunchFailure,
  stopGame,
  type GameLaunchState,
} from "../services/steam-accounts";
import type { Game } from "../services/local-state";
import { toMessage } from "../utils/errors";
import { createResource, derivedData } from "./resource";
import { appInfo } from "./app-info";
import { launchGame, type LaunchProfileChoice } from "../services/launch";
import { getCompatibilityLogsDirectory, usesCompatibilityRunner } from "../services/game-settings";
import { settings } from "./settings";
import { hideWindow, showWindow } from "../services/window";
import { describeModdingError } from "../utils/modding-errors";
import { createRetryingSubscriptions } from "./event-subscriptions";

export const launchStates = createResource<GameLaunchState[]>([], listGameLaunchStates);

export const launchStateByGame = derivedData(launchStates, (data) => {
  const index = new Map<string, GameLaunchState>();
  for (const launch of data) index.set(launch.gameId, launch);
  return index;
});

export const hasPendingLaunch = derivedData(launchStates, (data) =>
  data.some((launch) => launch.status !== "idle"),
);

export const hasRunningGame = derivedData(launchStates, (data) =>
  data.some((launch) => launch.status === "running"),
);

export const launchError = writable<string | null>(null);
export const pendingGameId = writable<string | null>(null);
export const cancelPendingGameId = writable<string | null>(null);
export const accountSwitchGame = writable<Game | null>(null);
// The profile the pending account switch launches with.
let accountSwitchProfile: LaunchProfileChoice = { kind: "last_used" };

let eventsReady = false;
let eventsAttempted = false;
let pollTimer: ReturnType<typeof setInterval> | null = null;
let gameGroupActive = false;
let restoreOnExit = false;
let windowChange = Promise.resolve();
const reportedErrors = new Map<string, string>();
const reportedLogErrors = new Map<string, string>();
// Sent by the process monitor for a game that stays running; other errors may follow after "; ".
const unverifiedStatus = "Game status cannot be verified. Playtime is paused until the check works again.";
const unverifiedGames = new Set<string>();
let unverifiedNotice: number | null = null;
launchError.subscribe((message) => { if (message) showToast(t("Impossibile avviare il gioco."), "error", { detail: describeModdingError(message) }); });

launchStates.subscribe((state) => {
  for (const launch of state.data) {
    let launchFailure = launch.error;
    if (launchFailure?.startsWith(unverifiedStatus)) {
      launchFailure = launchFailure.slice(unverifiedStatus.length + 2);
      if (!unverifiedGames.has(launch.gameId)) {
        unverifiedGames.add(launch.gameId);
        unverifiedNotice = showToast(t("Impossibile verificare lo stato del gioco."), "warning", { detail: describeModdingError(unverifiedStatus) });
      }
    } else unverifiedGames.delete(launch.gameId);
    if (launchFailure && reportedErrors.get(launch.gameId) !== launchFailure) {
      reportedErrors.set(launch.gameId, launchFailure);
      const logPath = launch.compatibilityLogPath;
      const message = describeModdingError(launchFailure);
      showToast(t("Impossibile avviare il gioco."), "error", { detail: logPath ? `${message} ${t("Log degli avvii: {0}", undefined, [logPath])}` : message });
    } else if (!launchFailure) reportedErrors.delete(launch.gameId);
    if (launch.compatibilityLogError && reportedLogErrors.get(launch.gameId) !== launch.compatibilityLogError) {
      reportedLogErrors.set(launch.gameId, launch.compatibilityLogError);
      showToast(launch.compatibilityLogError, "error");
    } else if (!launch.compatibilityLogError) reportedLogErrors.delete(launch.gameId);
  }
  // A closed game leaves the snapshot instead of turning idle.
  for (const gameId of unverifiedGames) if (!state.data.some((launch) => launch.gameId === gameId)) unverifiedGames.delete(gameId);
  // Games share one notice, which stays in the history after it leaves the screen.
  if (unverifiedNotice !== null && unverifiedGames.size === 0) {
    const shown = get(toast).find((notice) => notice.entryId === unverifiedNotice);
    if (shown) dismissToast(shown.id);
    unverifiedNotice = null;
  }

  // A single snapshot can both finish a game and start another one.
  if (!gameGroupActive && state.data.some((launch) => launch.status === "running")) {
    gameGroupActive = true;
    if (get(settings).data.hideOnGameStart && get(appInfo).data.trayAvailable) {
      windowChange = windowChange.then(async () => {
        if (restoreOnExit) return;
        await hideWindow();
        restoreOnExit = true;
      }).catch((error) => launchError.set(toMessage(error)));
    }
  } else if (gameGroupActive && state.data.every((launch) => launch.status === "idle")) {
    gameGroupActive = false;
    windowChange = windowChange.then(async () => {
      if (gameGroupActive || !restoreOnExit) return;
      restoreOnExit = false;
      await showWindow();
    }).catch((error) => launchError.set(toMessage(error)));
  }
});

windowVisible.subscribe((visible) => {
  if (visible) restoreOnExit = false;
});

function configureLaunchPolling(): void {
  if (pollTimer !== null) clearInterval(pollTimer);
  if (get(hasPendingLaunch) && (!eventsReady || get(windowActive))) {
    pollTimer = setInterval(() => void launchStates.load(), eventsReady ? 30000 : 2000);
  } else if (eventsAttempted && !eventsReady && get(windowActive)) {
    // Fallback polling to detect external launches while native launch events are unavailable.
    pollTimer = setInterval(() => void launchStates.load(), 5000);
  } else {
    pollTimer = null;
  }
}

hasPendingLaunch.subscribe(configureLaunchPolling);
windowActive.subscribe((active) => {
  if (active) void launchStates.load();
  configureLaunchPolling();
});

const launchEventSubscriptions = createRetryingSubscriptions(
  [
    {
      subscribe: () => onGameLaunchStates((states) => launchStates.set(states)),
      onReady: () => {
        eventsReady = true;
        configureLaunchPolling();
      },
      onError: (error) => {
        console.warn("Game activity events unavailable; polling remains enabled", error);
      },
    },
    {
      subscribe: () => onShortcutLaunchFailure((message) => launchError.set(message)),
      onError: (error) => {
        console.warn("Shortcut failure events unavailable", error);
      },
    },
  ],
  { retryWarning: "Retrying launch event subscriptions failed" },
);

export function startLaunchEvents(): Promise<void> {
  eventsAttempted = true;
  return launchEventSubscriptions.start().catch(() => {
    configureLaunchPolling();
  });
}

export async function playGame(game: Game, profile: LaunchProfileChoice = { kind: "last_used" }): Promise<void> {
  launchError.set(null);
  pendingGameId.set(game.id);
  try {
    if (game.steamInstallPath === null && game.executablePath === null) {
      throw new Error(t("Seleziona un eseguibile nelle impostazioni del gioco."));
    }
    if (game.steamInstallPath !== null && (await inspectSteamGameLaunch(game.id)).requiresConfirmation) {
      accountSwitchProfile = profile;
      accountSwitchGame.set(game);
      return;
    }
    await launchGame(game.id, profile, false);
    await launchStates.load();
  } catch (error) {
    let message = toMessage(error);
    // Native executables have no compatibility logs.
    if (game.steamInstallPath === null && game.executablePath !== null && usesCompatibilityRunner(game, get(appInfo).data.platform)) {
      try {
        message += t(" Log compatibilità: {0}", undefined, [await getCompatibilityLogsDirectory()]);
      } catch (diagnosticsError) {
        message += t(" Impossibile trovare i log di compatibilità: {0}", undefined, [toMessage(diagnosticsError)]);
      }
    }
    launchError.set(message);
  } finally {
    pendingGameId.set(null);
  }
}

export function dismissAccountSwitch(): void {
  accountSwitchGame.set(null);
}

export async function confirmAccountSwitch(): Promise<void> {
  const game = get(accountSwitchGame);
  accountSwitchGame.set(null);
  if (game === null) return;
  const profile = accountSwitchProfile;
  launchError.set(null);
  pendingGameId.set(game.id);
  try {
    await launchGame(game.id, profile, true);
    await launchStates.load();
  } catch (error) {
    launchError.set(toMessage(error));
  } finally {
    pendingGameId.set(null);
  }
}

export async function abortGameLaunch(game: Game): Promise<void> {
  launchError.set(null);
  cancelPendingGameId.set(game.id);
  try {
    await cancelGameLaunch(game.id);
    await launchStates.load();
  } catch (error) {
    launchError.set(toMessage(error));
  } finally {
    cancelPendingGameId.set(null);
  }
}

export async function stopGameProcess(game: Game): Promise<void> {
  launchError.set(null);
  pendingGameId.set(game.id);
  try {
    await stopGame(game.id);
    await launchStates.load();
  } catch (error) {
    launchError.set(toMessage(error));
  } finally {
    pendingGameId.set(null);
  }
}

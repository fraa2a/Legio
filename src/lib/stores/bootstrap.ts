import { getStartupRecoveryStatus } from "../services/app";
import { listenGameUpdatesChanged, listenDownloadsChanged } from "../services/game-updates";
import { gameUpdates } from "./game-updates";
import { appInfo } from "./app-info";
import { settings } from "./settings";
import { games } from "./games";
import { bandwidthLimit, downloads, installedFolder, startDownloadProgressPolling } from "./downloads";
import { startQueueShutdown } from "./queue-shutdown";
import { startSourceLinks } from "./source-links";
import { startModLinks } from "./mod-links";
import { source, refreshSource } from "./source";
import { checkConnectivity, network } from "./network";
import { hasPendingLaunch, launchError, launchStates, startLaunchEvents } from "./launch";
import { playtime } from "./playtime";
import { importSteamLibrary } from "./steam-library";
import { get } from "svelte/store";
import { showToast } from "./toast";
import { t } from "../i18n";
import { loadChangelog } from "./changelog";
import { checkForAppUpdate } from "./app-updater";
import { databaseFailure } from "./database-recovery";
import { announceInstalledVersion } from "./update-notes";
import { toMessage } from "../utils/errors";
import { markStartup } from "../utils/startup-metrics";

let steamScanTimer: ReturnType<typeof setInterval> | null = null;
let startupWarningsShown = false;

export function configureSteamScanInterval(minutes: number): void {
  if (steamScanTimer !== null) clearInterval(steamScanTimer);
  steamScanTimer = null;
  if (!get(settings).data.syncSteamGames) return;
  steamScanTimer = setInterval(() => {
    if (get(settings).data.syncSteamGames && !get(hasPendingLaunch)) void importSteamLibrary();
  }, minutes * 60 * 1000);
}

let appEvents: Promise<void> | null = null;
let appEventsRetryTimer: ReturnType<typeof setTimeout> | null = null;
let appEventsRetryAttempt = 0;
const MAX_EVENT_RETRY_ATTEMPTS = 5;
const EVENT_RETRY_BASE_MS = 1000;

interface EventSubscription {
  subscribe: () => Promise<() => void>;
  unlisten: (() => void) | null;
}

const eventSubscriptions: EventSubscription[] = [
  { subscribe: startQueueShutdown, unlisten: null },
  { subscribe: () => listenDownloadsChanged(() => { void downloads.reload(); }), unlisten: null },
  {
    subscribe: () =>
      listenGameUpdatesChanged(() => {
        void gameUpdates.reload();
        void source.reload();
      }),
    unlisten: null,
  },
];

function scheduleAppEventsRetry(): void {
  if (appEventsRetryTimer !== null || appEventsRetryAttempt >= MAX_EVENT_RETRY_ATTEMPTS) return;
  const delay = EVENT_RETRY_BASE_MS * 2 ** appEventsRetryAttempt;
  appEventsRetryAttempt += 1;
  appEventsRetryTimer = setTimeout(() => {
    appEventsRetryTimer = null;
    void startAppEvents().catch((error: unknown) => {
      console.warn("Retrying startup event subscriptions failed", error);
    });
  }, delay);
}

// Keeps already-registered listeners active and retries only failed ones with backoff.
function startAppEvents(): Promise<void> {
  appEvents ??= (async () => {
    let firstError: unknown = null;
    for (const entry of eventSubscriptions) {
      if (entry.unlisten !== null) continue;
      try {
        entry.unlisten = await entry.subscribe();
      } catch (error: unknown) {
        firstError ??= error;
      }
    }
    if (firstError !== null) {
      appEvents = null;
      scheduleAppEventsRetry();
      throw firstError;
    }
    if (appEventsRetryTimer !== null) {
      clearTimeout(appEventsRetryTimer);
      appEventsRetryTimer = null;
    }
    appEventsRetryAttempt = 0;
  })();
  return appEvents;
}

export async function checkForAppUpdateWhenEnabled(): Promise<void> {
  if (get(settings).status !== "ready") await settings.load();
  if (get(settings).data.automaticUpdateCheck) await checkForAppUpdate();
}

export async function hydrateApp(): Promise<void> {
  await databaseFailure.load();
  // Without a database nothing else can load; the recovery screen takes over.
  if (get(databaseFailure).data !== null) {
    if (get(appInfo).status !== "ready") await appInfo.load();
    return;
  }
  await startLaunchEvents();
  if (get(settings).status !== "ready") await settings.load();
  if (get(appInfo).status !== "ready") await appInfo.load();
  const startup = await getStartupRecoveryStatus();
  markStartup("recovery-ready");
  if (startup.recoveryError !== null) showToast(startup.recoveryError, "error", { persistent: true });
  if (startup.startupLaunchError !== null) launchError.set(startup.startupLaunchError);
  if (!startupWarningsShown && startup.startupWarnings.length > 0) {
    startupWarningsShown = true;
    showToast(t("Alcuni dati non sono stati caricati all'avvio: {0}", undefined, [startup.startupWarnings.join("; ")]), "warning", { persistent: true });
  }
  await Promise.all([
    games.load(),
    downloads.load(),
    bandwidthLimit.load(),
    installedFolder.load(),
    source.load(),
    gameUpdates.load(),
    network.load(),
    launchStates.load(),
    playtime.load(),
  ]);
  startDownloadProgressPolling();
  await startAppEvents().catch((error: unknown) => {
    console.warn("Could not subscribe to all startup events", error);
  });
  await announceInstalledVersion().catch((error: unknown) => showToast(toMessage(error), "error"));
  if (steamScanTimer === null) {
    configureSteamScanInterval(get(settings).data.steamLibraryPollMinutes);
    if (get(settings).data.syncSteamGames && !get(hasPendingLaunch)) await importSteamLibrary();
  }
  await startSourceLinks();
  await startModLinks();
  void loadChangelog();
  await Promise.all([checkConnectivity(), refreshSource()]);
  markStartup("hydrate-complete");
}

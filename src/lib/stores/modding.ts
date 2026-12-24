import { derived, get, readable, writable, type Readable } from "svelte/store";
import {
  bindGameToEcosystem,
  cancelModInstall,
  createModProfile,
  deleteModProfile,
  duplicateModProfile,
  getModLaunchStatus,
  getModPackage,
  importLocalMod,
  installModLoader,
  installMods,
  listEcosystemGames,
  listModdableGames,
  listModProfiles,
  listModUpdates,
  listProfileMods,
  observeCatalogProgress,
  observeInstallProgress,
  refreshModCatalog,
  renameModProfile,
  restoreModdedGameFolder,
  setActiveModProfile,
  setAllProfileModsEnabled,
  setProfileModsEnabled,
  uninstallProfileMod,
  updateProfileMods,
  type CatalogProgress,
  type CatalogStatus,
  type DeleteProfileOutcome,
  type EcosystemGameSummary,
  type GameModding,
  type InstallProgress,
  type LocalImportOutcome,
  type ModdableGame,
  type ModInstallRequest,
  type ModInstallResult,
  type ModLaunchStatus,
  type ModSwitch,
  type ModProfile,
  type ModUpdate,
  type PackageDetails,
  type ProfileMod,
  type ToggleOutcome,
  type UninstallOutcome,
} from "../services/modding";
import { language, t } from "../i18n";
import { installNotice, launchNotice } from "../features/modding/modding-model";
import { showModdingFailure, showModdingResult } from "../features/modding/modding-feedback";
import { showToast } from "./toast";
import { toMessage } from "../utils/errors";
import { createResource, derivedData } from "./resource";

type Resource<T> = ReturnType<typeof createResource<T>>;

function modResource<T>(initial: T, load: () => Promise<T>, isEmpty?: (data: T) => boolean, tone: "error" | "warning" = "error"): Resource<T> {
  const resource = createResource(initial, load, isEmpty);
  let reported: string | null = null;
  resource.subscribe(({ error, status }) => {
    if (status === "ready" || status === "empty") reported = null;
    if (error === null || error === reported) return;
    reported = error;
    showToast(error, tone, { persistent: true, onRetry: () => {
      if (get(resource).error !== error) return;
      reported = null;
      void resource.reload();
    } });
  });
  return resource;
}

export const moddableGames = modResource<ModdableGame[]>([], listModdableGames, (games) => games.length === 0);

export const moddableGameById = derivedData(moddableGames, (data) => new Map(data.map((game) => [game.gameId, game])));

// The list needs the Thunderstore game list, so it is read once and then kept in sync by the actions below.
export function loadModdableGames(): Promise<void> {
  const { status } = get(moddableGames);
  return status === "idle" || status === "error" ? moddableGames.load() : Promise.resolve();
}

export const ecosystemGames = modResource<EcosystemGameSummary[]>([], listEcosystemGames, (games) => games.length === 0);

function applyBinding(binding: GameModding): void {
  const { data } = get(moddableGames);
  moddableGames.set(data.map((game) => game.gameId === binding.gameId ? { ...game, binding } : game));
}

export async function bindGame(gameId: string, ecosystemGameId: string): Promise<void> {
  applyBinding(await bindGameToEcosystem(gameId, ecosystemGameId));
  await moddableGames.reload();
}

function cached<T>(resources: Map<string, Resource<T>>, key: string, create: () => Resource<T>): Resource<T> {
  let resource = resources.get(key);
  if (resource === undefined) {
    resource = create();
    resources.set(key, resource);
  }
  return resource;
}

const profileResources = new Map<string, Resource<ModProfile[]>>();
const modResources = new Map<string, Resource<ProfileMod[]>>();
const updateResources = new Map<string, Resource<ModUpdate[]>>();
const launchResources = new Map<string, Resource<ModLaunchStatus | null>>();

export function modProfiles(gameId: string): Resource<ModProfile[]> {
  return cached(profileResources, gameId, () =>
    modResource<ModProfile[]>([], () => listModProfiles(gameId), (profiles) => profiles.length === 0));
}

export function profileMods(profileId: string): Resource<ProfileMod[]> {
  return cached(modResources, profileId, () =>
    modResource<ProfileMod[]>([], () => listProfileMods(profileId), (mods) => mods.length === 0));
}

export function modUpdates(profileId: string): Resource<ModUpdate[]> {
  return cached(updateResources, profileId, () => modResource<ModUpdate[]>([], () => listModUpdates(profileId)));
}

export function modLaunchStatus(gameId: string): Resource<ModLaunchStatus | null> {
  return cached(launchResources, gameId, () => {
    const resource = modResource<ModLaunchStatus | null>(null, () => getModLaunchStatus(gameId), undefined, "warning");
    let reported: string | null = null;
    resource.subscribe(({ status, data }) => {
      if (status !== "ready") return;
      const warning = launchNotice(data);
      const profileId = data?.activeProfileId;
      if (warning === "none" || profileId == null) {
        reported = null;
        return;
      }
      const key = warning === "launch-unsupported" ? warning : profileId;
      if (reported === key) return;
      reported = key;
      if (warning === "launch-unsupported") {
        showToast(t("Avvio con mod non disponibile"), "warning", {
          detail: t("Legio non può caricare le mod di questo gioco su questo sistema, ad esempio per i giochi Linux nativi: il gioco partirà senza mod."),
        });
      } else {
        showToast(t("BepInEx non è installato in questo profilo"), "warning", {
          detail: t("Senza BepInEx il gioco non si avvia con questo profilo. Installalo, oppure scegli Vanilla per giocare senza mod."),
          retryLabel: t("Installa BepInEx"),
          onRetry: () => {
            void import("./launch").then(async ({ launchStateByGame }) => {
              const current = get(resource).data;
              if (current?.activeProfileId !== profileId || launchNotice(current) !== "loader-missing"
                || get(busyProfiles).has(profileId) || (get(launchStateByGame).get(gameId)?.status ?? "idle") !== "idle") return;
              const result = await installLoader(gameId, profileId);
              showModdingResult(installNotice(result, get(language)));
            }).catch((error: unknown) => showModdingFailure(error, get(language)));
          },
        });
      }
    });
    return resource;
  });
}

export function loadOnce<T>(resource: Resource<T>): void {
  if (get(resource).status === "idle") void resource.load();
}

export async function createProfile(gameId: string, name: string): Promise<ModProfile> {
  const profile = await createModProfile(gameId, name.trim());
  await modProfiles(gameId).reload();
  return profile;
}

export async function renameProfile(gameId: string, profileId: string, name: string): Promise<void> {
  await renameModProfile(profileId, name.trim());
  await modProfiles(gameId).reload();
}

export async function duplicateProfile(gameId: string, profileId: string, name: string): Promise<ModProfile> {
  const profile = await duplicateModProfile(profileId, name.trim());
  await modProfiles(gameId).reload();
  return profile;
}

export async function deleteProfile(gameId: string, profileId: string): Promise<DeleteProfileOutcome> {
  const outcome = await deleteModProfile(profileId);
  modResources.delete(profileId);
  updateResources.delete(profileId);
  const binding = get(moddableGameById).get(gameId)?.binding ?? null;
  if (binding?.activeProfileId === profileId) applyBinding({ ...binding, activeProfileId: null });
  await Promise.all([modProfiles(gameId).reload(), modLaunchStatus(gameId).reload()]);
  return outcome;
}

export async function selectProfile(gameId: string, profileId: string | null): Promise<void> {
  applyBinding(await setActiveModProfile(gameId, profileId));
  await modLaunchStatus(gameId).reload();
}

export async function restoreGameFolder(gameId: string): Promise<void> {
  await restoreModdedGameFolder(gameId);
  await modLaunchStatus(gameId).reload();
}

// Profiles with a running install, update or import, so their controls can wait for it.
export const busyProfiles = writable<ReadonlySet<string>>(new Set());

// Mods being switched on or off, per profile. A switch also marks the profile busy but shows no install progress.
export const switchingMods = writable<ReadonlyMap<string, ReadonlySet<string>>>(new Map());

const progressState = writable<ReadonlyMap<string, InstallProgress>>(new Map(), (_set, update) =>
  listenWhileObserved(observeInstallProgress, (progress) => update((current) => {
    const next = new Map(current);
    if (progress.stage === "done") next.delete(progress.profileId);
    else next.set(progress.profileId, progress);
    return next;
  })));

export const installProgress: Readable<ReadonlyMap<string, InstallProgress>> = { subscribe: progressState.subscribe };

// The catalog download an install runs first when the game's catalog was never fetched.
const catalogDownloadState = writable<CatalogProgress | null>(null, (set) =>
  listenWhileObserved(observeCatalogProgress, (progress) => set(progress.chunksDone >= progress.chunksTotal ? null : progress)));

export const catalogDownload: Readable<CatalogProgress | null> = { subscribe: catalogDownloadState.subscribe };

function listenWhileObserved<T>(
  observe: (callback: (payload: T) => void) => Promise<() => void>,
  callback: (payload: T) => void,
): () => void {
  let disposed = false;
  let unlisten: (() => void) | undefined;
  observe(callback).then((stop) => {
    if (disposed) stop();
    else unlisten = stop;
  }).catch((error: unknown) => console.error(error));
  return () => {
    disposed = true;
    unlisten?.();
  };
}

async function refreshProfile(gameId: string, profileId: string): Promise<void> {
  await Promise.all([profileMods(profileId).reload(), modUpdates(profileId).reload(), modLaunchStatus(gameId).reload()]);
}

async function track<T>(gameId: string, profileId: string, operation: () => Promise<T>): Promise<T> {
  busyProfiles.update((current) => new Set(current).add(profileId));
  try {
    return await operation();
  } finally {
    busyProfiles.update((current) => {
      const next = new Set(current);
      next.delete(profileId);
      return next;
    });
    catalogDownloadState.set(null);
    progressState.update((current) => {
      if (!current.has(profileId)) return current;
      const next = new Map(current);
      next.delete(profileId);
      return next;
    });
    await refreshProfile(gameId, profileId);
  }
}

export function installPackages(gameId: string, profileId: string, packages: ModInstallRequest[]): Promise<ModInstallResult> {
  return track(gameId, profileId, () => installMods(profileId, packages));
}

export function updateMods(gameId: string, profileId: string, fullNames: string[] | null = null): Promise<ModInstallResult> {
  return track(gameId, profileId, () => updateProfileMods(profileId, fullNames));
}

export function importLocalArchive(gameId: string, profileId: string, archivePath: string): Promise<LocalImportOutcome> {
  return track(gameId, profileId, () => importLocalMod(profileId, archivePath));
}

// An import into an existing profile changes it like an install; a new profile has no id to track yet.
export function trackProfileImport<T>(gameId: string, profileId: string | undefined, operation: () => Promise<T>): Promise<T> {
  return profileId === undefined ? operation() : track(gameId, profileId, operation);
}

// The backend adds the dependencies or dependents `mode` asks for and switches them in order.
export function setModsEnabled(gameId: string, profileId: string, fullNames: string[], mode: ModSwitch): Promise<ToggleOutcome> {
  return trackSwitch(gameId, profileId, fullNames, () => setProfileModsEnabled(profileId, fullNames, mode));
}

export function setAllModsEnabled(gameId: string, profileId: string, enabled: boolean): Promise<ToggleOutcome> {
  const changing = get(profileMods(profileId)).data.filter((mod) => !mod.isLoader && mod.enabled !== enabled).map((mod) => mod.fullName);
  return trackSwitch(gameId, profileId, changing, () => setAllProfileModsEnabled(profileId, enabled));
}

async function trackSwitch<T>(gameId: string, profileId: string, fullNames: string[], operation: () => Promise<T>): Promise<T> {
  switchingMods.update((current) => new Map(current).set(profileId, new Set(fullNames)));
  try {
    return await track(gameId, profileId, operation);
  } finally {
    switchingMods.update((current) => {
      const next = new Map(current);
      next.delete(profileId);
      return next;
    });
  }
}

export async function uninstallMod(gameId: string, profileId: string, fullName: string): Promise<UninstallOutcome> {
  const outcome = await uninstallProfileMod(profileId, fullName);
  await refreshProfile(gameId, profileId);
  return outcome;
}

export function installLoader(gameId: string, profileId: string): Promise<ModInstallResult> {
  return track(gameId, profileId, () => installModLoader(profileId));
}

export const cancelInstall = (profileId: string) => cancelModInstall(profileId);

export interface CatalogState {
  status: CatalogStatus | null;
  refreshing: boolean;
  error: string | null;
  progress: CatalogProgress | null;
}

const idleCatalog: CatalogState = { status: null, refreshing: false, error: null, progress: null };

const catalogState = writable<Readonly<Record<string, CatalogState>>>({}, (_set, update) =>
  listenWhileObserved(observeCatalogProgress, (progress) => update((current) => {
    const entry = current[progress.community];
    return entry?.refreshing ? { ...current, [progress.community]: { ...entry, progress } } : current;
  })));

export const catalogs: Readable<Readonly<Record<string, CatalogState>>> = { subscribe: catalogState.subscribe };

export function catalogFor(state: Readonly<Record<string, CatalogState>>, ecosystemGameId: string): CatalogState {
  return state[ecosystemGameId] ?? idleCatalog;
}

const packageCache = new Map<string, Promise<PackageDetails | null>>();
const packageCacheLimit = 200;

function patchCatalog(ecosystemGameId: string, changes: Partial<CatalogState>): void {
  catalogState.update((current) => ({ ...current, [ecosystemGameId]: { ...catalogFor(current, ecosystemGameId), ...changes } }));
}

const catalogSyncs = new Map<string, Promise<void>>();
const reportedCatalogErrors = new Map<string, string>();

async function syncCatalog(ecosystemGameId: string, force: boolean): Promise<void> {
  patchCatalog(ecosystemGameId, { refreshing: true, error: null, progress: null });
  try {
    const status = await refreshModCatalog(ecosystemGameId, force);
    const previous = catalogFor(get(catalogState), ecosystemGameId).status;
    if (previous?.syncedAt !== status.syncedAt) {
      for (const key of packageCache.keys()) if (key.startsWith(`${ecosystemGameId}:`)) packageCache.delete(key);
    }
    reportedCatalogErrors.delete(ecosystemGameId);
    patchCatalog(ecosystemGameId, { status, refreshing: false, progress: null });
    if (force) showToast(t("Catalogo mod aggiornato."), "success");
  } catch (error) {
    const detail = toMessage(error);
    const stale = catalogFor(get(catalogState), ecosystemGameId).status !== null;
    patchCatalog(ecosystemGameId, { refreshing: false, error: detail, progress: null });
    if (!force && reportedCatalogErrors.get(ecosystemGameId) === detail) return;
    reportedCatalogErrors.set(ecosystemGameId, detail);
    showToast(stale ? t("Catalogo non aggiornato: {0}", undefined, [detail]) : detail, stale ? "warning" : "error", {
      detail,
      onRetry: () => { if (catalogFor(get(catalogState), ecosystemGameId).error === detail) void refreshCatalog(ecosystemGameId, true); },
    });
  }
}

// A sync already running for the game is shared, so callers can wait for it instead of starting another.
export function refreshCatalog(ecosystemGameId: string, force: boolean): Promise<void> {
  const running = catalogSyncs.get(ecosystemGameId);
  if (running !== undefined) return running;
  const sync = syncCatalog(ecosystemGameId, force).finally(() => catalogSyncs.delete(ecosystemGameId));
  catalogSyncs.set(ecosystemGameId, sync);
  return sync;
}

// The backend skips the download within an hour of the last check, so this is cheap to call on open.
export function ensureCatalog(ecosystemGameId: string): Promise<void> {
  const running = catalogSyncs.get(ecosystemGameId);
  if (running !== undefined) return running;
  const catalog = catalogFor(get(catalogState), ecosystemGameId);
  return catalog.status === null ? refreshCatalog(ecosystemGameId, false) : Promise.resolve();
}

export function packageDetails(ecosystemGameId: string, fullName: string): Promise<PackageDetails | null> {
  const key = `${ecosystemGameId}:${fullName.toLowerCase()}`;
  let pending = packageCache.get(key);
  if (pending === undefined) {
    pending = getModPackage(ecosystemGameId, fullName);
    pending.catch(() => packageCache.delete(key));
    packageCache.set(key, pending);
    // Maps keep insertion order, so the first key is the oldest request.
    const oldest = packageCache.keys().next();
    if (packageCache.size > packageCacheLimit && oldest.done !== true) packageCache.delete(oldest.value);
  }
  return pending;
}

const noProfiles: Readable<ReadonlyMap<string, readonly ModProfile[]>> = readable(new Map());

// Profiles of several instances at once, for pickers that list them side by side.
export function profilesOfGames(gameIds: readonly string[]): Readable<ReadonlyMap<string, readonly ModProfile[]>> {
  if (gameIds.length === 0) return noProfiles;
  return derived(gameIds.map(modProfiles), (states) => new Map(gameIds.map((gameId, index) => [gameId, states[index].data])));
}

// The local catalog was deleted, so every community must sync again on its next visit.
export function resetCatalogs(): void {
  packageCache.clear();
  reportedCatalogErrors.clear();
  catalogState.set({});
}

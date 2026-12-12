import { invoke } from "./invoke";
import { decodeImageResponse } from "./image-response";
import { createArtworkWork, isArtworkCancelled, type ArtworkWork } from "./artwork-work";
import { logApplicationEvent } from "./application-log";
import { toMessage } from "../utils/errors";
import { notifySteamImageKeys, steamImageRevision, subscribeSteamImageKeys } from "../stores/steam-images";

export { steamImageRevision };

export { getSteamDetails, type SteamDetails, type SteamDetailsResult, type SteamDetailsError } from "./steam-metadata";
export type SteamAssetKind = "header" | "capsule" | "screenshot" | "hero" | "logo" | "library_capsule" | "library_header" | "hero_blur" | "client_icon";
export type AssetPolicy = "cache_or_fetch" | "refresh_if_expired" | "force_refresh";
export type PublicationOutcome = "displayed" | "abandoned" | "rejected";

interface SteamAsset {
  bytes: Uint8Array<ArrayBuffer>;
  contentType: string;
  stale: boolean;
  cacheWarning: string | null;
  refreshAfter: number;
  replacementToken?: string | null;
}

export interface SteamImageRequest {
  steamAppId: number;
  asset: SteamAssetKind;
  fallbackAsset: SteamAssetKind | null;
  index: number | null;
  full: boolean;
  displayWidth?: number;
  screenshotIdentity?: string;
}

export interface SteamImage {
  refreshAt: number;
  url: string;
  stale: boolean;
  cacheWarning: string | null;
}

export interface RetainedSteamImage extends SteamImage {
  release(): void;
}

interface Generation extends SteamImage {
  users: number;
  byteLength: number;
  retired: boolean;
}

interface ImageTask {
  work: ArtworkWork;
  policy: AssetPolicy;
  users: number;
  promise: Promise<Generation>;
}

interface PrimaryImage {
  image?: Generation;
  promise: Promise<Generation>;
  release(): void;
}

const imageCache = new Map<string, Generation>();
const requestsByKey = new Map<string, SteamImageRequest>();
const openRefreshes = new Map<number, { work: ArtworkWork; checked: Set<string> }>();
const pendingImages = new Map<string, ImageTask>();
const fallbackImages = new Map<string, { key: string; request: SteamImageRequest }>();
const fallbackAliasesByTarget = new Map<string, Set<string>>();
const fallbackRequestsByPrimary = new Map<string, Set<string>>();
const appRefreshes = new Map<number, { promise: Promise<void>; policy: AssetPolicy; work?: ArtworkWork }>();
const maxIdleImages = 128;
const maxIdleBytes = 32 * 1024 * 1024;
let idleCount = 0;
let idleBytes = 0;
function cancelledRequest(): { kind: "cancelled"; message: string } {
  return { kind: "cancelled", message: "Artwork request cancelled" };
}
let currentDisplayWidth = 1920;

export function setArtworkDisplayWidth(width: number): void {
  currentDisplayWidth = width;
}

function imageKey(request: SteamImageRequest): string {
  const adaptive = request.asset === "hero" || request.asset === "hero_blur";
  const screenshot = request.asset === "screenshot";
  return JSON.stringify([
    request.steamAppId,
    request.asset,
    null,
    screenshot && request.screenshotIdentity ? null : request.index,
    screenshot ? (request.screenshotIdentity ?? null) : null,
    adaptive ? false : request.full,
    adaptive ? (request.displayWidth ?? currentDisplayWidth) : null,
  ]);
}

function requestKey(request: SteamImageRequest): string {
  return JSON.stringify([imageKey(request), request.fallbackAsset]);
}

function subscriptionKeys(request: SteamImageRequest): string[] {
  const primary = imageKey(request);
  return request.fallbackAsset === null ? [primary] : [primary, requestKey(request)];
}

export function subscribeSteamImage(request: SteamImageRequest, listener: () => void): () => void {
  return subscribeSteamImageKeys(subscriptionKeys(request), listener);
}

function notifyImageKey(key: string, extraKeys: readonly string[] = []): void {
  const affected = new Set<string>([key, ...extraKeys]);
  const aliases = fallbackAliasesByTarget.get(key);
  if (aliases) {
    for (const reqKey of aliases) affected.add(reqKey);
  }
  notifySteamImageKeys(affected);
}

function setFallbackImage(request: SteamImageRequest, targetKey: string): void {
  if (!imageCache.has(targetKey)) return;
  const reqKey = requestKey(request);
  const primaryKey = imageKey(request);
  const existing = fallbackImages.get(reqKey);
  if (existing && existing.key !== targetKey) {
    const oldAliases = fallbackAliasesByTarget.get(existing.key);
    oldAliases?.delete(reqKey);
    if (oldAliases?.size === 0) fallbackAliasesByTarget.delete(existing.key);
  }
  fallbackImages.set(reqKey, { key: targetKey, request });
  let targetAliases = fallbackAliasesByTarget.get(targetKey);
  if (!targetAliases) {
    targetAliases = new Set();
    fallbackAliasesByTarget.set(targetKey, targetAliases);
  }
  targetAliases.add(reqKey);
  let primaryRequests = fallbackRequestsByPrimary.get(primaryKey);
  if (!primaryRequests) {
    primaryRequests = new Set();
    fallbackRequestsByPrimary.set(primaryKey, primaryRequests);
  }
  primaryRequests.add(reqKey);
  if (!existing || existing.key !== targetKey) {
    notifySteamImageKeys([reqKey]);
  }
}

function deleteFallbackImage(reqKey: string): boolean {
  const existing = fallbackImages.get(reqKey);
  if (!existing) return false;
  fallbackImages.delete(reqKey);
  const targetAliases = fallbackAliasesByTarget.get(existing.key);
  targetAliases?.delete(reqKey);
  if (targetAliases?.size === 0) fallbackAliasesByTarget.delete(existing.key);
  const primaryKey = imageKey(existing.request);
  const primaryRequests = fallbackRequestsByPrimary.get(primaryKey);
  primaryRequests?.delete(reqKey);
  if (primaryRequests?.size === 0) fallbackRequestsByPrimary.delete(primaryKey);
  return true;
}

function clearFallbacksForPrimary(primaryKey: string): string[] {
  const reqKeys = fallbackRequestsByPrimary.get(primaryKey);
  if (!reqKeys) return [];
  const removed = [...reqKeys];
  for (const reqKey of removed) deleteFallbackImage(reqKey);
  return removed;
}

function clearFallbackAliasesForTarget(targetKey: string): void {
  const reqKeys = fallbackAliasesByTarget.get(targetKey);
  if (!reqKeys) return;
  for (const reqKey of [...reqKeys]) deleteFallbackImage(reqKey);
}

function resolvedKey(request: SteamImageRequest): string {
  const primary = imageKey(request);
  if (imageCache.has(primary)) return primary;
  return fallbackImages.get(requestKey(request))?.key ?? primary;
}

function touch(key: string): Generation | undefined {
  const image = imageCache.get(key);
  if (image) {
    imageCache.delete(key);
    imageCache.set(key, image);
  }
  return image;
}

function retainGeneration(image: Generation): void {
  if (!image.retired && image.users === 0) {
    idleCount--;
    idleBytes -= image.byteLength;
  }
  image.users++;
}

function releaseGeneration(image: Generation): void {
  image.users--;
  if (image.users === 0) {
    if (image.retired) {
      URL.revokeObjectURL(image.url);
    } else {
      idleCount++;
      idleBytes += image.byteLength;
    }
  }
}

function retire(image: Generation): void {
  if (image.retired) return;
  if (image.users === 0) {
    idleCount--;
    idleBytes -= image.byteLength;
  }
  image.retired = true;
  if (image.users === 0) URL.revokeObjectURL(image.url);
}

function putGeneration(key: string, image: Generation): void {
  const existing = imageCache.get(key);
  if (existing) retire(existing);
  imageCache.delete(key);
  imageCache.set(key, image);
  idleCount++;
  idleBytes += image.byteLength;
}

function pruneImages(protectedKey?: string): void {
  if (idleCount <= maxIdleImages && idleBytes <= maxIdleBytes) return;
  for (const [key, image] of imageCache) {
    if (idleCount <= maxIdleImages && idleBytes <= maxIdleBytes) break;
    if (image.users > 0 || key === protectedKey) continue;
    retire(image);
    imageCache.delete(key);
    if (!pendingImages.has(key)) requestsByKey.delete(key);
    clearFallbackAliasesForTarget(key);
  }
}

function requestSteamAsset(request: SteamImageRequest, policy: AssetPolicy, work: ArtworkWork): Promise<SteamAsset> {
  return invoke<ArrayBuffer>("get_steam_asset", {
    steamAppId: request.steamAppId,
    asset: request.asset,
    index: request.index ?? undefined,
    full: request.full,
    policy,
    screenshotIdentity: request.screenshotIdentity,
    requestId: work.requestId,
    origin: work.origin,
    publication: "display",
  }).then(decodeImageResponse<SteamAsset>);
}

async function finish(result: SteamAsset, outcome: PublicationOutcome): Promise<string | null> {
  if (!result.replacementToken) return result.cacheWarning;
  try {
    const publication = await invoke<{ cacheWarning: string | null }>("finish_steam_asset_update", { token: result.replacementToken, outcome });
    return publication.cacheWarning ?? result.cacheWarning;
  } catch (error) {
    return toMessage(error);
  }
}

function beginImageTask(request: SteamImageRequest, origin: ArtworkWork["origin"], policy: AssetPolicy): ImageTask {
  const key = imageKey(request);
  requestsByKey.set(key, request);
  const existing = pendingImages.get(key);
  if (existing && !existing.work.signal?.aborted) return existing;
  const work = createArtworkWork(origin);
  let publicationStarted: number | undefined;
  let outcome = "completed";
  const task: ImageTask = {
    work,
    policy,
    users: 0,
    promise: requestSteamAsset(request, policy, work).then(async (result) => {
      publicationStarted = performance.now();
      const previous = imageCache.get(key);
      if (previous && policy === "refresh_if_expired" && !result.replacementToken && !result.stale && result.refreshAfter === previous.refreshAt) return previous;
      if (task.users === 0) {
        await finish(result, "abandoned");
        throw cancelledRequest();
      }
      if (previous && result.stale) {
        previous.stale = true;
        previous.cacheWarning = result.cacheWarning;
        notifyImageKey(key);
        if (policy === "force_refresh") throw new Error(result.cacheWarning ?? "Could not refresh Steam images");
        return previous;
      }
      const url = URL.createObjectURL(new Blob([result.bytes], { type: result.contentType }));
      try {
        if ((previous || result.replacementToken) && typeof Image !== "undefined") {
          const candidate = new Image();
          candidate.src = url;
          await candidate.decode();
        }
      } catch (error) {
        URL.revokeObjectURL(url);
        await finish(result, "rejected");
        throw error;
      }
      if (task.users === 0) {
        URL.revokeObjectURL(url);
        await finish(result, "abandoned");
        throw cancelledRequest();
      }
      const cacheWarning = await finish(result, "displayed");
      if (task.users === 0) {
        URL.revokeObjectURL(url);
        throw cancelledRequest();
      }
      const image: Generation = {
        url,
        stale: result.stale,
        cacheWarning,
        refreshAt: result.stale ? 0 : result.refreshAfter,
        byteLength: result.bytes.byteLength,
        users: 0,
        retired: false,
      };
      putGeneration(key, image);
      const clearedFallbacks = clearFallbacksForPrimary(key);
      pruneImages(key);
      notifyImageKey(key, clearedFallbacks);
      return image;
    }).catch((error) => {
      outcome = isArtworkCancelled(error) ? "cancelled" : "failed";
      const previous = imageCache.get(key);
      if (previous && !isArtworkCancelled(error)) {
        previous.cacheWarning = toMessage(error);
        notifyImageKey(key);
      }
      throw error;
    }).finally(() => {
      const elapsed = publicationStarted === undefined ? 0 : Math.round(performance.now() - publicationStarted);
      logApplicationEvent("info", "artwork", `request_id=${work.requestId} resource=${request.asset} publication_ms=${elapsed} outcome=${outcome}`);
      if (pendingImages.get(key) === task) {
        pendingImages.delete(key);
        if (!imageCache.has(key)) requestsByKey.delete(key);
      }
      work.release();
    }),
  };
  pendingImages.set(key, task);
  return task;
}

function acquirePrimary(request: SteamImageRequest, origin: ArtworkWork["origin"], policy: AssetPolicy): PrimaryImage {
  const key = imageKey(request);
  const cached = policy === "cache_or_fetch" ? touch(key) : undefined;
  let generation = cached;
  let released = false;
  let task: ImageTask | undefined;
  let promise: Promise<Generation>;
  if (cached) {
    retainGeneration(cached);
    promise = Promise.resolve(cached);
  } else {
    const started = beginImageTask(request, origin, policy);
    started.users++;
    task = started;
    promise = started.promise.then((image) => {
      if (!released) {
        generation = image;
        retainGeneration(image);
      }
      return image;
    });
  }
  return {
    image: cached,
    promise,
    release() {
      if (released) return;
      released = true;
      if (generation) releaseGeneration(generation);
      if (task && --task.users === 0 && pendingImages.get(key) === task) task.work.release();
      pruneImages(key);
    },
  };
}

export function acquireSteamImage(request: SteamImageRequest, origin: ArtworkWork["origin"] = "visible"): { image: SteamImage | undefined; promise: Promise<SteamImage>; release(): void } {
  const retained = retainSteamImage(request);
  if (retained) return { image: retained, promise: Promise.resolve(retained), release: retained.release };
  const primary = acquirePrimary(request, origin, "cache_or_fetch");
  let fallback: PrimaryImage | undefined;
  let released = false;
  const promise = primary.promise.catch(async (error) => {
    if (request.fallbackAsset === null || isArtworkCancelled(error) || released) throw error;
    const fallbackRequest = { ...request, asset: request.fallbackAsset, fallbackAsset: null };
    fallback = acquirePrimary(fallbackRequest, origin, "cache_or_fetch");
    const image = await fallback.promise;
    if (!released) setFallbackImage(request, imageKey(fallbackRequest));
    return image;
  }).then((image) => {
    const opening = openRefreshes.get(request.steamAppId);
    if (opening && !opening.checked.has(imageKey(request)) && !opening.work.signal?.aborted) {
      opening.checked.add(imageKey(request));
      queueMicrotask(() => {
        void refreshRequest(request, "refresh_if_expired", opening.work).catch((error: unknown) => {
          if (!isArtworkCancelled(error)) logApplicationEvent("warn", "artwork", `Background artwork refresh failed; asset: ${request.asset}; ${toMessage(error)}`);
        });
      });
    }
    return image;
  });
  return {
    image: primary.image,
    promise,
    release() {
      if (released) return;
      released = true;
      primary.release();
      fallback?.release();
    },
  };
}

export function peekSteamImage(request: SteamImageRequest): SteamImage | undefined {
  return touch(resolvedKey(request));
}

export function retainSteamImage(request: SteamImageRequest): RetainedSteamImage | undefined {
  const key = resolvedKey(request);
  const image = touch(key);
  if (!image) return undefined;
  retainGeneration(image);
  let released = false;
  return {
    ...image,
    release() {
      if (released) return;
      released = true;
      releaseGeneration(image);
      pruneImages(key);
    },
  };
}

export async function loadSteamImage(request: SteamImageRequest): Promise<SteamImage> {
  const consumer = acquireSteamImage(request);
  try {
    return await consumer.promise;
  } finally {
    consumer.release();
  }
}

function requestFromKey(key: string): SteamImageRequest {
  const known = requestsByKey.get(key);
  if (known) return known;
  const [steamAppId, asset, fallbackAsset, index, screenshotIdentity, full, displayWidth] = JSON.parse(key);
  return { steamAppId, asset, fallbackAsset, index, screenshotIdentity: screenshotIdentity ?? undefined, full, displayWidth: displayWidth ?? undefined };
}

// Mirrors permanent_asset in steam_assets.rs, so opening a page skips an IPC round trip for artwork that never expires.
function permanentArtwork(asset: SteamAssetKind): boolean {
  return ["hero_blur", "client_icon", "library_capsule", "library_header", "logo"].includes(asset);
}

async function refreshRequest(request: SteamImageRequest, policy: AssetPolicy, work?: ArtworkWork): Promise<void> {
  if (work?.signal?.aborted) throw cancelledRequest();
  if (policy === "refresh_if_expired" && permanentArtwork(request.asset)) return;
  const pending = pendingImages.get(imageKey(request));
  if (pending && !pending.work.signal?.aborted && pending.policy !== policy) {
    await pending.promise.then(() => undefined, () => undefined);
    if (work?.signal?.aborted) throw cancelledRequest();
  }
  const origin = request.asset === "hero_blur" ? "decorative" : request.asset === "screenshot" ? "prefetch" : "visible";
  const primary = acquirePrimary(request, origin, policy);
  let fallback: PrimaryImage | undefined;
  const cancel = () => {
    primary.release();
    fallback?.release();
  };
  work?.signal?.addEventListener("abort", cancel, { once: true });
  if (work?.signal?.aborted) cancel();
  try {
    await primary.promise;
    const reqKey = requestKey(request);
    if (deleteFallbackImage(reqKey)) {
      notifySteamImageKeys([reqKey]);
    }
  } catch (error) {
    if (work?.signal?.aborted) throw cancelledRequest();
    if (request.fallbackAsset === null || isArtworkCancelled(error)) throw error;
    const fallbackRequest = { ...request, asset: request.fallbackAsset, fallbackAsset: null };
    fallback = acquirePrimary(fallbackRequest, "visible", policy);
    await fallback.promise;
    setFallbackImage(request, imageKey(fallbackRequest));
  } finally {
    work?.signal?.removeEventListener("abort", cancel);
    cancel();
  }
}

// Adaptive artwork cached for another monitor width is left alone, so a refresh does not overwrite it with current-width bytes.
function matchesDisplayWidth(request: SteamImageRequest): boolean {
  if (request.asset !== "hero" && request.asset !== "hero_blur") return true;
  return request.displayWidth === undefined || request.displayWidth === currentDisplayWidth;
}

function refreshImages(steamAppId: number, policy: AssetPolicy, work?: ArtworkWork): Promise<void> {
  const existing = appRefreshes.get(steamAppId);
  if (existing && !existing.work?.signal?.aborted) {
    if (existing.policy === policy || policy !== "force_refresh") return existing.promise;
    const retry = () => refreshImages(steamAppId, policy, work);
    return existing.promise.then(retry, retry);
  }
  const requests = new Map<string, SteamImageRequest>();
  for (const key of imageCache.keys()) {
    const request = requestFromKey(key);
    if (request.steamAppId === steamAppId && matchesDisplayWidth(request)) requests.set(key, request);
  }
  for (const fallback of fallbackImages.values()) {
    if (fallback.request.steamAppId === steamAppId && matchesDisplayWidth(fallback.request)) requests.set(imageKey(fallback.request), fallback.request);
  }
  const opening = openRefreshes.get(steamAppId);
  if (policy === "refresh_if_expired" && opening) {
    for (const key of requests.keys()) opening.checked.add(key);
  }
  const ordered = [...requests.values()].sort((a, b) => rank(a.asset) - rank(b.asset));
  const task = Promise.allSettled(ordered.map((request) => refreshRequest(request, policy, work))).then((results) => {
    const failure = results.find((result) => result.status === "rejected" && !isArtworkCancelled(result.reason));
    if (failure?.status === "rejected") throw failure.reason;
  }).finally(() => {
    if (appRefreshes.get(steamAppId)?.promise === task) appRefreshes.delete(steamAppId);
  });
  appRefreshes.set(steamAppId, { promise: task, policy, work });
  return task;
}

function rank(asset: SteamAssetKind): number {
  if (asset === "hero" || asset === "header") return 0;
  if (asset === "logo") return 1;
  if (asset === "hero_blur") return 3;
  return 2;
}

export function refreshSteamImages(steamAppId: number): Promise<void> {
  return refreshImages(steamAppId, "force_refresh");
}

export function refreshSteamImagesOnOpen(steamAppId: number, work: ArtworkWork): Promise<void> {
  const opening = { work, checked: new Set<string>() };
  openRefreshes.set(steamAppId, opening);
  work.signal?.addEventListener("abort", () => {
    if (openRefreshes.get(steamAppId) === opening) openRefreshes.delete(steamAppId);
  }, { once: true });
  return refreshImages(steamAppId, "refresh_if_expired", work);
}

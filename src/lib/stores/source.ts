import { gameUpdates } from "./game-updates";
import { addLocalDownloadSource, addDownloadSource, assignSourceTitle, getLegioSource, refreshLegioSource, removeDownloadSource, removeSourceTitle, type SourceSnapshot } from "../services/legio-source";
import { toMessage } from "../utils/errors";
import { writable } from "svelte/store";
import { createResource } from "./resource";
import { invalidateCatalogAvailability } from "../services/catalog";

const noSourceRevision = "none";

export const source = createResource<SourceSnapshot>(
  {
    manifest: null,
    contentRevision: noSourceRevision,
    availabilityRevision: noSourceRevision,
    cachedAt: null,
    stale: false,
    warning: null,
    sources: [],
  },
  getLegioSource,
  (snapshot) => snapshot.sources.length === 0,
);

export const sourceRefreshError = writable<string | null>(null);
export const sourceActionError = writable<string | null>(null);
export const sourceBusy = writable(false);

function availabilityKey(snapshot: SourceSnapshot): string | SourceSnapshot["manifest"] {
  return snapshot.availabilityRevision ?? (snapshot.manifest === null ? noSourceRevision : snapshot.manifest);
}

let previousAvailability: string | SourceSnapshot["manifest"] = noSourceRevision;
source.subscribe((snapshot) => {
  const nextAvailability = availabilityKey(snapshot.data);
  if (nextAvailability !== previousAvailability) {
    previousAvailability = nextAvailability;
    invalidateCatalogAvailability();
  }
});

let pending: Promise<unknown> = Promise.resolve();

function changeSource(action: () => Promise<SourceSnapshot>, errorStore: typeof sourceActionError): Promise<boolean> {
  const result = pending.then(async () => {
    sourceBusy.set(true);
    errorStore.set(null);
    try {
      source.set(await action());
      await gameUpdates.reload();
      sourceRefreshError.set(null);
      return true;
    } catch (error) {
      errorStore.set(toMessage(error));
      return false;
    } finally {
      sourceBusy.set(false);
    }
  });
  pending = result;
  return result;
}

export function addSource(url: string): Promise<boolean> {
  return changeSource(() => addDownloadSource(url), sourceActionError);
}

export function addLocalSource(path: string): Promise<boolean> {
  return changeSource(() => addLocalDownloadSource(path), sourceActionError);
}

export function assignTitle(sourceId: string, title: string, steamAppId: number): Promise<boolean> {
  return changeSource(() => assignSourceTitle(sourceId, title, steamAppId), sourceActionError);
}

export function removeTitle(sourceId: string, title: string): Promise<boolean> {
  return changeSource(() => removeSourceTitle(sourceId, title), sourceActionError);
}

export function removeSource(id: string): Promise<boolean> {
  return changeSource(() => removeDownloadSource(id), sourceActionError);
}

export async function refreshSource(sourceId?: string): Promise<void> {
  await changeSource(() => refreshLegioSource(sourceId), sourceRefreshError);
}

import { language } from "../i18n";
import { get, writable } from "svelte/store";
import {
  getSteamDetails,
  type SteamDetails,
  type SteamDetailsResult,
} from "../services/steam-metadata";
import { toMessage } from "../utils/errors";
import { createArtworkWork, isArtworkCancelled, type ArtworkWork } from "../services/artwork-work";
import type { DetailsPolicy } from "../services/steam-metadata";
import { libraryLoadFailure } from "./library-notices";
import type { LoadStatus } from "./resource";

export interface SteamDetailsState {
  status: LoadStatus;
  details: SteamDetails | null;
  cachedAt: number | null;
  stale: boolean;
  error: string | null;
}

const idle: SteamDetailsState = {
  status: "idle",
  details: null,
  cachedAt: null,
  stale: false,
  error: null,
};

export const steamDetails = writable<Record<number, SteamDetailsState>>({});

const generations = new Map<number, number>();
interface MetadataTask {
  promise: Promise<SteamDetailsResult>;
  work: ArtworkWork;
  consumers: Set<ArtworkWork>;
}
const inflight = new Map<number, MetadataTask>();

language.subscribe(() => {
  for (const [id, generation] of generations) generations.set(id, generation + 1);
  for (const task of inflight.values()) task.work.release();
  inflight.clear();
  steamDetails.set({});
});

function patch(steamAppId: number, values: Partial<SteamDetailsState>): void {
  steamDetails.update((all) => ({ ...all, [steamAppId]: { ...(all[steamAppId] ?? idle), ...values } }));
}

function retainMetadata(task: MetadataTask, consumer: ArtworkWork, owned: boolean): Promise<SteamDetailsResult> {
  task.consumers.add(consumer);
  const release = () => {
    task.consumers.delete(consumer);
    if (task.consumers.size === 0) task.work.release();
  };
  consumer.signal?.addEventListener("abort", release, { once: true });
  if (consumer.signal?.aborted) release();
  return task.promise.finally(() => {
    consumer.signal?.removeEventListener("abort", release);
    release();
    if (owned) consumer.release();
  });
}

export function loadSteamDetails(
  steamAppId: number,
  policy: DetailsPolicy = "cache_or_fetch",
  suppliedWork?: ArtworkWork,
): Promise<SteamDetailsResult> {
  const consumer = suppliedWork ?? createArtworkWork("visible");
  if (policy !== "force_refresh") {
    const pending = inflight.get(steamAppId);
    if (pending !== undefined && !pending.work.signal?.aborted) return retainMetadata(pending, consumer, !suppliedWork);
  }
  const generation = (generations.get(steamAppId) ?? 0) + 1;
  generations.set(steamAppId, generation);
  const work = createArtworkWork(consumer.origin);
  const abandoned = () => {
    if (generations.get(steamAppId) === generation) {
      const previous = get(steamDetails)[steamAppId];
      patch(steamAppId, { status: previous?.details ? "ready" : "idle", error: null });
    }
  };
  work.signal?.addEventListener("abort", abandoned, { once: true });
  const promise = (async () => {
    const previous = get(steamDetails)[steamAppId];
    patch(steamAppId, { status: previous?.details ? "ready" : "loading", error: null });
    try {
      const result = await getSteamDetails(steamAppId, policy, work);
      if (generations.get(steamAppId) === generation && !work.signal?.aborted) patch(steamAppId, {
        status: result.details === null ? "empty" : "ready",
        details: result.details,
        cachedAt: result.cachedAt,
        stale: result.stale,
        error: null,
      });
      return result;
    } catch (error) {
      if (generations.get(steamAppId) === generation && !work.signal?.aborted && !isArtworkCancelled(error)) {
        const previous = get(steamDetails)[steamAppId];
        patch(steamAppId, { status: previous?.details ? "ready" : "error", stale: true, error: toMessage(error) });
      }
      throw error;
    } finally {
      work.signal?.removeEventListener("abort", abandoned);
      work.release();
      if (generations.get(steamAppId) === generation) inflight.delete(steamAppId);
    }
  })();
  const task: MetadataTask = { promise, work, consumers: new Set() };
  inflight.set(steamAppId, task);
  return retainMetadata(task, consumer, !suppliedWork);
}

const detailFailures = new Map<number, ReturnType<typeof libraryLoadFailure>>();

export async function loadSteamDetailsWithFeedback(
  steamAppId: number,
  policy: DetailsPolicy,
  work?: ArtworkWork,
): Promise<SteamDetailsResult> {
  let report = detailFailures.get(steamAppId);
  if (report === undefined) {
    report = libraryLoadFailure("Impossibile caricare i dettagli Steam.", () =>
      loadSteamDetailsWithFeedback(steamAppId, "force_refresh").catch(() => undefined));
    detailFailures.set(steamAppId, report);
  }
  try {
    const result = await loadSteamDetails(steamAppId, policy, work);
    report(null);
    return result;
  } catch (cause) {
    if (!isArtworkCancelled(cause) && !work?.signal?.aborted) report(toMessage(cause));
    throw cause;
  }
}

export function ensureSteamDetails(steamAppId: number, { notify = false } = {}): () => void {
  const existing = get(steamDetails)[steamAppId];
  if (existing !== undefined && (existing.status === "ready" || existing.status === "empty")) return () => {};
  const work = createArtworkWork("visible");
  const load = notify ? loadSteamDetailsWithFeedback : loadSteamDetails;
  void load(steamAppId, "cache_or_fetch", work).catch((error: unknown) => {
    if (!isArtworkCancelled(error)) console.error("Could not load Steam details", error);
  }).finally(() => work.release());
  return () => work.release();
}

export async function refreshSteamDetailsOnOpen(steamAppId: number, work: ArtworkWork): Promise<void> {
  if (!get(steamDetails)[steamAppId]?.details) await loadSteamDetailsWithFeedback(steamAppId, "cache_or_fetch", work);
  await loadSteamDetailsWithFeedback(steamAppId, "refresh_if_expired", work);
}

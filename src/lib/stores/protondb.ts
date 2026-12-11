import { get, writable } from "svelte/store";
import { getProtonDbSummary, type ProtonDbSummary } from "../services/protondb";
import { appInfo } from "./app-info";
import type { LoadStatus } from "./resource";

export interface ProtonDbState {
  status: LoadStatus;
  summary: ProtonDbSummary | null;
  fetchedAt?: number;
}

const CACHE_TTL_MS = 15 * 60 * 1000;

export const protonDb = writable<Record<number, ProtonDbState>>({});

const inflight = new Map<number, Promise<void>>();

function patch(steamAppId: number, state: ProtonDbState): void {
  protonDb.update((all) => ({ ...all, [steamAppId]: state }));
}

// Linux only. A failure leaves no rating: the backend logs it and the page shows nothing.
export function ensureProtonDb(steamAppId: number): Promise<void> {
  if (get(appInfo).data.platform !== "linux") return Promise.resolve();
  const current = get(protonDb)[steamAppId];
  const fresh =
    current !== undefined
    && (current.status === "ready" || current.status === "empty")
    && current.fetchedAt !== undefined
    && Date.now() - current.fetchedAt < CACHE_TTL_MS;
  if (fresh) return Promise.resolve();
  const pending = inflight.get(steamAppId);
  if (pending !== undefined) return pending;
  const previousSummary = current?.summary ?? null;
  patch(steamAppId, {
    status: previousSummary !== null ? "ready" : "loading",
    summary: previousSummary,
    fetchedAt: current?.fetchedAt,
  });
  const request = getProtonDbSummary(steamAppId)
    .then(
      ({ summary }) => patch(steamAppId, {
        status: summary === null ? "empty" : "ready",
        summary,
        fetchedAt: Date.now(),
      }),
      () => patch(steamAppId, { status: "error", summary: previousSummary }),
    )
    .finally(() => inflight.delete(steamAppId));
  inflight.set(steamAppId, request);
  return request;
}

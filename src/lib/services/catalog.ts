import { invoke } from "./invoke";

export type CatalogSort = "relevance" | "name_asc" | "name_desc";
export type CatalogAvailability = "all" | "available" | "verified";
export interface CatalogOptions {
  sort: CatalogSort;
  availability: CatalogAvailability;
}

const defaults: CatalogOptions = { sort: "relevance", availability: "all" };

export interface CatalogGame {
  steamAppId: number;
  name: string;
  availability: "unknown" | "unavailable" | "verified" | "unverified";
}

export interface CatalogSearch {
  generation: number;
  offset: number;
  games: CatalogGame[];
  total: number;
  nextOffset: number | null;
  nextRemoteOffset: number | null;
  cachedAt: number | null;
  stale: boolean;
}

export async function searchCatalog(query: string, limit?: number, options: CatalogOptions = defaults, offset = 0): Promise<CatalogSearch | null> {
  const started = sourceRevision;
  const result = await invoke<CatalogSearch>("search_catalog", { query, limit, options, offset });
  observeGeneration(result);
  return started === sourceRevision && isCurrentCatalogSearch(result) ? result : null;
}

export async function refreshCatalogPage(query: string, skip: number, limit?: number, options: CatalogOptions = defaults, offset = 0): Promise<CatalogSearch> {
  const result = await invoke<CatalogSearch>("refresh_catalog", { query, skip, limit, options, offset });
  observeGeneration(result);
  return result;
}

const recent = new Map<string, { result: CatalogSearch; at: number }>();
const pending = new Map<string, Promise<CatalogSearch | null>>();
const maxAge = 24 * 60 * 60 * 1000;
let sourceRevision = 0;
let generation = 0;

function observeGeneration(result: CatalogSearch): void {
  if (result.generation > generation) {
    generation = result.generation;
    recent.clear();
  }
}

export function isCurrentCatalogSearch(result: CatalogSearch): boolean {
  return result.generation === generation;
}

function cacheKey(query: string, options: CatalogOptions): string {
  return JSON.stringify([query.trim().toLowerCase(), options.sort, options.availability]);
}

export function invalidateCatalogAvailability(): void {
  sourceRevision++;
  recent.clear();
  pending.clear();
}

export function cachedCatalogSearch(query: string, options: CatalogOptions = defaults): CatalogSearch | null {
  const entry = recent.get(cacheKey(query, options));
  return entry !== undefined && Date.now() - entry.at < maxAge ? entry.result : null;
}

export function refreshCatalogCached(query: string, options: CatalogOptions = defaults): Promise<CatalogSearch | null> {
  const key = cacheKey(query, options);
  const cached = cachedCatalogSearch(query, options);
  if (cached !== null) return Promise.resolve(cached);
  const active = pending.get(key);
  if (active !== undefined) return active;
  const started = sourceRevision;
  const request = refreshCatalogPage(query, 0, undefined, options).then((result) => {
    if (started !== sourceRevision || !isCurrentCatalogSearch(result)) return null;
    recent.delete(key);
    recent.set(key, { result, at: Date.now() });
    if (recent.size > 100) {
      const oldest = recent.keys().next().value;
      if (oldest !== undefined) recent.delete(oldest);
    }
    return result;
  }).finally(() => {
    if (pending.get(key) === request) pending.delete(key);
  });
  pending.set(key, request);
  return request;
}

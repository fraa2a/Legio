import { get, writable } from "svelte/store";
import { cachedCatalogSearch, refreshCatalogCached, refreshCatalogPage, rememberCatalogSearch, searchCatalog, type CatalogGame, type CatalogSearch, type CatalogOptions } from "../services/catalog";
import type { SourceSnapshot } from "../services/legio-source";
import { toMessage } from "../utils/errors";
import type { LoadStatus } from "./resource";
import { source } from "./source";

interface CatalogState {
  query: string;
  options: CatalogOptions;
  status: LoadStatus;
  results: CatalogGame[];
  total: number;
  nextOffset: number | null;
  stale: boolean;
  refreshing: boolean;
  error: string | null;
}

const initial: CatalogState = {
  query: "",
  options: { sort: "relevance", availability: "all" },
  status: "idle",
  results: [],
  total: 0,
  nextOffset: null,
  stale: false,
  refreshing: false,
  error: null,
};

export const catalog = writable<CatalogState>(initial);

const noSourceRevision = "none";

interface SourceRevision {
  availability: string | SourceSnapshot["manifest"];
  content: string | SourceSnapshot["manifest"];
}

function sourceRevisionOf(snapshot: SourceSnapshot): SourceRevision {
  const fallback = snapshot.manifest === null ? noSourceRevision : snapshot.manifest;
  return {
    availability: snapshot.availabilityRevision ?? fallback,
    content: snapshot.contentRevision ?? fallback,
  };
}

function sameSourceRevision(left: SourceRevision, right: SourceRevision): boolean {
  return left.availability === right.availability && left.content === right.content;
}

let requestId = 0;
let previousRevision = sourceRevisionOf(get(source).data);

source.subscribe(({ data }) => {
  const nextRevision = sourceRevisionOf(data);
  if (!sameSourceRevision(nextRevision, previousRevision)) {
    previousRevision = nextRevision;
    requestId++;
  }
});

function applySearch(state: CatalogState, search: CatalogSearch, refreshing: boolean): CatalogState {
  return {
    ...state,
    status: search.games.length === 0 ? "empty" : "ready",
    results: search.games,
    total: search.total,
    nextOffset: search.nextOffset,
    stale: search.stale,
    refreshing,
    error: null,
  };
}

export async function runCatalogSearch(query: string, options: CatalogOptions = get(catalog).options, forceRefresh = false): Promise<void> {
  const request = ++requestId;
  const trimmed = query.trim();
  options = { ...options };
  const cached = forceRefresh ? null : cachedCatalogSearch(trimmed, options);
  if (cached !== null) {
    catalog.update((state) => applySearch({ ...state, query: trimmed, options }, cached, false));
    return;
  }
  catalog.update(() => ({ ...initial, query: trimmed, options, status: "loading" }));

  let local: CatalogSearch;
  try {
    local = await searchCatalog(trimmed, undefined, options);
  } catch (error) {
    if (request !== requestId) return;
    catalog.update((state) => ({ ...state, status: "error", refreshing: false, error: toMessage(error) }));
    return;
  }
  if (request !== requestId) return;
  catalog.update((state) => applySearch(state, local, true));

  try {
    const fresh = await refreshCatalogCached(trimmed, options, forceRefresh);
    if (request !== requestId) return;
    catalog.update((state) => applySearch(state, fresh, false));
  } catch (error) {
    if (request !== requestId) return;
    catalog.update((state) => ({ ...state, refreshing: false, error: toMessage(error) }));
  }
}

export async function loadMoreCatalog(query: string, limit: number): Promise<void> {
  const current = get(catalog);
  if (current.query !== query.trim() || current.refreshing) return;
  const request = requestId;
  catalog.update((state) => ({ ...state, refreshing: true, error: null }));
  try {
    let result: CatalogSearch | null = null;
    if (current.total > current.results.length) {
      result = { ...await searchCatalog(current.query, limit, current.options), nextOffset: current.nextOffset };
      if (request === requestId) rememberCatalogSearch(current.query, result, current.options);
    } else if (current.nextOffset !== null) {
      result = await refreshCatalogPage(current.query, current.nextOffset, limit, current.options);
    }
    if (request !== requestId) return;
    if (result !== null) catalog.update((state) => applySearch(state, result, false));
    else catalog.update((state) => ({ ...state, refreshing: false }));
  } catch (error) {
    if (request === requestId) catalog.update((state) => ({ ...state, refreshing: false, error: toMessage(error) }));
  }
}

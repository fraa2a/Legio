import { showToast } from "./toast";
import { t } from "../i18n";
import { get, writable } from "svelte/store";
import { isCurrentCatalogSearch, refreshCatalogPage, searchCatalog, type CatalogGame, type CatalogSearch, type CatalogOptions } from "../services/catalog";
import type { SourceSnapshot } from "../services/legio-source";
import { toMessage } from "../utils/errors";
import { pageCountFor, pageSize } from "../utils/pagination";
import type { LoadStatus } from "./resource";
import { source } from "./source";

interface CatalogState {
  query: string;
  options: CatalogOptions;
  status: LoadStatus;
  results: CatalogGame[];
  offset: number;
  total: number;
  nextRemoteOffset: number | null;
  stale: boolean;
  refreshing: boolean;
  error: string | null;
}

const initial: CatalogState = {
  query: "",
  options: { sort: "relevance", availability: "all" },
  status: "idle",
  results: [],
  offset: 0,
  total: 0,
  nextRemoteOffset: null,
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

// Pages share the active query, options and source revisions.
const pages = new Map<number, CatalogSearch>();
let requestId = 0;
let retry: (() => Promise<void>) | null = null;
let previousRevision = sourceRevisionOf(get(source).data);

source.subscribe(({ data }) => {
  const nextRevision = sourceRevisionOf(data);
  if (!sameSourceRevision(nextRevision, previousRevision)) {
    previousRevision = nextRevision;
    cancelCatalogSearch();
    pages.clear();
  }
});

export function cancelCatalogSearch(): void {
  requestId++;
  retry = null;
}

export function retryCatalogSearch(): void {
  lastFailure = null;
  void retry?.();
}

function showPage(search: CatalogSearch, nextRemoteOffset: number | null, refreshing: boolean): void {
  const first = pages.values().next().value;
  if (first && first.generation !== search.generation) pages.clear();
  pages.delete(search.offset);
  pages.set(search.offset, search);
  if (pages.size > 100) {
    const oldest = pages.keys().next().value;
    if (oldest !== undefined) pages.delete(oldest);
  }
  catalog.update((state) => ({
    ...state,
    status: search.games.length > 0 ? "ready" : refreshing ? "loading" : "empty",
    results: search.games,
    offset: search.offset,
    total: search.total,
    nextRemoteOffset,
    stale: search.stale,
    refreshing,
    error: null,
  }));
}

async function readPage(request: number, offset: number, nextRemoteOffset: number | null, refreshing: boolean, result: CatalogSearch | null = null): Promise<void> {
  const { query, options } = get(catalog);
  while (request === requestId) {
    if (result !== null && isCurrentCatalogSearch(result)) {
      const lastOffset = (pageCountFor(result.total) - 1) * pageSize;
      if (result.offset <= lastOffset) {
        if (!refreshing) lastFailure = null;
        showPage(result, nextRemoteOffset, refreshing);
        return;
      }
      // A refresh may not add enough matches to fill the requested page.
      offset = lastOffset;
    }
    result = await searchCatalog(query, pageSize, options, offset);
  }
}

let lastFailure: string | null = null;

function reportError(error: unknown, status: LoadStatus, action: () => Promise<void>): void {
  retry = action;
  const detail = toMessage(error);
  catalog.update((state) => ({ ...state, status, refreshing: false, error: detail }));
  const { query, options, offset } = get(catalog);
  const key = JSON.stringify([query, options, offset, detail]);
  if (lastFailure !== key) {
    lastFailure = key;
    showToast(t("Ricerca nello store non riuscita."), "error", { detail, onRetry: () => {
      const current = get(catalog);
      if (lastFailure !== key || current.query !== query || current.options.sort !== options.sort || current.options.availability !== options.availability || current.refreshing) return;
      lastFailure = null;
      void action();
    } });
  }
}

export async function runCatalogSearch(query: string, options: CatalogOptions = get(catalog).options, retainPage = false): Promise<void> {
  const request = ++requestId;
  retry = null;
  pages.clear();
  const trimmed = query.trim();
  options = { ...options };
  const previous = retainPage ? get(catalog) : initial;
  catalog.set({ ...previous, query: trimmed, options, status: previous.results.length ? "ready" : "loading", refreshing: true, error: null });

  let loadedLocal = false;
  try {
    await readPage(request, 0, previous.nextRemoteOffset, true);
    if (request !== requestId) return;
    loadedLocal = true;

    const fresh = await refreshCatalogPage(trimmed, 0, pageSize, options);
    if (request !== requestId) return;
    await readPage(request, 0, fresh.nextRemoteOffset, false, fresh);
  } catch (error) {
    if (request !== requestId) return;
    const status = get(catalog).results.length > 0 ? "ready" : loadedLocal ? "empty" : "error";
    reportError(error, status, () => runCatalogSearch(trimmed, options, true));
  }
}

export async function loadCatalogPage(page: number): Promise<void> {
  const current = get(catalog);
  const pageCount = pageCountFor(current.total);
  const offset = (page - 1) * pageSize;
  if (current.refreshing || offset === current.offset || page < 1 || page > pageCount + 1) return;
  const skip = page > pageCount ? current.nextRemoteOffset : null;
  if (page > pageCount && skip === null) return;
  const request = ++requestId;
  retry = null;
  const cached = pages.get(offset);
  if (skip === null && cached !== undefined && isCurrentCatalogSearch(cached)) {
    showPage(cached, current.nextRemoteOffset, false);
    return;
  }

  catalog.update((state) => ({ ...state, refreshing: true, error: null }));
  try {
    const fresh = skip === null ? null : await refreshCatalogPage(current.query, skip, pageSize, current.options, offset);
    if (request !== requestId) return;
    await readPage(request, offset, fresh === null ? current.nextRemoteOffset : fresh.nextRemoteOffset, false, fresh);
  } catch (error) {
    if (request === requestId) reportError(error, current.status, () => loadCatalogPage(page));
  }
}

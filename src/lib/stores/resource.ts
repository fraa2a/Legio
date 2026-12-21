import { derived, get, writable, type Readable } from "svelte/store";
import { toMessage } from "../utils/errors";

export type LoadStatus = "idle" | "loading" | "ready" | "empty" | "error";

export interface LoadState<T> {
  status: LoadStatus;
  data: T;
  error: string | null;
}

// Memoizes a projection on the resource's data reference so status-only transitions
// (e.g. ready -> loading) do not rebuild maps or derived indexes.
export function derivedData<T, U>(resource: Readable<LoadState<T>>, project: (data: T) => U): Readable<U> {
  let initialized = false;
  let lastData: T;
  let lastValue: U;
  return derived(resource, (state) => {
    if (!initialized || state.data !== lastData) {
      initialized = true;
      lastData = state.data;
      lastValue = project(state.data);
    }
    return lastValue;
  });
}

type Resource<T> = Readable<LoadState<T>> & {
  load: () => Promise<void>;
  reload: () => Promise<void>;
  refresh: () => Promise<void>;
  set: (data: T) => void;
  patch: (update: (data: T) => T) => void;
};

export function createResource<T>(
  initial: T,
  loadValue: () => Promise<T>,
  isEmpty: (data: T) => boolean = () => false,
): Resource<T> {
  const state = writable<LoadState<T>>({ status: "idle", data: initial, error: null });
  let requestId = 0;
  let pending: Promise<void> | null = null;
  let dirty = false;
  let cycle = 0;

  async function read(): Promise<void> {
    const request = ++requestId;
    state.update((previous) => ({ status: "loading", data: previous.data, error: null }));
    try {
      const data = await loadValue();
      if (request !== requestId) return;
      state.set({ status: isEmpty(data) ? "empty" : "ready", data, error: null });
    } catch (error) {
      if (request !== requestId) return;
      state.update((previous) => ({ status: "error", data: previous.data, error: toMessage(error) }));
    }
  }

  function load(): Promise<void> {
    if (pending !== null) return pending;
    const current = ++cycle;
    const request = (async () => {
      do {
        dirty = false;
        await read();
      } while (dirty && cycle === current);
    })().finally(() => {
      if (pending === request) pending = null;
    });
    pending = request;
    return request;
  }

  function reload(): Promise<void> {
    requestId += 1;
    dirty = true;
    return load();
  }

  // Unlike reload, the read in progress still publishes, so repeated events cannot starve it.
  function refresh(): Promise<void> {
    dirty = true;
    return load();
  }

  function set(data: T): void {
    requestId += 1;
    pending = null;
    cycle += 1;
    dirty = false;
    state.set({ status: isEmpty(data) ? "empty" : "ready", data, error: null });
  }

  function patch(update: (data: T) => T): void {
    const current = get(state);
    const data = update(current.data);
    if (current.status !== "loading") return set(data);
    // Keep the original load promise alive until a full post-mutation read completes.
    requestId += 1;
    dirty = true;
    state.set({ ...current, data });
  }

  return { subscribe: state.subscribe, load, reload, refresh, set, patch };
}

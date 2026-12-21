import { onDestroy } from "svelte";
import { createSaveQueue } from "./save-queue";

const autosaveDelay = 500;

interface AutosaveOptions {
  // Read inside an effect: true while there is a change worth saving.
  due: () => boolean;
  save: () => Promise<void>;
  // Runs synchronously when the component is destroyed. The returned save runs after any save in progress.
  finalSave: () => (() => Promise<void>) | null;
}

// Saves a draft once it stops changing for a moment, and once more when the component goes away.
// Must be called while a component initializes.
export function createAutosave({ due, save, finalSave }: AutosaveOptions): { run: (save: () => Promise<void>) => Promise<void> } {
  const queue = createSaveQueue();

  $effect(() => {
    if (!due()) return;
    const timer = setTimeout(() => void save(), autosaveDelay);
    return () => clearTimeout(timer);
  });

  onDestroy(() => {
    const last = finalSave();
    if (last === null) return;
    queue.flush(last).catch((reason: unknown) => console.error("Could not finish saving settings", reason));
  });

  return { run: queue.run };
}

export interface DraftAutosaveOptions<T> {
  // Captures the current editable draft (plain snapshot safe to persist).
  capture: () => T;
  // Produces a stable comparison key for the draft.
  serialize?: (draft: T) => string;
  // Persists the captured draft; returns the canonical persisted draft (or void to reuse `draft`).
  persist: (draft: T, snapshot: string) => Promise<T | void>;
  // Optional error handler; failed snapshot is remembered until the draft changes.
  onError?: (error: unknown) => void;
}

export interface DraftAutosave<T> {
  readonly saving: boolean;
  readonly dirty: boolean;
  setBaseline: (draft: T) => void;
  clearBaseline: () => void;
  saveNow: () => Promise<void>;
}

// Consolidates baseline tracking, in-flight save locking, failed-snapshot suppression,
// and final flush on destroy on top of createAutosave.
export function createDraftAutosave<T>({
  capture,
  serialize = (value) => JSON.stringify(value),
  persist,
  onError,
}: DraftAutosaveOptions<T>): DraftAutosave<T> {
  let baseline = $state<string | null>(null);
  let saving = $state(false);
  let failedSnapshot = $state<string | null>(null);

  const currentSnapshot = $derived(serialize(capture()));
  const dirty = $derived(baseline !== null && currentSnapshot !== baseline);

  async function execute(draft: T, snapshot: string): Promise<void> {
    saving = true;
    try {
      const saved = await persist(draft, snapshot);
      baseline = saved === undefined ? snapshot : serialize(saved);
      failedSnapshot = null;
    } catch (error) {
      failedSnapshot = snapshot;
      onError?.(error);
    } finally {
      saving = false;
    }
  }

  const autosave = createAutosave({
    due: () => dirty && !saving && currentSnapshot !== failedSnapshot,
    save: () => {
      const draft = capture();
      const snapshot = serialize(draft);
      return autosave.run(() => execute(draft, snapshot));
    },
    finalSave: () => {
      if (baseline === null || currentSnapshot === failedSnapshot) return null;
      const draft = capture();
      const snapshot = serialize(draft);
      return async () => {
        if (baseline !== null && snapshot !== baseline && snapshot !== failedSnapshot) {
          await execute(draft, snapshot);
        }
      };
    },
  });

  return {
    get saving() { return saving; },
    get dirty() { return dirty; },
    setBaseline(draft: T) {
      baseline = serialize(draft);
      failedSnapshot = null;
    },
    clearBaseline() {
      baseline = null;
      failedSnapshot = null;
    },
    saveNow() {
      const draft = capture();
      const snapshot = serialize(draft);
      return autosave.run(() => execute(draft, snapshot));
    },
  };
}

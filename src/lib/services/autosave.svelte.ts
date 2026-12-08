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

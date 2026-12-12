import { writable } from "svelte/store";

export const steamImageRevision = writable(0);

const keyListeners = new Map<string, Set<() => void>>();

export function bumpSteamImageRevision(): void {
  steamImageRevision.update((value) => value + 1);
}

export function notifySteamImageKeys(keys: Iterable<string>): void {
  const notified = new Set<() => void>();
  for (const key of keys) {
    const listeners = keyListeners.get(key);
    if (!listeners) continue;
    for (const listener of [...listeners]) {
      if (!notified.has(listener)) {
        notified.add(listener);
        listener();
      }
    }
  }
}

export function subscribeSteamImageKeys(keys: readonly string[], listener: () => void): () => void {
  const uniqueKeys = [...new Set(keys)];
  for (const key of uniqueKeys) {
    let listeners = keyListeners.get(key);
    if (!listeners) {
      listeners = new Set();
      keyListeners.set(key, listeners);
    }
    listeners.add(listener);
  }
  return () => {
    for (const key of uniqueKeys) {
      const listeners = keyListeners.get(key);
      if (!listeners) continue;
      listeners.delete(listener);
      if (listeners.size === 0) keyListeners.delete(key);
    }
  };
}

import { writable } from "svelte/store";

export const gameArtworkRevision = writable<Record<string, number>>({});

export function bumpGameArtworkRevision(key: string): void {
  gameArtworkRevision.update((revisions) => ({ ...revisions, [key]: (revisions[key] ?? 0) + 1 }));
}

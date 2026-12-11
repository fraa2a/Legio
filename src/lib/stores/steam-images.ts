import { writable } from "svelte/store";

export const steamImageRevision = writable(0);

export function bumpSteamImageRevision(): void {
  steamImageRevision.update((value) => value + 1);
}

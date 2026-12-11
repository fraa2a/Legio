import { derived, writable } from "svelte/store";
import { getModLinkHandler, observeModLinks, takeModLinks, type LinkHandler, type ModLinkRequest } from "../services/mod-links";
import { toMessage } from "../utils/errors";
import { createLinkQueue } from "./link-queue";
import { updateSettings } from "./settings";
import { showToast } from "./toast";

const queue = writable<readonly ModLinkRequest[]>([]);

// Links are handled one at a time, in the order they arrived.
export const currentModLink = derived(queue, (requests) => requests[0] ?? null);

export function dismissModLink(): void {
  queue.update((requests) => requests.slice(1));
}

export const startModLinks = createLinkQueue({
  observe: observeModLinks,
  async drain() {
    const pending = await takeModLinks();
    if (pending.length > 0) queue.update((requests) => [...requests, ...pending]);
  },
  onDrainError(error) {
    showToast(toMessage(error), "error");
  },
  onStartError(error) {
    showToast(toMessage(error), "error");
  },
});

// Turning the option off is always saved. The returned handler is who still opens the links, so the page can say so.
export async function setModLinksEnabled(enabled: boolean): Promise<LinkHandler | null> {
  await updateSettings({ thunderstoreLinksEnabled: enabled });
  return enabled ? null : getModLinkHandler();
}

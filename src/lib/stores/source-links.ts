import { derived, writable } from "svelte/store";
import type { AppearanceProfile } from "../services/appearance";
import { observeSourceLinks, takeSourceLinks } from "../services/legio-source";
import { toMessage } from "../utils/errors";
import { createLinkQueue } from "./link-queue";
import { openSettings } from "./navigation";
import { sourceActionError } from "./source";

export const sourceLinkRegistrationError = writable<string | null>(null);

const queue = writable<readonly string[]>([]);

// A link only proposes a source: it is added after the user confirms, one link at a time.
export const currentSourceLink = derived(queue, (urls) => urls[0] ?? null);

export function dismissSourceLink(): void {
  queue.update((urls) => urls.slice(1));
}

const themeQueue = writable<readonly AppearanceProfile[]>([]);

// A theme link only proposes a look: it is applied after the user confirms.
export const currentThemeLink = derived(themeQueue, (profiles) => profiles[0] ?? null);

export function dismissThemeLink(): void {
  themeQueue.update((profiles) => profiles.slice(1));
}

export const startSourceLinks = createLinkQueue({
  observe: observeSourceLinks,
  async drain() {
    const pending = await takeSourceLinks();
    sourceLinkRegistrationError.set(pending.registrationError);
    for (const request of pending.requests) {
      if (request.theme) {
        const theme = request.theme;
        themeQueue.update((profiles) => [...profiles, theme]);
        continue;
      }
      openSettings("sources");
      if (request.error !== null) sourceActionError.set(request.error);
      else if (request.url !== null) {
        const url = request.url;
        queue.update((urls) => (urls.includes(url) ? urls : [...urls, url]));
      }
    }
  },
  onDrainError(error) {
    openSettings("sources");
    sourceActionError.set(toMessage(error));
  },
  onStartError(error) {
    sourceLinkRegistrationError.set(toMessage(error));
  },
});

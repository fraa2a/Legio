import { showToast } from "./toast";
import { t } from "../i18n";
import { derived, writable } from "svelte/store";
import type { AppearanceProfile } from "../services/appearance";
import { observeSourceLinks, takeSourceLinks } from "../services/legio-source";
import { toMessage } from "../utils/errors";
import { createLinkQueue } from "./link-queue";
import { openSettings } from "./navigation";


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

let lastRegistrationError: string | null = null;

function reportRegistrationError(detail: string | null): void {
  if (detail !== null && detail !== lastRegistrationError) {
    showToast(t("Impossibile registrare i collegamenti di Legio."), "error", { detail });
  }
  lastRegistrationError = detail;
}

export const startSourceLinks = createLinkQueue({
  observe: observeSourceLinks,
  async drain() {
    const pending = await takeSourceLinks();
    reportRegistrationError(pending.registrationError);
    for (const request of pending.requests) {
      if (request.theme) {
        const theme = request.theme;
        themeQueue.update((profiles) => [...profiles, theme]);
        continue;
      }
      openSettings("sources");
      if (request.error !== null) showToast(t("Collegamento Legio non valido."), "error", { detail: request.error });
      else if (request.url !== null) {
        const url = request.url;
        queue.update((urls) => (urls.includes(url) ? urls : [...urls, url]));
      }
    }
  },
  onDrainError(error) {
    openSettings("sources");
    showToast(t("Impossibile leggere il collegamento Legio."), "error", { detail: toMessage(error) });
  },
  onStartError(error) {
    reportRegistrationError(toMessage(error));
  },
});

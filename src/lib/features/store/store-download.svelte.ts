import { showToast } from "../../stores/toast";
import { get } from "svelte/store";
import { t, language } from "../../i18n";
import { forecastDownloadSpace } from "../../services/downloads";
import type { SourceEntry } from "../../services/legio-source";
import { queueJob } from "../../stores/downloads";
import { onlyUsableLibrary } from "../../stores/game-libraries";
import { toMessage } from "../../utils/errors";
import { spaceWarning, type SpaceWarning } from "../downloads/space-forecast";
import type { SourceReleaseStatus } from "./source-status";

export interface DownloadTarget {
  steamAppId: number;
  release: SourceReleaseStatus | null;
  sizeBytes: number | null;
  // A mirror the user picked, or null to let the backend choose.
  preferredUri: string | null;
}

interface PendingTrust {
  entry: SourceEntry;
  preferredUri: string | null;
}

// Downloading a store release: pick a library, warn about disk space, confirm an unverified
// release, then queue the job.
export class StoreDownload {
  queueing = $state(false);
  choosingLibrary = $state(false);
  libraryPickerOpen = $state(false);
  spaceCheck = $state<SpaceWarning | null>(null);
  pendingTrust = $state<PendingTrust | null>(null);
  #libraryId: string | null = null;
  readonly #target: () => DownloadTarget;

  constructor(target: () => DownloadTarget) {
    this.#target = target;
  }

  request = async (): Promise<void> => {
    if (this.#target().release === null || this.choosingLibrary) return;
    this.choosingLibrary = true;
    try {
      const library = await onlyUsableLibrary(this.#target().sizeBytes);
      if (library === null) this.libraryPickerOpen = true;
      else void this.downloadTo(library.id);
    } finally {
      this.choosingLibrary = false;
    }
  };

  downloadTo = async (libraryId: string): Promise<void> => {
    this.libraryPickerOpen = false;
    this.#libraryId = libraryId;
    const { release, sizeBytes } = this.#target();
    if (release === null) return;
    this.queueing = true;
    let warning: SpaceWarning | null;
    try {
      warning = spaceWarning(await forecastDownloadSpace(sizeBytes, libraryId), get(language));
    } catch (error) {
      warning = spaceWarning({ verdict: "unknown", sizeBytes, volumes: [] }, get(language));
      warning?.details.push(toMessage(error));
    } finally {
      this.queueing = false;
    }
    if (warning !== null) {
      this.spaceCheck = warning;
      showToast(warning.title, "warning", { detail: warning.details.join("\n") || undefined });
      return;
    }
    this.#confirmTrust();
  };

  acceptSpace = (): void => {
    this.spaceCheck = null;
    this.#confirmTrust();
  };

  acceptUnverified = (): void => {
    const pending = this.pendingTrust;
    this.pendingTrust = null;
    if (pending !== null) void this.#start(pending.entry, true, pending.preferredUri);
  };

  #confirmTrust(): void {
    const { release, preferredUri } = this.#target();
    if (release === null) return;
    if (release.availability === "unverified") {
      this.pendingTrust = { entry: release.entry, preferredUri };
      return;
    }
    void this.#start(release.entry, false, preferredUri);
  }

  async #start(entry: SourceEntry, acceptUnverified: boolean, preferredUri: string | null): Promise<void> {
    this.queueing = true;
    try {
      await queueJob(this.#target().steamAppId, entry.download.url, entry.release.version, acceptUnverified, entry.sourceId, preferredUri, this.#libraryId, entry.id);
      showToast(t("Download aggiunto alla coda."), "success");
    } catch (error) {
      showToast(t("Impossibile accodare il download."), "error", { detail: toMessage(error) });
    } finally {
      this.queueing = false;
    }
  }
}

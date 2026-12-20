import { t } from "../i18n";
import { updateState } from "./app-updater";
import { toMessage } from "../utils/errors";
import { downloadSnapshot, retryJob } from "./downloads";
import { dropNotificationRetry } from "./notifications";
import { showToast } from "./toast";

// Records background outcomes that otherwise only show up on their own page or as a system notification.
export function startNotificationEvents(): () => void {
  // Null until the first loaded list, so outcomes from before the session are not replayed.
  let known: Map<string, string> | null = null;
  const failedDownloads = new Map<string, { historyId?: number; attemptId?: number }>();
  const stopDownloads = downloadSnapshot.subscribe((state) => {
    if (state.status !== "ready" && state.status !== "empty") return;
    const next = new Map(state.data.map((job) => [job.id, `${job.status}:${job.attemptId ?? 0}`]));
    for (const job of known === null ? [] : state.data) {
      const before = known?.get(job.id);
      if (before === next.get(job.id)) continue;
      if (job.status === "installed") {
        showToast(t("{0} installato.", undefined, [job.name]), "success");
      } else if (job.status === "failed") {
        const previousFailure = failedDownloads.get(job.id);
        if (previousFailure?.historyId !== undefined) dropNotificationRetry(previousFailure.historyId);
        const failure: { historyId?: number; attemptId?: number } = { attemptId: job.attemptId };
        failedDownloads.set(job.id, failure);
        const historyId: unknown = showToast(t("Download di {0} non riuscito.", undefined, [job.name]), "error", {
          detail: job.error ?? undefined,
          onRetry: () => {
            if (failedDownloads.get(job.id) !== failure) return;
            void retryJob(job.id).catch((error: unknown) => showToast(t("Impossibile riprovare il download di {0}.", undefined, [job.name]), "error", { detail: toMessage(error) }));
          },
        });
        if (typeof historyId === "number") failure.historyId = historyId;
      }
    }
    for (const [jobId, failure] of failedDownloads) {
      if (next.get(jobId) === `failed:${failure.attemptId ?? 0}`) continue;
      if (failure.historyId !== undefined) dropNotificationRetry(failure.historyId);
      failedDownloads.delete(jobId);
    }
    known = next;
  });

  let announcedVersion: string | null = null;
  const stopUpdates = updateState.subscribe(({ version }) => {
    if (version === null || version === announcedVersion) return;
    announcedVersion = version;
    showToast(t("Legio {0} disponibile.", undefined, [version]), "info");
  });

  return () => {
    stopDownloads();
    stopUpdates();
  };
}

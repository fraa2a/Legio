import { t } from "../i18n";
import { updateState } from "./app-updater";
import { toMessage } from "../utils/errors";
import { downloadSnapshot, retryJob } from "./downloads";
import { dropNotificationRetry } from "./notifications";
import { replaceToast, showToast, updateToast } from "./toast";

// Records background outcomes that otherwise only show up on their own page or as a system notification.
export function startNotificationEvents(): () => void {
  // Null until the first loaded list, so outcomes from before the session are not replayed.
  let known: Map<string, string> | null = null;
  const failedDownloads = new Map<string, { historyId?: number; attemptId?: number }>();
  // Success notices, which a warning saved after the install replaces.
  const installed = new Map<string, number>();
  // Installed jobs with a warning; the entry is unset for those from before the session.
  const installWarnings = new Map<string, { detail: string; entryId?: number }>();
  const stopDownloads = downloadSnapshot.subscribe((state) => {
    if (state.status !== "ready" && state.status !== "empty") return;
    const next = new Map(state.data.map((job) => [job.id, `${job.status}:${job.attemptId ?? 0}`]));
    for (const job of known === null ? [] : state.data) {
      // The backend saves a warning after the install, so it can arrive on an already installed job.
      if (job.status === "installed" && job.error) continue;
      const before = known?.get(job.id);
      if (before === next.get(job.id)) continue;
      if (job.status === "installed") {
        installed.set(job.id, showToast(t("{0} installato.", undefined, [job.name]), "success"));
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
    for (const job of state.data) {
      if (job.status !== "installed" || !job.error) continue;
      const message = t("{0} installato con un avviso.", undefined, [job.name]);
      const warning = installWarnings.get(job.id);
      if (warning === undefined) {
        const success = installed.get(job.id);
        const entryId = known === null ? undefined
          : success === undefined ? showToast(message, "warning", { detail: job.error })
          : replaceToast(success, message, "warning", job.error);
        installed.delete(job.id);
        installWarnings.set(job.id, { detail: job.error, entryId });
      } else if (warning.detail !== job.error) {
        warning.detail = job.error;
        if (warning.entryId !== undefined) updateToast(warning.entryId, message, job.error);
      }
    }
    for (const notices of [installed, installWarnings]) {
      for (const jobId of notices.keys()) {
        if (!next.get(jobId)?.startsWith("installed:")) notices.delete(jobId);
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

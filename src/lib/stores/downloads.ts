import { showToast } from "./toast";
import { downloadState } from "../services/download-status";
import { onDownloadListChanged, onDownloadProgress, type DownloadProgressDelta } from "../services/download-events";
import { gameUpdates } from "./game-updates";
import { games } from "./games";
import { windowVisible } from "./window-activity";
import { t } from "../i18n";
import { derived, get, writable } from "svelte/store";
import {
  cancelDownload,
  getDownloadBandwidthLimit,
  getInstalledFolderInfo,
  isActiveDownloadStatus,
  isFinishedDownloadStatus,
  listDownloads,
  openInstalledFolder,
  pauseDownload,
  queueDownload,
  removeDownload,
  removeFinishedDownloads,
  reorderDownloads,
  resumeDownload,
  retryDownload,
  setDownloadBandwidthLimit,
  type DownloadJob,
  type DownloadQueueSnapshot,
  type FinishedRemoval,
  type InstalledFolderInfo,
} from "../services/downloads";
import { toMessage } from "../utils/errors";
import { notifyResourceErrors } from "./resource-notifications";
import { createResource } from "./resource";

const emptySnapshot: DownloadQueueSnapshot = { jobs: [], hasUnfinishedWork: false };

const snapshot = createResource<DownloadQueueSnapshot>(
  emptySnapshot,
  listDownloads,
  (state) => state.jobs.length === 0,
);

interface JobProgressEntry {
  attemptId: number;
  downloadedBytes: number;
  speedBps: number;
  etaSeconds: number | null;
}

const progressById = writable<Record<string, JobProgressEntry>>({});

function attemptOf(value: { attemptId?: number } | undefined): number {
  return value?.attemptId ?? 0;
}

function pruneProgress(jobs: readonly DownloadJob[]): void {
  const current = get(progressById);
  const ids = Object.keys(current);
  if (ids.length === 0) return;

  const activeJobs = new Map<string, DownloadJob>();
  for (const job of jobs) {
    if (isActiveDownloadStatus(job.status)) {
      activeJobs.set(job.id, job);
    }
  }

  let changed = false;
  const next: Record<string, JobProgressEntry> = {};
  for (const id of ids) {
    const entry = current[id];
    const job = activeJobs.get(id);
    if (!job) {
      changed = true;
      continue;
    }
    const jobAttempt = attemptOf(job);
    if (
      entry.attemptId < jobAttempt ||
      (entry.attemptId === jobAttempt && entry.downloadedBytes < job.downloadedBytes)
    ) {
      changed = true;
      continue;
    }
    next[id] = entry;
  }

  if (changed) {
    progressById.set(next);
  }
}

snapshot.subscribe((state) => {
  if (state.status === "ready" || state.status === "empty") {
    pruneProgress(state.data.jobs);
  }
});

/** Whether any download can still progress or install, as the backend decides it. */
export const hasUnfinishedDownloadWork = derived(snapshot, (state) => state.data.hasUnfinishedWork);

/** Structural download list without live byte progress deltas. */
export const downloadSnapshot = derived(snapshot, (state) => ({
  status: state.status,
  data: state.data.jobs,
  error: state.error,
}));

const jobsState = derived([snapshot, progressById], ([state, progress]) => {
  const jobs = state.data.jobs.map((job) => {
    const delta = progress[job.id];
    if (!delta || !isActiveDownloadStatus(job.status)) return job;
    const jobAttempt = attemptOf(job);
    if (delta.attemptId < jobAttempt) return job;
    if (delta.attemptId > jobAttempt) {
      return {
        ...job,
        attemptId: delta.attemptId,
        downloadedBytes: delta.downloadedBytes,
        speedBps: delta.speedBps,
        etaSeconds: delta.etaSeconds,
      };
    }
    if (delta.downloadedBytes < job.downloadedBytes) return job;
    return {
      ...job,
      downloadedBytes: Math.max(job.downloadedBytes, delta.downloadedBytes),
      speedBps: delta.speedBps,
      etaSeconds: delta.etaSeconds,
    };
  });
  return {
    status: state.status,
    data: jobs,
    error: state.error,
  };
});

export const downloads = {
  subscribe: jobsState.subscribe,
  load: () => snapshot.load(),
  reload: () => snapshot.reload(),
  refresh: () => snapshot.refresh(),
  set: (jobs: DownloadJob[]) => {
    progressById.set({});
    snapshot.set({ jobs, hasUnfinishedWork: get(snapshot).data.hasUnfinishedWork });
  },
};

function applyProgressDelta(delta: DownloadProgressDelta): void {
  const current = get(snapshot);
  if (current.status === "idle") return;
  const target = current.data.jobs.find((job) => job.id === delta.id);
  if (target && !isActiveDownloadStatus(target.status)) return;
  const deltaAttempt = attemptOf(delta);
  const snapshotAttempt = target ? attemptOf(target) : 0;
  if (target && deltaAttempt < snapshotAttempt) return;

  const currentProgress = get(progressById);
  const existing = currentProgress[delta.id];
  if (existing) {
    if (deltaAttempt < existing.attemptId) return;
    if (deltaAttempt === existing.attemptId && delta.downloadedBytes < existing.downloadedBytes) {
      return;
    }
  }
  if (
    target &&
    deltaAttempt === snapshotAttempt &&
    delta.downloadedBytes < target.downloadedBytes
  ) {
    return;
  }

  progressById.set({
    ...currentProgress,
    [delta.id]: {
      attemptId: deltaAttempt,
      downloadedBytes: existing && deltaAttempt === existing.attemptId
        ? Math.max(existing.downloadedBytes, delta.downloadedBytes)
        : delta.downloadedBytes,
      speedBps: delta.speedBps,
      etaSeconds: delta.etaSeconds,
    },
  });
}

let installedRevision = "";
snapshot.subscribe((state) => {
  if (state.status !== "ready") return;
  const revision = state.data.jobs
    .filter((job) => job.status === "installed")
    .map((job) => `${job.id}:${job.updatedAt}`)
    .join("|");
  if (revision === installedRevision) return;
  installedRevision = revision;
  void Promise.all([games.reload(), gameUpdates.reload()]);
});

export const activeDownloads = derived(
  downloads,
  (state) => state.data.filter((job) => (isActiveDownloadStatus(job.status) || job.pauseReason != null)),
);

export const activeDownloadCount = derived(snapshot, (state) => {
  let count = 0;
  for (const job of state.data.jobs) {
    if (isActiveDownloadStatus(job.status) || job.pauseReason != null) count += 1;
  }
  return count;
});

export const finishedDownloadCount = derived(snapshot, (state) => {
  let count = 0;
  for (const job of state.data.jobs) {
    if (isFinishedDownloadStatus(job.status)) count += 1;
  }
  return count;
});

export const currentDownload = derived(downloads, (state) => {
  let bestActive: DownloadJob | null = null;
  let bestActiveRank = Number.POSITIVE_INFINITY;
  let firstPaused: DownloadJob | null = null;

  for (const job of state.data) {
    if (isActiveDownloadStatus(job.status)) {
      const rank = downloadState(job.status)?.rank ?? 4;
      if (rank < bestActiveRank) {
        bestActive = job;
        bestActiveRank = rank;
      }
    } else if (firstPaused === null && job.status === "paused") {
      firstPaused = job;
    }
  }

  return bestActive ?? firstPaused;
});

export const bandwidthLimit = createResource(0, getDownloadBandwidthLimit);

export const installedFolder = createResource<InstalledFolderInfo | null>(
  null,
  getInstalledFolderInfo,
  (info) => info === null,
);

notifyResourceErrors(snapshot, "Impossibile caricare i download.");
notifyResourceErrors(installedFolder, "Impossibile leggere lo spazio su disco.");
notifyResourceErrors(bandwidthLimit, "Impossibile leggere il limite di banda.");


export const bandwidthLimitError = writable<string | null>(null);


let progressTimer: ReturnType<typeof setInterval> | undefined;
let progressPollingSubscribed = false;
let eventsReady = false;

function syncProgressPolling(count: number): void {
  clearInterval(progressTimer);
  progressTimer = undefined;
  if (count === 0) return;
  progressTimer = setInterval(() => void downloads.load(), eventsReady ? 30000 : 1000);
}

export function startDownloadProgressPolling(): void {
  if (progressPollingSubscribed) return;
  progressPollingSubscribed = true;
  windowVisible.subscribe((active) => {
    if (active) { void downloads.load(); void gameUpdates.load(); }
    syncProgressPolling(active ? get(activeDownloadCount) : 0);
  });
  activeDownloadCount.subscribe((count) => syncProgressPolling(get(windowVisible) ? count : 0));
  Promise.all([
    onDownloadListChanged(() => {
      if (get(windowVisible)) void downloads.refresh();
    }),
    onDownloadProgress((delta) => {
      if (get(windowVisible)) applyProgressDelta(delta);
    }),
  ]).then(() => {
    eventsReady = true;
    syncProgressPolling(get(windowVisible) ? get(activeDownloadCount) : 0);
  }).catch((error: unknown) => {
    console.warn("Download events unavailable; polling remains enabled", error);
  });
}

export async function queueJob(steamAppId: number, downloadUrl: string, releaseVersion: string, acceptUnverified: boolean, sourceId?: string | null, preferredUri?: string | null, libraryId?: string | null, releaseId?: string | null): Promise<void> {
  await queueDownload(steamAppId, downloadUrl, releaseVersion, acceptUnverified, sourceId, preferredUri, libraryId, releaseId);
  await downloads.reload();
}

export async function pauseJob(id: string): Promise<void> {
  await pauseDownload(id);
  await downloads.reload();
}

export async function resumeJob(id: string): Promise<void> {
  await resumeDownload(id);
  await downloads.reload();
}

export async function retryJob(id: string): Promise<void> {
  await retryDownload(id);
  await Promise.all([downloads.reload(), games.reload(), installedFolder.reload()]);
}

export async function cancelJob(id: string): Promise<void> {
  await cancelDownload(id);
  await downloads.reload();
}

export async function removeJob(id: string): Promise<void> {
  await removeDownload(id);
  await downloads.reload();
}

export async function removeFinishedJobs(): Promise<FinishedRemoval> {
  try {
    return await removeFinishedDownloads();
  } finally {
    // A failed cleanup can still have removed some jobs.
    await downloads.reload();
  }
}

export async function reorderJobs(ids: string[]): Promise<void> {
  await reorderDownloads(ids);
  await downloads.reload();
}

export async function browseInstalledFolder(): Promise<void> {
  try {
    await openInstalledFolder();
  } catch (error) {
    showToast(t("Impossibile aprire la cartella di installazione."), "error", { detail: toMessage(error) });
  }
}

export async function saveBandwidthLimit(bytesPerSecond: number): Promise<void> {
  bandwidthLimitError.set(null);
  if (!Number.isSafeInteger(bytesPerSecond) || bytesPerSecond < 0) {
    const message = t("Il limite di banda deve essere un numero intero di byte al secondo.");
    bandwidthLimitError.set(message);
    showToast(message, "error");
    return;
  }
  try {
    await setDownloadBandwidthLimit(bytesPerSecond);
    bandwidthLimit.set(bytesPerSecond);
  } catch (error) {
    bandwidthLimitError.set(toMessage(error));
    showToast(t("Impossibile salvare il limite di banda."), "error", { detail: toMessage(error) });
  }
}

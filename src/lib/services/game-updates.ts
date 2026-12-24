import { listen } from "@tauri-apps/api/event";
import { invoke } from "./invoke";
import type { DownloadJob } from "./downloads";

export interface GameUpdate {
  gameId: string;
  sourceId: string;
  entryId: string;
  steamAppId: number;
  name: string;
  installedVersion: string;
  version: string;
  sizeBytes: number;
  verified: boolean;
  acceptedUnverified: boolean;
  fresh: boolean;
}
/** Whether queueing the offered update replaces this unfinished job: a removable one has failed. */
export const canReplaceUpdate = (job: DownloadJob, update: GameUpdate) => job.actions.remove && job.releaseVersion !== update.version;
/** The unfinished job the update control of a game reports, if any. */
export function findUpdateJob(jobs: DownloadJob[], gameId: string, update: GameUpdate | undefined): DownloadJob | undefined {
  const job = jobs.find((job) => job.targetGameId === gameId && job.status !== "installed" && job.status !== "cancelled");
  // A replaceable job gives way to the update button.
  return job !== undefined && update !== undefined && canReplaceUpdate(job, update) ? undefined : job;
}
export const listGameUpdates = () => invoke<GameUpdate[]>("list_game_updates");
export const queueGameUpdate = (gameId: string, acceptUnverified: boolean) => invoke<string>("queue_game_update", { gameId, acceptUnverified });
export const listenGameUpdatesChanged = (callback: () => void) => listen("game-updates-changed", callback);
export const listenDownloadsChanged = (callback: () => void) => listen("downloads-changed", callback);

import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export interface DownloadProgressDelta {
  id: string;
  attemptId?: number;
  downloadedBytes: number;
  speedBps: number;
  etaSeconds: number | null;
}

export function onDownloadListChanged(callback: () => void): Promise<UnlistenFn> {
  return listen("legio:downloads-changed", () => callback());
}

export function onDownloadProgress(callback: (delta: DownloadProgressDelta) => void): Promise<UnlistenFn> {
  return listen<DownloadProgressDelta>("legio:download-progress", (event) => callback(event.payload));
}

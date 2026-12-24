import { Channel } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { invoke } from "./invoke";
import type { AppearanceProfile } from "./appearance";

export interface SourceEntry {
  id?: string | null;
  sourceId?: string | null;
  steamAppId: number;
  name: string;
  release: { version: string; publishedAt: string | null };
  download: { url: string; mirrors?: string[]; sha256?: string | null; sizeBytes: number | null };
}

export interface SourceManifest {
  schemaVersion: number;
  name?: string;
  supportGameUpdates?: boolean;
  generatedAt: string;
  verified: SourceEntry[];
  unverified: SourceEntry[];
}

export interface SourceSnapshot {
  manifest: SourceManifest | null;
  contentRevision?: string;
  availabilityRevision?: string;
  cachedAt: number | null;
  stale: boolean;
  warning: string | null;
  sources: InstalledSource[];
}

export function getLegioSource(): Promise<SourceSnapshot> {
  return invoke<SourceSnapshot>("get_legio_source");
}

export function refreshLegioSource(sourceId: string | undefined, manual: boolean): Promise<SourceSnapshot> {
  return invoke<SourceSnapshot>("refresh_legio_source", { sourceId, manual });
}

/** Availability of one cached release. */
export interface ReleaseLinks {
  sourceId: string;
  releaseId?: string | null;
  url: string;
  version: string;
  sizeBytes: number | null;
  uris: string[];
  errors?: string[];
}

export async function checkGameLinks(steamAppId: number, force: boolean, onProgress: (links: ReleaseLinks[]) => void): Promise<ReleaseLinks[]> {
  const progress = new Channel<ReleaseLinks[]>(onProgress);
  return invoke<ReleaseLinks[]>("check_game_links", { steamAppId, force, progress });
}

export interface InstalledSource {
  id: string;
  url: string;
  isLocal?: boolean;
  cachedAt: number;
  stale: boolean;
  warning: string | null;
  gameCount: number;
  unidentifiedTitles?: string[];
  manualTitles?: string[];
  supportGameUpdates?: boolean;
  name: string;
  format?: "legio" | "hydra";
  diagnostics?: { rejected: number; unsupported: number; unresolved: number; reasons: string[] };
}

export function assignSourceTitle(sourceId: string, title: string, steamAppId: number): Promise<SourceSnapshot> {
  return invoke<SourceSnapshot>("assign_source_title", { sourceId, title, steamAppId });
}

export function removeSourceTitle(sourceId: string, title: string): Promise<SourceSnapshot> {
  return invoke<SourceSnapshot>("remove_source_title", { sourceId, title });
}

export function addDownloadSource(url: string): Promise<SourceSnapshot> {
  return invoke<SourceSnapshot>("add_download_source", { url });
}

export function addLocalDownloadSource(path: string): Promise<SourceSnapshot> {
  return invoke<SourceSnapshot>("add_local_download_source", { path });
}

export function removeDownloadSource(id: string): Promise<SourceSnapshot> {
  return invoke<SourceSnapshot>("remove_download_source", { id });
}

export function stopSourceIdentification(): Promise<void> {
  return invoke<void>("stop_source_identification");
}

export interface PendingSourceLinks {
  requests: { url: string | null; theme?: AppearanceProfile | null; error: string | null }[];
  registrationError: string | null;
}

export function takeSourceLinks(): Promise<PendingSourceLinks> {
  return invoke<PendingSourceLinks>("take_source_links");
}

export function observeSourceLinks(callback: () => void): Promise<() => void> {
  return listen("legio:source-link", () => callback());
}

export interface SourceImportProgress { operationId: string; processed: number; total: number }
export function observeSourceImportProgress(callback: (progress: SourceImportProgress) => void): Promise<() => void> {
  return listen<SourceImportProgress>("source-import-progress", event => callback(event.payload));
}

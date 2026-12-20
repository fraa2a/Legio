import { showToast } from "./toast";
import { t } from "../i18n";
import { toMessage } from "../utils/errors";
import { writable } from "svelte/store";
import { getDiskUsage, getLibraryUsage, onDiskUsageChanged, refreshDiskUsage, type DiskUsageSnapshot, type LibraryUsage } from "../services/disk-usage";
import { notifyResourceErrors } from "./resource-notifications";
import { createResource } from "./resource";

export const diskUsage = createResource<DiskUsageSnapshot>({ games: [], computing: false }, getDiskUsage);
export const libraryUsage = createResource<LibraryUsage[]>([], getLibraryUsage);
export const diskUsageDialogOpen = writable(false);

notifyResourceErrors(diskUsage, "Impossibile leggere l’uso del disco.");
notifyResourceErrors(libraryUsage, "Impossibile leggere lo spazio occupato dalle librerie.");

/** Asks the backend to measure, for one game or all of them. Sizes arrive through the change event. */
export async function requestDiskUsage(gameId: string | null = null): Promise<void> {
  try {
    await refreshDiskUsage(gameId);
    await diskUsage.reload();
  } catch (error) {
    showToast(t("Impossibile calcolare l’uso del disco."), "error", { detail: toMessage(error), onRetry: () => void requestDiskUsage(gameId) });
  }
}

/** Keeps the stores current while a view is mounted. Returns the function that stops it. */
export function watchDiskUsage(includeLibraries: boolean): () => void {
  const refresh = () => void Promise.all([diskUsage.reload(), includeLibraries ? libraryUsage.reload() : Promise.resolve()]);
  const listening = onDiskUsageChanged(refresh).catch((error: unknown) => {
    showToast(t("Impossibile seguire il calcolo dello spazio su disco."), "warning", { detail: toMessage(error) });
    return undefined;
  });
  refresh();
  return () => void listening.then((unlisten) => unlisten?.());
}

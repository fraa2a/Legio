import { showToast } from "./toast";
import { t } from "../i18n";
import { get, writable } from "svelte/store";
import {
  getDatabaseFailure,
  listDatabaseBackups,
  openDataFolder,
  resetLocalDatabase,
  restartApp,
  restoreDatabaseBackup,
  type DatabaseBackup,
} from "../services/database-recovery";
import { toMessage } from "../utils/errors";
import { notifyResourceErrors } from "./resource-notifications";
import { createResource } from "./resource";

export const databaseFailure = createResource<string | null>(null, getDatabaseFailure);

notifyResourceErrors(databaseFailure, "Impossibile verificare lo stato del database.");

export type RecoveryAction = "restore" | "reset";

interface RecoveryState {
  backups: DatabaseBackup[];
  backupsLoaded: boolean;
  backupsUnavailable: boolean;
  selected: string;
  pending: RecoveryAction | null;
}

export const databaseRecovery = writable<RecoveryState>({ backups: [], backupsLoaded: false, backupsUnavailable: false, selected: "", pending: null });

export async function loadDatabaseBackups(): Promise<void> {
  try {
    const backups = await listDatabaseBackups();
    // The backend lists the newest backup first.
    databaseRecovery.update((state) => ({ ...state, backups, backupsLoaded: true, backupsUnavailable: false, selected: backups[0]?.fileName ?? "" }));
  } catch (error) {
    databaseRecovery.update((state) => ({ ...state, backupsLoaded: true, backupsUnavailable: true }));
    showToast(t("Impossibile leggere i backup."), "error", { detail: toMessage(error), onRetry: () => void loadDatabaseBackups() });
  }
}

export function selectDatabaseBackup(fileName: string): void {
  databaseRecovery.update((state) => ({ ...state, selected: fileName }));
}

// The database state is fixed at startup, so a replaced file takes effect after a restart.
async function replaceDatabase(action: RecoveryAction, replace: () => Promise<void>): Promise<void> {
  if (get(databaseRecovery).pending !== null) return;
  databaseRecovery.update((state) => ({ ...state, pending: action }));
  try {
    await replace();
  } catch (error) {
    databaseRecovery.update((state) => ({ ...state, pending: null }));
    showToast(t(action === "restore" ? "Ripristino del database non riuscito." : "Impossibile creare un nuovo database."), "error", { detail: toMessage(error) });
    return;
  }
  showToast(t(action === "restore" ? "Backup ripristinato." : "Nuovo database creato."), "success");
  await restartRecoveredApp();
}

async function restartRecoveredApp(): Promise<void> {
  try {
    await restartApp();
  } catch (error) {
    showToast(t("Impossibile riavviare Legio."), "error", { detail: toMessage(error), onRetry: () => void restartRecoveredApp() });
  }
}

export function restoreSelectedBackup(): Promise<void> {
  const { selected } = get(databaseRecovery);
  if (selected === "") return Promise.resolve();
  return replaceDatabase("restore", () => restoreDatabaseBackup(selected));
}

export function startWithNewDatabase(): Promise<void> {
  return replaceDatabase("reset", resetLocalDatabase);
}

export async function openDatabaseFolder(): Promise<void> {
  try {
    await openDataFolder();
  } catch (error) {
    showToast(t("Impossibile aprire la cartella dei dati."), "error", { detail: toMessage(error), onRetry: () => void openDatabaseFolder() });
  }
}

let announcedFailure: string | null = null;

export function announceDatabaseFailure(detail: string): void {
  if (detail === announcedFailure) return;
  announcedFailure = detail;
  showToast(t("Impossibile aprire il database locale"), "error", { detail });
}

import { showToast } from "./toast";
import { t } from "../i18n";
import { get, writable } from "svelte/store";
import { discardUserDataImport, exportUserData, stageUserDataImport } from "../services/data-transfer";
import { restartApp } from "../services/database-recovery";
import { pickDataExportPath, pickDataImportFile } from "../services/dialog";
import { toMessage } from "../utils/errors";

export type DataTransferAction = "export" | "import";

interface DataTransferState {
  pending: DataTransferAction | null;
  importPath: string | null;
  discardRequired: boolean;
}

export const dataTransfer = writable<DataTransferState>({ pending: null, importPath: null, discardRequired: false });

export function exportFileName(date: Date): string {
  const pad = (value: number) => String(value).padStart(2, "0");
  return `legio-dati-${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}.zip`;
}

/** Asks for a destination and writes the export there. Resolves true once the file is saved. */
export async function exportData(): Promise<boolean> {
  if (get(dataTransfer).pending !== null) return false;
  dataTransfer.update((state) => ({ ...state, pending: "export" }));
  try {
    const path = await pickDataExportPath(exportFileName(new Date()));
    if (path === null) return false;
    await exportUserData(path);
    return true;
  } catch (error) {
    showToast(t("Impossibile esportare i dati."), "error", { detail: toMessage(error) });
    return false;
  } finally {
    dataTransfer.update((state) => ({ ...state, pending: null }));
  }
}

export async function chooseImportFile(): Promise<void> {
  if (get(dataTransfer).pending !== null || get(dataTransfer).discardRequired) return;
  try {
    const path = await pickDataImportFile();
    if (path !== null) dataTransfer.update((state) => ({ ...state, importPath: path }));
  } catch (error) {
    showToast(t("Impossibile scegliere il file da importare."), "error", { detail: toMessage(error) });
  }
}

function retryDiscard(path: string | null): void {
  const state = get(dataTransfer);
  if (state.discardRequired && state.importPath === path) void cancelImport();
}

export async function cancelImport(): Promise<void> {
  const { pending, discardRequired, importPath } = get(dataTransfer);
  if (pending !== null) return;
  if (discardRequired) {
    dataTransfer.update((state) => ({ ...state, pending: "import" }));
    try {
      await discardUserDataImport();
      showToast(t("Importazione annullata."), "success");
    } catch (error) {
      dataTransfer.update((state) => ({ ...state, pending: null }));
      showToast(t("L’importazione è ancora in sospeso. Non riavviare prima di averla annullata."), "error", { detail: toMessage(error), onRetry: () => retryDiscard(importPath) });
      return;
    }
  }
  dataTransfer.update((state) => ({ ...state, pending: null, importPath: null, discardRequired: false }));
}

// The open database cannot be replaced, so the staged import is applied by the restart.
export async function confirmImport(): Promise<void> {
  const { importPath, pending, discardRequired } = get(dataTransfer);
  if (importPath === null || pending !== null || discardRequired) return;
  dataTransfer.update((state) => ({ ...state, pending: "import" }));
  try {
    await stageUserDataImport(importPath);
    await restartApp();
  } catch (error) {
    try {
      // Both a rejected restart and a failed stage may have left a confirmed
      // candidate on disk. It must not survive dismissal or a later launch.
      await discardUserDataImport();
      dataTransfer.update((state) => ({ ...state, pending: null }));
      showToast(t("Impossibile importare i dati."), "error", { detail: toMessage(error) });
    } catch (discardError) {
      dataTransfer.update((state) => ({ ...state, pending: null, discardRequired: true }));
      showToast(t("L’importazione è ancora in sospeso. Non riavviare prima di averla annullata."), "error", {
        detail: `${toMessage(error)}\n${toMessage(discardError)}`,
        onRetry: () => retryDiscard(importPath),
      });
    }
  }
}

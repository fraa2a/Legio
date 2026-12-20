import { showToast } from "./toast";
import { t } from "../i18n";
import { Update } from "@tauri-apps/plugin-updater";
import { relaunch } from "@tauri-apps/plugin-process";
import { get, writable } from "svelte/store";
import { invoke } from "../services/invoke";
import { toMessage } from "../utils/errors";
import { MAX_NOTES_CHARS, rememberPendingNotes } from "./update-notes";

type UpdateState = {
  version: string | null;
  notes: string | null;
  aur: boolean;
  unavailable: boolean;
  checking: boolean;
  checked: boolean;
  installing: boolean;
  nativeNotified: boolean;
  error: string | null;
};

export const updateState = writable<UpdateState>({
  version: null,
  notes: null,
  aur: false,
  unavailable: false,
  checking: false,
  checked: false,
  installing: false,
  nativeNotified: false,
  error: null,
});

let availableUpdate: Update | null = null;
let notifiedVersion: string | null = null;
let nativeFailure: string | null = null;
let checkFailure: string | null = null;
let checkingTask: Promise<void> | null = null;
type InstallResult = "changed" | "finished";
let installingTask: Promise<InstallResult> | null = null;

export async function checkForAppUpdate(manual = false): Promise<void> {
  if (installingTask !== null) return;
  if (manual) checkFailure = null;
  checkingTask ??= performCheck().finally(() => { checkingTask = null; });
  await checkingTask;
  if (!manual) return;
  const { checked, unavailable, version } = get(updateState);
  if (checked && version === null) {
    showToast(t(unavailable ? "Nessun aggiornamento automatico disponibile per questa piattaforma." : "Legio è aggiornato."), "info");
  }
}

async function performCheck(): Promise<void> {
  updateState.update((state) => ({ ...state, version: null, notes: null, unavailable: false, checking: true, checked: false, error: null }));
  try {
    const previous = availableUpdate;
    availableUpdate = null;
    if (previous !== null) await previous.close();
    const aur = await invoke<boolean>("is_aur_package");
    const result = await invoke<{ update: ConstructorParameters<typeof Update>[0] | null; unavailable: boolean }>("check_app_update");
    checkFailure = null;
    if (result.unavailable) {
      updateState.update((state) => ({ ...state, checked: true, unavailable: true, nativeNotified: false, error: null }));
      return;
    }
    const update = result.update === null ? null : new Update(result.update);
    availableUpdate = update;
    let nativeNotified = update !== null && notifiedVersion === update.version;
    let notificationError: string | null = null;
    if (update !== null && !nativeNotified) {
      try {
        await invoke("notify_update_available", { version: update.version });
        notifiedVersion = update.version;
        nativeNotified = true;
      } catch (error) {
        notificationError = toMessage(error);
        const key = `${update.version}:${notificationError}`;
        if (nativeFailure !== key) showToast(t("Impossibile inviare la notifica di sistema."), "warning", { detail: notificationError });
        nativeFailure = key;
      }
    }
    if (notificationError === null) nativeFailure = null;
    updateState.update((state) => ({ ...state, version: update?.version ?? null, notes: releaseNotes(update), aur, checked: true, nativeNotified, error: notificationError }));
  } catch (error) {
    const detail = toMessage(error);
    updateState.update((state) => ({ ...state, checked: false, unavailable: false, nativeNotified: false, error: detail }));
    if (detail !== checkFailure) {
      showToast(t("Impossibile controllare gli aggiornamenti."), "error", {
        detail,
        onRetry: () => { if (checkFailure === detail) void checkForAppUpdate(true); },
      });
    }
    checkFailure = detail;
  } finally {
    updateState.update((state) => ({ ...state, checking: false }));
  }
}

// The manifest is untrusted: notes are capped here and sanitized when rendered.
function releaseNotes(update: Update | null): string | null {
  const body = update?.body?.trim();
  // Cut by code points like the backend limit, so an emoji is never split into a lone surrogate.
  return body ? [...body].slice(0, MAX_NOTES_CHARS).join("") : null;
}

export function installAppUpdate(expectedVersion: string): Promise<InstallResult> {
  installingTask ??= performInstall(expectedVersion).finally(() => { installingTask = null; });
  return installingTask;
}

async function performInstall(expectedVersion: string): Promise<InstallResult> {
  await checkingTask;
  const update = availableUpdate;
  if (update === null || update.version !== expectedVersion) {
    showToast(t(update === null ? "L'aggiornamento non è più disponibile." : "La versione disponibile è cambiata. Controllala prima di installare."), "warning");
    return "changed";
  }
  updateState.update((state) => ({ ...state, installing: true, error: null }));
  try {
    await rememberPendingNotes(update.version, releaseNotes(update));
    await update.downloadAndInstall();
    availableUpdate = null;
    showToast(t("Legio {0} installato.", undefined, [update.version]), "success");
    try {
      await update.close();
    } catch (error) {
      showToast(t("Impossibile chiudere la risorsa dell’aggiornamento."), "warning", { detail: toMessage(error) });
    }
    await restartUpdatedApp();
  } catch (error) {
    updateState.update((state) => ({ ...state, error: toMessage(error) }));
    showToast(t("Impossibile installare l’aggiornamento."), "error", { detail: toMessage(error), onRetry: () => void installAppUpdate(expectedVersion) });
  } finally {
    updateState.update((state) => ({ ...state, installing: false }));
  }
  return "finished";
}

async function restartUpdatedApp(): Promise<void> {
  try {
    await relaunch();
  } catch (error) {
    showToast(t("Impossibile riavviare Legio."), "error", { detail: toMessage(error), onRetry: () => void restartUpdatedApp() });
  }
}

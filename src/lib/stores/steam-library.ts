import { get, writable } from "svelte/store";
import {
  importSteamInstallations,
  type SteamDiagnostic,
  type SteamDiagnosticKind,
  type SteamImportResult,
} from "../services/steam";
import { toMessage } from "../utils/errors";
import { games, hiddenSteamGames } from "./games";
import { settings } from "./settings";
import { t } from "../i18n";
import { showToast, updateToast } from "./toast";
import { libraryLoadFailure } from "./library-notices";
import type { LoadStatus } from "./resource";

interface SteamLibraryState {
  status: LoadStatus;
  importResult: SteamImportResult | null;
  importing: boolean;
  error: string | null;
}

const initial: SteamLibraryState = {
  status: "idle",
  importResult: null,
  importing: false,
  error: null,
};

export const steamLibrary = writable<SteamLibraryState>(initial);

const diagnosticLabels: Record<SteamDiagnosticKind, string> = {
  missingRoots: "Percorsi di Steam non disponibili",
  installationAccess: "Installazione Steam non accessibile",
  invalidLibraryMetadata: "Metadati della libreria Steam non validi",
  libraryMetadataRead: "Metadati della libreria Steam illeggibili",
  libraryAccess: "Libreria Steam non accessibile",
  invalidAppTypeMetadata: "Metadati dei tipi di app Steam non validi",
  appTypeMetadataRead: "Metadati dei tipi di app Steam illeggibili",
  libraryScan: "Scansione della libreria Steam non riuscita",
  libraryEntryRead: "Elemento della libreria Steam illeggibile",
  appManifestRead: "Manifest dell'app Steam illeggibile",
  invalidAppManifest: "Manifest dell'app Steam non valido",
  mismatchedAppId: "ID app Steam non corrispondente al nome del file",
  unavailableInstallDirectory: "Cartella di installazione Steam non valida o non disponibile",
  invalidInstallPath: "Percorso di installazione Steam non valido",
  unverifiedGameType: "Tipo di gioco non verificato",
};

let diagnosticId: number | null = null;

function publishDiagnostics(diagnostics: SteamDiagnostic[]): void {
  if (diagnostics.length === 0) return;
  const groups = new Map<SteamDiagnosticKind, SteamDiagnostic[]>();
  for (const diagnostic of diagnostics) {
    const group = groups.get(diagnostic.kind);
    if (group === undefined) groups.set(diagnostic.kind, [diagnostic]);
    else group.push(diagnostic);
  }
  const descriptions = [...groups].map(([kind, group]) => {
    const records = new Map<number | SteamDiagnostic, SteamDiagnostic>();
    for (const item of group) {
      const key = item.appId ?? item;
      if (!records.has(key) || item.name !== null) records.set(key, item);
    }
    const label = t("{0} ({1})", undefined, [t(diagnosticLabels[kind]), records.size]);
    const details = [...new Set([...records.values()].map(({ name, appId, detail }) => {
      const app = name ?? (appId === null ? null : t("App Steam {0}", undefined, [appId]));
      return [app, detail].filter(Boolean).join(" - ");
    }).filter(Boolean))];
    return { kind, label, details, count: records.size };
  });
  const unverified = descriptions.find(({ kind }) => kind === "unverifiedGameType");
  const title = unverified !== undefined
    ? unverified.count === 1
      ? t("1 app Steam non mostrata: tipo non verificato")
      : t("{0} app Steam non mostrate: tipo non verificato", undefined, [unverified.count])
    : t("Diagnostica Steam");
  const detail = descriptions.map(({ label, details }) => [label, ...details].join("\n")).join("\n\n");
  if (diagnosticId === null) diagnosticId = showToast(title, "warning", { detail });
  else updateToast(diagnosticId, title, detail);
}

const reportSyncFailure = libraryLoadFailure("Impossibile sincronizzare i giochi Steam.", importSteamLibrary);

let importRequest: Promise<void> | null = null;

export function importSteamLibrary(): Promise<void> {
  if (!get(settings).data.syncSteamGames) return Promise.resolve();
  if (importRequest !== null) return importRequest;
  importRequest = syncSteamLibrary();
  return importRequest;
}

async function syncSteamLibrary(): Promise<void> {
  steamLibrary.update((state) => ({ ...state, status: "loading", importing: true, error: null }));
  try {
    const importResult = await importSteamInstallations();
    const changed = importResult.inserted > 0 || importResult.updated > 0 || importResult.removed > 0;
    const reloads: Promise<void>[] = [];
    if (changed || get(games).status === "idle") reloads.push(games.reload());
    if (changed || get(hiddenSteamGames).status === "idle") reloads.push(hiddenSteamGames.reload());
    if (reloads.length > 0) await Promise.all(reloads);
    reportSyncFailure(null);
    publishDiagnostics(importResult.diagnostics);
    steamLibrary.set({ status: "ready", importing: false, importResult, error: null });
  } catch (error) {
    const detail = toMessage(error);
    reportSyncFailure(detail);
    steamLibrary.update((state) => ({
      ...state,
      status: "error",
      importing: false,
      error: detail,
    }));
  } finally {
    importRequest = null;
  }
}

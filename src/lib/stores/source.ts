import { showToast } from "./toast";
import { t } from "../i18n";
import { gameUpdates } from "./game-updates";
import { addLocalDownloadSource, addDownloadSource, assignSourceTitle, getLegioSource, refreshLegioSource, removeDownloadSource, removeSourceTitle, type SourceSnapshot } from "../services/legio-source";
import { toMessage } from "../utils/errors";
import { writable } from "svelte/store";
import { notifyResourceErrors } from "./resource-notifications";
import { createResource } from "./resource";
import { invalidateCatalogAvailability } from "../services/catalog";

const noSourceRevision = "none";

export const source = createResource<SourceSnapshot>(
  {
    manifest: null,
    contentRevision: noSourceRevision,
    availabilityRevision: noSourceRevision,
    cachedAt: null,
    stale: false,
    warning: null,
    sources: [],
  },
  getLegioSource,
  (snapshot) => snapshot.sources.length === 0,
);

export const sourceBusy = writable(false);

notifyResourceErrors(source, "Impossibile leggere le sorgenti.");

let previousWarning: string | null = null;
const previousSourceWarnings = new Map<string, string>();

function notifySourceWarnings(snapshot: SourceSnapshot): void {
  if (snapshot.warning && snapshot.warning !== previousWarning) showToast(snapshot.warning, "warning", { persistent: true });
  previousWarning = snapshot.warning;
  const installedIds = new Set(snapshot.sources.map((installed) => installed.id));
  for (const id of previousSourceWarnings.keys()) {
    if (!installedIds.has(id)) previousSourceWarnings.delete(id);
  }
  for (const installed of snapshot.sources) {
    const { diagnostics, warning } = installed;
    const problems = [
      ...(diagnostics?.unresolved ? [`${diagnostics.unresolved} ${t("titoli non identificati")}`] : []),
      ...(diagnostics?.rejected ? [`${diagnostics.rejected} ${t("voci non valide")}`] : []),
      ...(diagnostics?.unsupported ? [`${diagnostics.unsupported} ${t("link non supportati")}`] : []),
      ...(warning && warning !== snapshot.warning ? [warning] : []),
    ];
    const detail = problems.join("\n");
    if (detail && detail !== previousSourceWarnings.get(installed.id)) {
      const reasons = diagnostics?.reasons ?? [];
      showToast(t("Diagnostica sorgente: {0}", undefined, [installed.name]), warning || diagnostics?.unresolved || diagnostics?.rejected ? "warning" : "info", {
        detail: [...problems, ...reasons].join("\n"),
      });
    }
    previousSourceWarnings.set(installed.id, detail);
  }
}

function availabilityKey(snapshot: SourceSnapshot): string | SourceSnapshot["manifest"] {
  return snapshot.availabilityRevision ?? (snapshot.manifest === null ? noSourceRevision : snapshot.manifest);
}

let previousAvailability: string | SourceSnapshot["manifest"] = noSourceRevision;
source.subscribe((snapshot) => {
  if (snapshot.status === "ready" || snapshot.status === "empty") notifySourceWarnings(snapshot.data);
  const nextAvailability = availabilityKey(snapshot.data);
  if (nextAvailability !== previousAvailability) {
    previousAvailability = nextAvailability;
    invalidateCatalogAvailability();
  }
});

let pending: Promise<unknown> = Promise.resolve();

function changeSource(
  action: () => Promise<SourceSnapshot>,
  successMessage: string | null,
  onRetry?: () => void,
): Promise<boolean> {
  const result = pending.then(async () => {
    sourceBusy.set(true);
    try {
      source.set(await action());
      await gameUpdates.reload();
      if (successMessage !== null) showToast(t(successMessage), "success");
      return true;
    } catch (error) {
      showToast(t(onRetry ? "Impossibile aggiornare le sorgenti." : "Impossibile modificare le sorgenti."), "error", { detail: toMessage(error), onRetry });
      return false;
    } finally {
      sourceBusy.set(false);
    }
  });
  pending = result;
  return result;
}

export function addSource(url: string): Promise<boolean> {
  return changeSource(() => addDownloadSource(url), "Sorgente aggiunta.");
}

export function addLocalSource(path: string): Promise<boolean> {
  return changeSource(() => addLocalDownloadSource(path), "Sorgente aggiunta.");
}

export function assignTitle(sourceId: string, title: string, steamAppId: number): Promise<boolean> {
  return changeSource(() => assignSourceTitle(sourceId, title, steamAppId), "Associazione salvata.");
}

export function removeTitle(sourceId: string, title: string): Promise<boolean> {
  return changeSource(() => removeSourceTitle(sourceId, title), "Associazione rimossa.");
}

export function removeSource(id: string): Promise<boolean> {
  return changeSource(() => removeDownloadSource(id), "Sorgente rimossa.");
}

// `manual` is off for refreshes the user did not ask for: only their failures are reported.
export async function refreshSource(sourceId?: string, { manual = true } = {}): Promise<void> {
  await changeSource(() => refreshLegioSource(sourceId, manual), manual ? "Sorgenti aggiornate." : null, () => void refreshSource(sourceId));
}

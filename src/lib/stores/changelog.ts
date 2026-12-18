import { showToast } from "./toast";
import { t } from "../i18n";
import { get } from "svelte/store";
import { createResource } from "./resource";
import { getChangelog, refreshChangelog, type ChangelogSnapshot } from "../services/changelog";
import { toMessage } from "../utils/errors";

export const changelog = createResource<ChangelogSnapshot>({ releases: [], cachedAt: null, warning: null }, getChangelog);
let lastWarning: string | null = null;
let pending: Promise<void> | null = null;
export async function loadChangelog(force = false): Promise<void> {
  if (pending) return pending;
  if (force) lastWarning = null;
  pending = (async () => {
    if (get(changelog).status === "idle") await changelog.load();
    try { changelog.set(await refreshChangelog(force)); }
    catch (error) { changelog.set({ ...get(changelog).data, warning: toMessage(error) }); }
    const snapshot = get(changelog);
    const warning = snapshot.data.warning ?? snapshot.error;
    if (warning !== null && warning !== lastWarning) {
      showToast(t("Non è stato possibile aggiornare il changelog. Le versioni salvate restano disponibili."), "warning", {
        detail: warning,
        onRetry: () => { if (warning === lastWarning) { lastWarning = null; void loadChangelog(true); } },
      });
    }
    if (force && warning === null) showToast(t("Changelog aggiornato."), "success");
    lastWarning = warning;
  })().finally(() => { pending = null; });
  return pending;
}

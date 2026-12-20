import { showToast } from "./toast";
import { get, writable } from "svelte/store";
import { t, setLanguage } from "../i18n";
import { cleanupBackgrounds } from "../services/appearance";
import type { Settings } from "../services/local-state";
import { pickGameDirectory } from "../services/dialog";
import { getCompatibilityDefaults, listCompatibilityRunners, saveCompatibilityDefaults, type CompatibilityDefaults, type CompatibilityRunner } from "../services/game-settings";
import { settings, updateSettings } from "./settings";
import { appearancePreview } from "./appearance";
import { activeSection } from "./navigation";
import { appInfo } from "./app-info";
import { toMessage } from "../utils/errors";

interface State {
  draft: Settings | null;
  compatibility: CompatibilityDefaults | null;
  runners: CompatibilityRunner[];
  loading: boolean;
  saving: boolean;
}
export const onboarding = writable<State>({ draft: null, compatibility: null, runners: [], loading: false, saving: false });
let loadId = 0;
let initialDraft: Settings | null = null;

export async function startOnboarding(): Promise<void> {
  const request = ++loadId;
  const draft = structuredClone(get(settings).data);
  initialDraft = structuredClone(draft);
  onboarding.set({ draft, compatibility: null, runners: [], loading: get(appInfo).data.platform === "linux", saving: false });
  if (get(appInfo).data.platform !== "linux") return;
  const [defaults, discovery] = await Promise.allSettled([getCompatibilityDefaults(), listCompatibilityRunners()]);
  if (request !== loadId) return;
  if (defaults.status === "rejected") showToast(t("Impossibile leggere i default di compatibilità."), "error", { detail: toMessage(defaults.reason) });
  const diagnostics = discovery.status === "fulfilled" ? discovery.value.diagnostics : [toMessage(discovery.reason)];
  if (diagnostics.length > 0) showToast(t("Rilevamento runner"), "warning", { detail: diagnostics.join("\n") });
  onboarding.update((state) => ({ ...state, loading: false,
    compatibility: defaults.status === "fulfilled" ? defaults.value : null,
    runners: discovery.status === "fulfilled" ? discovery.value.runners : [],
  }));
}

export function changeOnboarding(changes: Partial<Settings>): void {
  onboarding.update((state) => {
    if (!state.draft || state.saving) return state;
    const draft = { ...state.draft, ...changes };
    setLanguage(draft.language);
    appearancePreview.set({ theme: draft.theme, appearance: draft.appearance });
    return { ...state, draft };
  });
}

export function changeCompatibility(changes: Partial<CompatibilityDefaults>): void {
  if (get(onboarding).saving) return;
  onboarding.update((state) => ({ ...state, compatibility: state.compatibility ? { ...state.compatibility, ...changes } : null }));
}

export async function chooseOnboardingDirectory(prefix = false): Promise<void> {
  const state = get(onboarding);
  if (state.saving) return;
  const request = loadId;
  onboarding.update(state => ({ ...state, saving: true }));
  let picked: string | null = null;
  try {
    picked = await pickGameDirectory(prefix ? state.compatibility?.prefixRoot : state.draft?.downloadPath);
  } catch (error) {
    if (request === loadId) showToast(t("Impossibile scegliere la cartella."), "error", { detail: toMessage(error) });
    return;
  } finally {
    if (request === loadId) onboarding.update(state => ({ ...state, saving: false }));
  }
  if (request !== loadId || picked === null) return;
  if (prefix) changeCompatibility({ prefixRoot: picked });
  else changeOnboarding({ downloadPath: picked });
}

export async function completeOnboarding(useCurrent = false): Promise<void> {
  const state = get(onboarding);
  if (!state.draft || state.saving || (!useCurrent && state.loading)) return;
  onboarding.update((state) => ({ ...state, saving: true }));
  try {
    if (!useCurrent && state.compatibility) await saveCompatibilityDefaults(state.compatibility);
    const changes = useCurrent ? {} : Object.fromEntries(Object.entries(state.draft).filter(([key, value]) =>
      JSON.stringify(value) !== JSON.stringify(initialDraft?.[key as keyof Settings])));
    const saved = await updateSettings({ ...changes, onboardingCompleted: true });
    activeSection.set(saved.launchInLibrary ? "library" : "home");
    setLanguage(saved.language);
    appearancePreview.set(null);
    showToast(t("Configurazione iniziale completata."), "success");
  } catch (error) { showToast(t("Impossibile salvare la configurazione iniziale."), "error", { detail: toMessage(error) }); }
  finally { onboarding.update((state) => ({ ...state, saving: false })); }
}

export function endOnboardingPreview(): void {
  ++loadId;
  setLanguage(get(settings).data.language);
  appearancePreview.set(null);
  void cleanupBackgrounds().catch((error: unknown) => showToast(t("Impossibile rimuovere gli sfondi inutilizzati."), "warning", { detail: toMessage(error) }));
}

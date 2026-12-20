import { showToast } from "./toast";
import { t } from "../i18n";
import { get, writable } from "svelte/store";
import { importLauncherGames, scanLauncherGames, type DetectedGame, type ImportItem, type Launcher, type LauncherReport } from "../services/launcher-import";
import { toMessage } from "../utils/errors";
import { games } from "./games";

export interface LauncherGroup { launcher: Launcher; games: DetectedGame[] }
interface State {
  groups: LauncherGroup[];
  selected: string[];
  results: ImportItem[];
  importing: boolean;
}

const initial = (): State => ({ groups: [], selected: [], results: [], importing: false });
export const launcherImport = writable<State>(initial());
let scanId = 0;

/** Only launchers with at least one detected game are offered. */
function groupsFromReports(reports: LauncherReport[]): LauncherGroup[] {
  return reports.flatMap((report) => report.status === "found" && report.games.length > 0 ? [{ launcher: report.launcher, games: report.games }] : []);
}

export const isImportable = (game: DetectedGame): boolean => game.executable !== null;
const importableKeys = (group: LauncherGroup): string[] => group.games.filter(isImportable).map((game) => game.key);

export function launcherSelection(group: LauncherGroup, selected: string[]): { count: number; total: number; all: boolean } {
  const keys = importableKeys(group);
  const count = keys.filter((key) => selected.includes(key)).length;
  return { count, total: keys.length, all: keys.length > 0 && count === keys.length };
}

export async function scanLaunchers(): Promise<void> {
  const request = ++scanId;
  try {
    const reports = await scanLauncherGames();
    if (request !== scanId) return;
    launcherImport.set({ ...initial(), groups: groupsFromReports(reports) });
    const details = reports.flatMap((report) => {
      if (report.status === "unreadable") return [`${report.launcher}: ${report.reason}`];
      if (report.status === "found") return report.warnings.map((warning) => `${report.launcher}: ${warning}`);
      return [];
    });
    if (details.length > 0) showToast(t("Rilevamento dei launcher completato con avvisi."), "warning", { detail: details.join("\n") });
  } catch (error) {
    if (request === scanId) showToast(t("Impossibile rilevare gli altri launcher."), "warning", { detail: toMessage(error), onRetry: () => void scanLaunchers() });
  }
}

export function resetLauncherImport(): void {
  ++scanId;
  launcherImport.set(initial());
}

export function toggleGame(key: string): void {
  launcherImport.update((state) => state.importing ? state : { ...state, selected: state.selected.includes(key) ? state.selected.filter((item) => item !== key) : [...state.selected, key] });
}

export function toggleLauncher(launcher: Launcher): void {
  launcherImport.update((state) => {
    const group = state.groups.find((item) => item.launcher === launcher);
    if (!group || state.importing) return state;
    const keys = importableKeys(group);
    const rest = state.selected.filter((key) => !keys.includes(key));
    return { ...state, selected: launcherSelection(group, state.selected).all ? rest : [...rest, ...keys] };
  });
}

/** Selected games already imported or skipped are not offered again. */
export async function runLauncherImport(): Promise<void> {
  const state = get(launcherImport);
  if (state.importing || state.selected.length === 0) return;
  const request = scanId;
  const selection = state.groups.flatMap((group) => group.games.filter((game) => state.selected.includes(game.key)).map((game) => ({ launcher: game.launcher, key: game.key })));
  launcherImport.update((current) => ({ ...current, importing: true }));
  try {
    const results = await importLauncherGames(selection);
    if (results.some((item) => item.status === "imported")) await games.reload();
    if (request !== scanId) return;
    for (const item of results) {
      const title = item.title;
      if (item.status === "failed") {
        showToast(t("{0}: importazione non riuscita.", undefined, [title]), "error", { detail: item.reason });
      } else if (item.status === "duplicate") {
        showToast(t("{0} è già nella libreria.", undefined, [title]), "info");
      } else {
        showToast(t("{0} importato.", undefined, [title]), "success");
        if (item.warning) showToast(t("{0}: importazione con avvisi.", undefined, [title]), "warning", { detail: item.warning });
      }
    }
    const done = new Set(results.filter((item) => item.status !== "failed").map((item) => item.key));
    launcherImport.update((current) => ({ ...current, results: [...current.results.filter((item) => !results.some((fresh) => fresh.key === item.key)), ...results], selected: current.selected.filter((key) => !done.has(key)) }));
  } catch (error) {
    if (request === scanId) showToast(t("Impossibile importare i giochi."), "error", { detail: toMessage(error) });
  } finally {
    if (request === scanId) launcherImport.update((current) => ({ ...current, importing: false }));
  }
}

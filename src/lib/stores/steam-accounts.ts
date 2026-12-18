import { get } from "svelte/store";
import { t } from "../i18n";
import { showToast } from "./toast";
import {
  listSavedSteamAccounts,
  setGameSteamAccountPreference,
  type SavedSteamAccounts,
} from "../services/steam-accounts";
import { reconcileGame } from "./games";
import { createResource } from "./resource";
import { notifyLibraryLoad } from "./library-notices";

const empty: SavedSteamAccounts = { accounts: [], diagnostics: [] };

export const savedSteamAccounts = createResource<SavedSteamAccounts>(
  empty,
  listSavedSteamAccounts,
  (value) => value.accounts.length === 0,
);
notifyLibraryLoad(savedSteamAccounts, "Impossibile caricare gli account Steam.");

let accountDiagnostics: string | null = null;
savedSteamAccounts.subscribe(({ status, data }) => {
  if (status !== "ready" && status !== "empty") return;
  const detail = data.diagnostics.join("\n");
  if (detail === accountDiagnostics) return;
  accountDiagnostics = detail;
  if (detail) showToast(t("Diagnostica degli account Steam"), "warning", { detail });
});

export function ensureSavedSteamAccounts(): void {
  const { status } = get(savedSteamAccounts);
  // A failed attempt must not pin the selector to an error for the session.
  if (status !== "idle" && status !== "error") return;
  void savedSteamAccounts.reload();
}

export async function saveGameSteamAccount(gameId: string, steamId: string | null): Promise<void> {
  reconcileGame(await setGameSteamAccountPreference(gameId, steamId));
}

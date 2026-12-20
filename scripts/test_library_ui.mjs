import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { get, writable } from "svelte/store";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const defaultView = { mode: "grid", sort: "name", descending: false, coverScale: 100, favoritesOnly: false, playStatus: null };

// library-ui is imported once (identical module URLs are cached), with a settings
// store whose saves resolve or reject on demand.
const settings = writable({ status: "ready", data: {} });
let saves = [];
globalThis.libraryViewFixture = {
  settings,
  updateSettings: (changes) => new Promise((resolve, reject) => saves.push({ changes, resolve: () => { settings.update((state) => ({ ...state, data: { ...state.data, ...changes } })); resolve(); }, reject })),
};
const { load: loadUi } = createModuleLoader({
  "src/lib/stores/settings.ts": dataModule("export const settings = globalThis.libraryViewFixture.settings; export const updateSettings = (changes) => globalThis.libraryViewFixture.updateSettings(changes);"),
});
const libraryUi = await import(await loadUi("src/lib/stores/library-ui.ts"));

async function loadLibraryUi(data) {
  settings.set({ status: "ready", data });
  saves = [];
  return { settings, saves, ...libraryUi };
}

test("view changes show at once and queued changes build on each other", async () => {
  const { saves, libraryView, updateLibraryView } = await loadLibraryUi({ libraryView: defaultView });
  const first = updateLibraryView({ sort: "playtime", descending: true });
  assert.equal(get(libraryView).sort, "playtime");
  const second = updateLibraryView({ mode: "list" });
  // The second save carries the first change even though it is not saved yet.
  assert.deepEqual(saves[1].changes.libraryView, { ...defaultView, sort: "playtime", descending: true, mode: "list" });
  saves[0].resolve();
  await first;
  assert.equal(get(libraryView).mode, "list", "an older save does not hide a pending change");
  saves[1].resolve();
  await second;
  assert.deepEqual(get(libraryView), { ...defaultView, sort: "playtime", descending: true, mode: "list" });
});

test("cover size previews without saving and a failed save restores the saved view", async () => {
  const { saves, libraryView, previewLibraryView, updateLibraryView } = await loadLibraryUi({ libraryView: defaultView });
  previewLibraryView({ coverScale: 130 });
  assert.equal(get(libraryView).coverScale, 130);
  assert.equal(saves.length, 0);
  const commit = updateLibraryView();
  assert.equal(saves[0].changes.libraryView.coverScale, 130);
  saves[0].reject(new Error("disk full"));
  await assert.rejects(commit, /disk full/);
  assert.equal(get(libraryView).coverScale, 100);
});


test("an older save completing mid-drag does not discard the newer cover preview", async () => {
  const { saves, libraryView, previewLibraryView, updateLibraryView } = await loadLibraryUi({ libraryView: defaultView });
  const first = updateLibraryView({ descending: true });
  previewLibraryView({ coverScale: 140 });
  saves[0].resolve();
  await first;
  assert.equal(get(libraryView).coverScale, 140);
  const commit = updateLibraryView({ coverScale: 140 });
  assert.equal(saves[1].changes.libraryView.coverScale, 140);
  saves[1].resolve();
  await commit;
  assert.equal(get(libraryView).coverScale, 140);
});


async function loadSteamLibraryFixture() {
  const calls = { scan: 0, games: 0, hidden: 0 };
  const enabled = writable({ data: { syncSteamGames: true } });
  const fixtures = { calls, enabled, diagnostics: [], failure: null, organizeFailure: null };
  globalThis.steamLibraryFeedbackFixture = fixtures;
  const ref = "globalThis.steamLibraryFeedbackFixture";
  const catalog = await readFile(new URL("../src/lib/i18n/en.json", import.meta.url), "utf8");
  const locale = await createModuleLoader({
    "src/lib/i18n/en.json": dataModule("export default " + catalog),
  }).load("src/lib/i18n/index.ts");
  const { load } = createModuleLoader({
    "src/lib/i18n": locale,
    "src/lib/stores/settings.ts": dataModule(`export const settings = ${ref}.enabled;`),
    "src/lib/stores/games.ts": dataModule(`export const games = { reload: async () => { ${ref}.calls.games++; } };
      export const hiddenSteamGames = { reload: async () => { ${ref}.calls.hidden++; } };`),
    "src/lib/services/steam.ts": dataModule(`export async function importSteamInstallations() {
      const fixture = ${ref}; fixture.calls.scan++; if (fixture.failure) throw Error(fixture.failure);
      return { detected: 1, inserted: 1, updated: 0, unchanged: 0, removed: 0, diagnostics: fixture.diagnostics };
    }`),
    "src/lib/services/library-organization.ts": dataModule(`
      export const getLibraryOrganization = async () => {
        if (${ref}.organizeFailure) throw Error(${ref}.organizeFailure);
        return { games: [], collections: [] };
      };
      export const createCollection = () => {}, deleteCollection = () => {}, renameCollection = () => {},
        reorderCollections = () => {}, setGamesCollections = () => {}, setGamesFavorite = () => {}, setGamesPlayStatus = () => {};
    `),
  });
  const steam = await import(await load("src/lib/stores/steam-library.ts"));
  const history = await import(await load("src/lib/stores/notifications.ts"));
  const toast = await import(await load("src/lib/stores/toast.ts"));
  const { libraryOrganization } = await import(await load("src/lib/stores/library-organization.ts"));
  const { setLanguage } = await import(locale);
  return { ...steam, ...history, ...toast, fixtures, libraryOrganization, setLanguage };
}

test("Steam diagnostics are grouped and announced once per session", async () => {
  const { fixtures, importSteamLibrary, notifications, steamLibrary, toast, dismissToast } = await loadSteamLibraryFixture();
  const kind = "unverifiedGameType";
  await importSteamLibrary();
  assert.equal(get(notifications).length, 0);
  fixtures.diagnostics = [{ kind: "missingRoots", appId: null, name: null, detail: null }];
  await importSteamLibrary();
  const firstId = get(notifications)[0].id;
  dismissToast(get(toast)[0].id);
  fixtures.diagnostics = [
    { kind, appId: 10, name: "Runtime Tool", detail: null },
    { kind, appId: 20, name: null, detail: null },
    { kind, appId: 10, name: "Runtime Tool", detail: null },
    { kind: "libraryAccess", appId: null, name: null, detail: "NotFound" },
  ];
  await Promise.all([importSteamLibrary(), importSteamLibrary()]);
  await importSteamLibrary();
  assert.deepEqual(fixtures.calls, { scan: 4, games: 4, hidden: 4 });
  assert.equal(get(steamLibrary).importResult.inserted, 1);
  const notices = get(notifications);
  assert.equal(notices.length, 1);
  assert.equal(notices[0].id, firstId);
  assert.deepEqual(get(toast), []);
  assert.equal(notices[0].tone, "warning");
  assert.equal(notices[0].message, "2 Steam apps not shown: type unverified");
  assert.equal(notices[0].detail, "Game type unverified (2)\nRuntime Tool\nSteam app 20\n\nSteam library inaccessible (1)\nNotFound");
});

test("Steam diagnostics use Italian copy and a singular count", async () => {
  const { fixtures, importSteamLibrary, notifications, setLanguage } = await loadSteamLibraryFixture();
  setLanguage("it");
  fixtures.diagnostics = [{ kind: "unverifiedGameType", appId: 10, name: null, detail: null }];
  await importSteamLibrary();
  assert.equal(get(notifications)[0].message, "1 app Steam non mostrata: tipo non verificato");
  assert.match(get(notifications)[0].detail, /App Steam 10/);
});

test("Steam sync and organization errors retain their retry actions", async () => {
  const { fixtures, importSteamLibrary, libraryOrganization, notifications, retryNotification } = await loadSteamLibraryFixture();
  fixtures.failure = "Steam disconnected";
  await importSteamLibrary();
  await importSteamLibrary();
  assert.equal(get(notifications).length, 1);
  const [steamError] = get(notifications);
  assert.equal(steamError.detail, "Steam disconnected");
  fixtures.failure = null;
  assert.equal(retryNotification(steamError.id), true);
  await importSteamLibrary();
  assert.deepEqual(fixtures.calls, { scan: 3, games: 1, hidden: 1 });

  fixtures.organizeFailure = "Database unavailable";
  await libraryOrganization.load();
  await libraryOrganization.load();
  assert.equal(get(notifications).length, 2);
  const [organizationError] = get(notifications);
  assert.equal(organizationError.detail, "Database unavailable");
  fixtures.organizeFailure = null;
  assert.equal(retryNotification(organizationError.id), true);
  await libraryOrganization.load();
  assert.equal(get(libraryOrganization).status, "ready");
});

import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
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

test("library routes show a busy skeleton before games load", async (t) => {
  const dom = new JSDOM('<!doctype html><body><div id="library"></div><div id="detail"></div></body>', { pretendToBeVisual: true });
  dom.window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  const keys = ["window", "document", "HTMLElement", "Element", "Node", "Text", "Comment", "customElements", "matchMedia"];
  for (const key of keys) globalThis[key] = dom.window[key];
  t.after(() => {
    dom.window.close();
    for (const key of keys) delete globalThis[key];
  });
  const { mount, unmount, flushSync } = await import("svelte");
  const storeImport = `import { writable } from "${import.meta.resolve("svelte/store")}";`;
  const { load } = createModuleLoader({
    "src/lib/i18n": dataModule(`${storeImport} export const language = writable('it'); export const t = value => value;`),
    "@tauri-apps/api/window": dataModule("export const getCurrentWindow = () => ({});"),
    "src/lib/stores/window-activity": dataModule(`${storeImport} export const windowActive = writable(false); export const windowVisible = writable(false);`),
    "@tauri-apps/api/core": dataModule(`export const invoke = async command => {
      if (command === 'get_library_organization') return { collections: [], games: [] };
      if (command === 'list_moddable_games') return [];
      throw new Error(command);
    };`),
  });
  const { openGame, selectSection, selectedGameId } = await import(await load("src/lib/stores/navigation.ts"));
  const { games } = await import(await load("src/lib/stores/games.ts"));
  const assertSkeleton = (target) => {
    const loading = target.querySelector('[role="status"][aria-busy="true"]');
    assert.match(loading?.textContent ?? "", /Caricamento/);
    assert.ok(loading.querySelector('[aria-hidden="true"]'));
    assert.doesNotMatch(target.textContent, /Nessun gioco visibile|Il gioco non è più disponibile/);
  };

  const libraryTarget = document.getElementById("library");
  const detailTarget = document.getElementById("detail");
  const Library = (await import(await load("src/lib/features/library/LibraryView.svelte"))).default;
  const Detail = (await import(await load("src/lib/features/library/LibraryGameDetail.svelte"))).default;
  selectSection("library");
  const library = mount(Library, { target: libraryTarget });
  try {
    flushSync();
    assertSkeleton(libraryTarget);
    openGame("shortcut");
    const detail = mount(Detail, { target: detailTarget, props: { gameId: "shortcut" } });
    try {
      flushSync();
      assertSkeleton(detailTarget);
      assert.equal(get(selectedGameId), "shortcut");
      games.set([]);
      flushSync();
      assert.equal(get(selectedGameId), null, "only a completed read can dismiss a missing game route");
      assert.equal(libraryTarget.querySelector('[aria-busy="true"]'), null);
      assert.match(libraryTarget.textContent, /Nessun gioco visibile/);
    } finally {
      await unmount(detail);
    }
  } finally {
    await unmount(library);
  }
});


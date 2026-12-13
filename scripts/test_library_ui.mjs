import assert from "node:assert/strict";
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

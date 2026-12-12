import assert from "node:assert/strict";
import { test } from "node:test";
import { get } from "svelte/store";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const deferred = () => {
  let resolve;
  const promise = new Promise((done) => { resolve = done; });
  return { promise, resolve };
};
const empty = { manifest: null, contentRevision: "none", availabilityRevision: "none", cachedAt: null, stale: false, warning: null, sources: [] };
const installed = { ...empty, manifest: { schemaVersion: 1, generatedAt: "2026-09-22T00:00:00Z", verified: [], unverified: [] }, contentRevision: "content-1", availabilityRevision: "avail-1", sources: [{ id: "one", url: "https://example.invalid/games.json", cachedAt: 100, stale: false, warning: null, gameCount: 0 }] };

function fixture(name, invoke, listen = async () => () => {}) {
  globalThis[name] = { invoke, listen, sections: [], invalidations: 0 };
  return createModuleLoader({
    "src/lib/stores/game-updates": dataModule("export const gameUpdates = { reload: async () => {}, load: async () => {} };"),
    "src/lib/i18n": dataModule("export const t = value => value;"),
    "@tauri-apps/api/core": dataModule(`export const invoke = (...args) => globalThis.${name}.invoke(...args);`),
    "@tauri-apps/api/event": dataModule(`export const listen = (...args) => globalThis.${name}.listen(...args);`),
    "src/lib/services/catalog": dataModule(`export const invalidateCatalogAvailability = () => { globalThis.${name}.invalidations++; };`),
    "src/lib/stores/navigation": dataModule(`export const openSettings = section => globalThis.${name}.sections.push(section);`),
  });
}

test("source mutations wait for an older refresh and removals invalidate its availability", async () => {
  const refresh = deferred();
  const calls = [];
  const { load } = fixture("sourceSerial", async (command) => {
    calls.push(command);
    if (command === "refresh_legio_source") return refresh.promise;
    if (command === "remove_download_source") return empty;
    throw new Error(command);
  });
  const store = await import(await load("src/lib/stores/source.ts"));
  const refreshing = store.refreshSource();
  await new Promise(setImmediate);
  const removing = store.removeSource("one");
  await new Promise(setImmediate);
  assert.deepEqual(calls, ["refresh_legio_source"]);
  refresh.resolve(installed);
  await Promise.all([refreshing, removing]);
  assert.deepEqual(calls, ["refresh_legio_source", "remove_download_source"]);
  assert.equal(get(store.source).data.manifest, null);
  assert.equal(get(store.sourceBusy), false);
  assert.equal(globalThis.sourceSerial.invalidations, 2);
});

test("failed additions preserve installed sources and allow retry", async () => {
  let fail = true;
  const { load } = fixture("sourceRetry", async () => {
    if (fail) throw new Error("Invalid manifest");
    return installed;
  });
  const store = await import(await load("src/lib/stores/source.ts"));
  store.source.set(installed);
  assert.equal(await store.addSource("https://example.invalid/games.json"), false);
  assert.equal(get(store.source).data.sources.length, 1);
  assert.equal(get(store.sourceActionError), "Invalid manifest");
  fail = false;
  assert.equal(await store.addSource("https://example.invalid/games.json"), true);
  assert.equal(get(store.sourceActionError), null);
});

test("source links wait for confirmation and are queued once", async () => {
  let listener;
  let reads = 0;
  const calls = [];
  const queue = [{ url: "https://example.invalid/one.json", error: null }];
  const { load } = fixture("sourceLinks", async (command) => {
    calls.push(command);
    if (command === "take_source_links") {
      reads++;
      return { requests: queue.splice(0), registrationError: null };
    }
    throw new Error(command);
  }, async (_event, callback) => { listener = callback; return () => {}; });
  const links = await import(await load("src/lib/stores/source-links.ts"));
  const startup = links.startSourceLinks();
  await new Promise(setImmediate);
  queue.push({ url: "https://example.invalid/two.json", error: null }, { url: "https://example.invalid/one.json", error: null });
  listener();
  await startup;
  await links.startSourceLinks();
  await new Promise(setImmediate);
  assert.equal(reads, 2);
  assert.deepEqual(calls, ["take_source_links", "take_source_links"]);
  assert.equal(get(links.currentSourceLink), "https://example.invalid/one.json");
  links.dismissSourceLink();
  assert.equal(get(links.currentSourceLink), "https://example.invalid/two.json");
  links.dismissSourceLink();
  assert.equal(get(links.currentSourceLink), null);
  assert.deepEqual(globalThis.sourceLinks.sections, ["sources", "sources", "sources"]);
});

test("theme links queue a profile for confirmation and never open the sources page", async () => {
  const profile = { version: 1, theme: "violet", appearance: {} };
  const { load } = fixture("themeLinks", async () => ({
    requests: [{ url: null, theme: profile, error: null }, { url: "https://example.invalid/one.json", theme: null, error: null }],
    registrationError: null,
  }));
  const links = await import(await load("src/lib/stores/source-links.ts"));
  await links.startSourceLinks();
  assert.deepEqual(get(links.currentThemeLink), profile);
  assert.equal(get(links.currentSourceLink), "https://example.invalid/one.json");
  assert.deepEqual(globalThis.themeLinks.sections, ["sources"]);
  links.dismissThemeLink();
  assert.equal(get(links.currentThemeLink), null);
});

test("freshness and content-only refreshes skip catalog availability invalidation", async () => {
  const snapshots = [
    {
      ...installed,
      manifest: { ...installed.manifest, generatedAt: "2026-09-23T00:00:00Z" },
      cachedAt: 200,
      stale: false,
    },
    {
      ...installed,
      manifest: { ...installed.manifest, generatedAt: "2026-09-24T00:00:00Z" },
      contentRevision: "content-2",
      availabilityRevision: "avail-1",
      cachedAt: 201,
      stale: false,
    },
    {
      ...installed,
      manifest: { ...installed.manifest, generatedAt: "2026-09-25T00:00:00Z" },
      contentRevision: "content-3",
      availabilityRevision: "avail-2",
      cachedAt: 202,
      stale: false,
    },
  ];
  const { load } = fixture("sourceRevisions", async (command) => {
    if (command === "refresh_legio_source") return snapshots.shift();
    throw new Error(command);
  });
  const store = await import(await load("src/lib/stores/source.ts"));
  store.source.set({ ...installed, cachedAt: 100, stale: true });
  assert.equal(globalThis.sourceRevisions.invalidations, 1);

  await store.refreshSource();
  assert.equal(get(store.source).data.cachedAt, 200);
  assert.equal(get(store.source).data.stale, false);
  assert.equal(globalThis.sourceRevisions.invalidations, 1);

  await store.refreshSource();
  assert.equal(get(store.source).data.contentRevision, "content-2");
  assert.equal(globalThis.sourceRevisions.invalidations, 1);

  await store.refreshSource();
  assert.equal(get(store.source).data.availabilityRevision, "avail-2");
  assert.equal(globalThis.sourceRevisions.invalidations, 2);
});


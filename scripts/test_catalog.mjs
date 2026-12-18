import assert from "node:assert/strict";
import { test } from "node:test";
import { get } from "svelte/store";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const defaults = { sort: "relevance", availability: "all" };
const filtered = { sort: "name_desc", availability: "verified" };
const result = (id, { offset = 0, limit = 20 } = {}, total = 1, nextRemoteOffset = null) => ({
  games: Array.from({ length: Math.min(limit, total - offset) }, (_, index) => ({
    steamAppId: id + index, name: `Game ${id + index}`, availability: "verified",
  })),
  generation: 1, offset, total, nextRemoteOffset, cachedAt: 1, stale: false,
  nextOffset: offset + limit < total ? offset + limit : null,
});

function fixture(name, invoke) {
  globalThis[name] = invoke;
  return createModuleLoader({
    "src/lib/i18n": dataModule("export const t = value => value;"),
    "@tauri-apps/api/core": dataModule(`export const invoke = (...args) => globalThis.${name}(...args);`),
    "src/lib/utils/errors": dataModule("export const toMessage = error => String(error);"),
    "src/lib/stores/source": dataModule(`import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))}; export const source = writable({ data: { manifest: null, contentRevision: "none", availabilityRevision: "none", stale: false } });`),
  });
}

test("catalog caches and pending requests are isolated by both filters", async () => {
  const requests = [];
  const { load } = fixture("catalogCacheOptions", (_command, args) => new Promise(resolve => requests.push({ args, resolve })));
  const service = await import(await load("src/lib/services/catalog.ts"));
  const first = service.refreshCatalogCached("Portal", defaults);
  const again = service.refreshCatalogCached(" portal ", defaults);
  const differentSort = service.refreshCatalogCached("portal", { ...defaults, sort: "name_asc" });
  const differentAvailability = service.refreshCatalogCached("portal", filtered);
  assert.equal(first, again);
  assert.equal(requests.length, 3);
  requests.forEach((request, index) => request.resolve(result(index + 1)));
  await Promise.all([first, differentSort, differentAvailability]);
  assert.equal(service.cachedCatalogSearch("PORTAL", defaults).games[0].steamAppId, 1);
  assert.equal(service.cachedCatalogSearch("portal", { ...defaults, sort: "name_asc" }).games[0].steamAppId, 2);
  assert.equal(service.cachedCatalogSearch("portal", filtered).games[0].steamAppId, 3);
});

test("changing a source prevents an older refresh from repopulating the cache", async () => {
  let finish;
  const { load } = fixture("catalogSourceInvalidation", () => new Promise(resolve => { finish = resolve; }));
  const service = await import(await load("src/lib/services/catalog.ts"));
  const request = service.refreshCatalogCached("portal", filtered);
  service.invalidateCatalogAvailability();
  finish(result(1));
  await request;
  assert.equal(service.cachedCatalogSearch("portal", filtered), null);
});

test("filter changes discard older results and apply to later pages", async () => {
  const remote = [];
  const calls = [];
  const { load } = fixture("catalogStoreOptions", async (command, args) => {
    calls.push([command, args]);
    if (command === "search_catalog") return result(1, args, 40);
    return new Promise(resolve => remote.push({ args, resolve }));
  });
  const store = await import(await load("src/lib/stores/catalog.ts"));
  const first = store.runCatalogSearch("portal", defaults);
  await new Promise(setImmediate);
  const second = store.runCatalogSearch("portal", filtered);
  await new Promise(setImmediate);
  assert.equal(remote.length, 2);
  remote[1].resolve(result(2, remote[1].args, 40, 50));
  await second;
  remote[0].resolve(result(99));
  await first;
  assert.equal(get(store.catalog).results[0].steamAppId, 2);
  await store.loadCatalogPage(2);
  assert.deepEqual(calls.at(-1), ["search_catalog", { query: "portal", offset: 20, limit: 20, options: filtered }]);
  const next = store.loadCatalogPage(3);
  assert.deepEqual(calls.at(-1), ["refresh_catalog", { query: "portal", offset: 40, limit: 20, skip: 50, options: filtered }]);
  remote.at(-1).resolve(result(4, remote.at(-1).args, 41));
  await next;
  assert.equal(get(store.catalog).results[0].steamAppId, 4);
});

test("source changes invalidate a pending catalog page", async () => {
  let finish;
  const { load } = fixture("catalogLocalInvalidation", async (command, args) => {
    if (command === "search_catalog" && args.offset > 0) return new Promise(resolve => { finish = resolve; });
    return result(1, args, 21);
  });
  const store = await import(await load("src/lib/stores/catalog.ts"));
  const service = await import(await load("src/lib/services/catalog.ts"));
  const { source } = await import(await load("src/lib/stores/source"));
  await store.runCatalogSearch("portal", filtered);
  const loading = store.loadCatalogPage(2);
  service.invalidateCatalogAvailability();
  source.set({ data: { manifest: { verified: [], unverified: [] }, contentRevision: "content-1", availabilityRevision: "avail-1", stale: false } });
  finish(result(99, { offset: 20 }, 21));
  await loading;
  assert.equal(service.cachedCatalogSearch("portal", filtered), null);
  assert.equal(get(store.catalog).results[0].steamAppId, 1);
});

test("retry preserves the remote cursor and filters", async () => {
  const calls = [];
  let offline = true;
  const { load } = fixture("catalogPageRetry", async (command, args) => {
    if (command === "report_application_event") return;
    calls.push([command, args]);
    if (args.skip === 50) {
      if (offline) throw new Error("Offline");
      return result(21, args, 21);
    }
    return result(1, args, 20, 50);
  });
  const store = await import(await load("src/lib/stores/catalog.ts"));
  await store.runCatalogSearch("portal", filtered);
  await store.loadCatalogPage(2);
  assert.match(get(store.catalog).error, /Offline/);
  const history = await import(await load("src/lib/stores/notifications.ts"));
  const [notice] = get(history.notifications);
  assert.match(notice.detail, /Offline/);
  offline = false;
  assert.equal(history.retryNotification(notice.id), true);
  await new Promise(setImmediate);
  const page = ["refresh_catalog", { query: "portal", skip: 50, offset: 20, limit: 20, options: filtered }];
  assert.deepEqual(calls.slice(-2), [page, page]);
  assert.equal(get(store.catalog).error, null);
});

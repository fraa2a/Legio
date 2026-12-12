import assert from "node:assert/strict";
import { test } from "node:test";
import { get } from "svelte/store";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const defaults = { sort: "relevance", availability: "all" };
const filtered = { sort: "name_desc", availability: "verified" };
const frame = () => new Promise(setImmediate);
const result = ({ offset = 0, limit = 20, generation = 1 } = {}, total = 45, nextRemoteOffset = null, firstId = 1) => ({
  generation, offset, total, nextRemoteOffset, cachedAt: 1, stale: false,
  nextOffset: offset + limit < total ? offset + limit : null,
  games: Array.from({ length: Math.max(0, Math.min(limit, total - offset)) }, (_, index) => {
    const steamAppId = firstId + offset + index;
    return { steamAppId, name: `Game ${steamAppId}`, availability: "verified" };
  }),
});

function fixture(name, invoke) {
  globalThis[name] = invoke;
  return createModuleLoader({
    "@tauri-apps/api/core": dataModule(`export const invoke = (...args) => globalThis.${name}(...args);`),
    "src/lib/utils/errors": dataModule("export const toMessage = error => String(error);"),
    "src/lib/stores/source": dataModule(`import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))}; export const source = writable({ data: { manifest: null, contentRevision: "none", availabilityRevision: "none", stale: false } });`),
  });
}

const snapshot = (contentRevision, availabilityRevision, cachedAt = 100) => ({
  data: { manifest: { verified: [], unverified: [] }, contentRevision, availabilityRevision, cachedAt, stale: cachedAt === 100 },
});

test("Steam lookup coalesces first pages by query and options", async () => {
  const requests = [];
  const { load } = fixture("catalogCacheOptions", (_command, args) => new Promise(resolve => requests.push({ args, resolve })));
  const service = await import(await load("src/lib/services/catalog.ts"));
  const first = service.refreshCatalogCached("Portal", defaults);
  const again = service.refreshCatalogCached(" portal ", defaults);
  const differentSort = service.refreshCatalogCached("portal", { ...defaults, sort: "name_asc" });
  const differentAvailability = service.refreshCatalogCached("portal", filtered);
  assert.equal(first, again);
  assert.equal(requests.length, 3);
  requests.forEach(({ args, resolve }, index) => {
    assert.equal(args.offset, 0);
    assert.equal(args.skip, 0);
    assert.equal(args.limit, undefined);
    resolve(result(args, 1, null, index + 1));
  });
  await Promise.all([first, differentSort, differentAvailability]);
  assert.equal(service.cachedCatalogSearch("PORTAL", defaults).games[0].steamAppId, 1);
  assert.equal(service.cachedCatalogSearch("portal", { ...defaults, sort: "name_asc" }).games[0].steamAppId, 2);
  assert.equal(service.cachedCatalogSearch("portal", filtered).games[0].steamAppId, 3);
});

test("source invalidation discards a pending Steam lookup", async () => {
  let finish;
  const { load } = fixture("catalogSourceInvalidation", () => new Promise(resolve => { finish = resolve; }));
  const service = await import(await load("src/lib/services/catalog.ts"));
  const request = service.refreshCatalogCached("portal", filtered);
  service.invalidateCatalogAvailability();
  finish(result());
  assert.equal(await request, null);
  assert.equal(service.cachedCatalogSearch("portal", filtered), null);
});

test("Store navigates exact slices and reuses pages in the current generation", async () => {
  const calls = [];
  let generation = 1;
  const { load } = fixture("catalogSlices", async (command, args) => {
    calls.push([command, args]);
    if (command === "refresh_catalog") generation++;
    return result({ ...args, generation });
  });
  const { catalog, runCatalogSearch, loadCatalogPage } = await import(await load("src/lib/stores/catalog.ts"));
  await runCatalogSearch("portal", defaults);
  for (const [page, firstId, size] of [[2, 21, 20], [3, 41, 5], [2, 21, 20], [1, 1, 20]]) {
    await loadCatalogPage(page);
    assert.equal(get(catalog).offset, (page - 1) * 20);
    assert.equal(get(catalog).results.length, size);
    assert.equal(get(catalog).results[0].steamAppId, firstId);
  }
  assert.deepEqual(calls.map(([command, args]) => [command, args.offset, args.limit]), [
    ["search_catalog", 0, 20], ["refresh_catalog", 0, 20], ["search_catalog", 20, 20], ["search_catalog", 40, 20],
  ]);
  for (const options of [{ ...defaults, sort: "name_desc" }, filtered]) {
    await runCatalogSearch("portal", options);
    assert.equal(get(catalog).offset, 0);
    await loadCatalogPage(2);
    assert.deepEqual(calls.at(-1), ["search_catalog", { query: "portal", options, offset: 20, limit: 20 }]);
  }
});

test("switching filters discards an older in-flight refresh", async () => {
  const remote = [];
  const { load } = fixture("catalogFilterRace", async (command, args) => {
    if (command === "search_catalog") return result(args);
    return new Promise(resolve => remote.push(resolve));
  });
  const { catalog, runCatalogSearch } = await import(await load("src/lib/stores/catalog.ts"));
  const first = runCatalogSearch("portal", defaults);
  await frame();
  const second = runCatalogSearch("portal", filtered);
  await frame();
  remote[1](result({ generation: 3 }, 45, 50, 201));
  await second;
  remote[0](result({ generation: 2 }, 45, null, 901));
  await first;
  assert.equal(get(catalog).results[0].steamAppId, 201);
  assert.deepEqual(get(catalog).options, filtered);
});

test("a page from an older native generation is re-read, never cached", async () => {
  let finish;
  let generation = 1;
  const calls = [];
  const { load } = fixture("catalogOlderGeneration", async (command, args) => {
    calls.push([command, args]);
    if (command === "refresh_catalog") generation++;
    if (args.offset === 20 && generation === 2) return new Promise(resolve => { finish = resolve; });
    return result({ ...args, generation }, 45, null, generation * 100);
  });
  const { catalog, runCatalogSearch, loadCatalogPage } = await import(await load("src/lib/stores/catalog.ts"));
  const service = await import(await load("src/lib/services/catalog.ts"));
  await runCatalogSearch("portal");
  const loading = loadCatalogPage(2);
  await service.refreshCatalogCached("another title");
  finish(result({ generation: 2, offset: 20 }, 45, null, 200));
  await loading;
  assert.equal(get(catalog).results[0].steamAppId, 320);
  await loadCatalogPage(1);
  assert.equal(get(catalog).results[0].steamAppId, 300);
  assert.deepEqual(calls.slice(2).map(([command, args]) => [command, args.offset, args.limit]), [
    ["search_catalog", 20, 20], ["refresh_catalog", 0, undefined], ["search_catalog", 20, 20], ["search_catalog", 0, 20],
  ]);
});

test("remote failure keeps the visible page and retries its remote cursor", async () => {
  const calls = [];
  let offline = true;
  const { load } = fixture("catalogPageRetry", async (command, args) => {
    if (command === "report_application_event") return;
    calls.push([command, args]);
    if (command === "refresh_catalog" && args.skip > 0) {
      if (offline) throw new Error("Offline");
      return result({ ...args, generation: 3 }, 65);
    }
    return result({ ...args, generation: 2 }, 45, command === "refresh_catalog" ? 50 : null);
  });
  const { catalog, runCatalogSearch, loadCatalogPage, retryCatalogSearch } = await import(await load("src/lib/stores/catalog.ts"));
  await runCatalogSearch("portal", filtered);
  await loadCatalogPage(3);
  assert.equal(calls.at(-1)[0], "search_catalog");
  const last = get(catalog).results;
  await loadCatalogPage(4);
  assert.match(get(catalog).error, /Offline/);
  assert.equal(get(catalog).results, last);
  assert.equal(get(catalog).offset, 40);
  assert.equal(get(catalog).nextRemoteOffset, 50);
  offline = false;
  retryCatalogSearch();
  await frame();
  const remote = ["refresh_catalog", { query: "portal", options: filtered, offset: 60, limit: 20, skip: 50 }];
  assert.deepEqual(calls.slice(-2), [remote, remote]);
  assert.equal(get(catalog).error, null);
  assert.equal(get(catalog).offset, 60);
  assert.equal(get(catalog).results.length, 5);
});

test("initial refresh failure keeps local results and retries page one", async () => {
  const calls = [];
  let offline = true;
  const { load } = fixture("catalogInitialRetry", async (command, args) => {
    if (command === "report_application_event") return;
    calls.push([command, args]);
    if (command === "refresh_catalog" && offline) throw new Error("Offline");
    return result(args);
  });
  const { catalog, runCatalogSearch, loadCatalogPage, retryCatalogSearch } = await import(await load("src/lib/stores/catalog.ts"));
  await runCatalogSearch("portal", filtered);
  assert.equal(get(catalog).status, "ready");
  assert.equal(get(catalog).results.length, 20);
  assert.match(get(catalog).error, /Offline/);
  offline = false;
  retryCatalogSearch();
  assert.equal(get(catalog).results.length, 20);
  await frame();
  assert.equal(get(catalog).error, null);
  await loadCatalogPage(2);
  assert.deepEqual(calls.map(([command, args]) => [command, args.offset, args.limit]), [
    ["search_catalog", 0, 20], ["refresh_catalog", 0, 20], ["search_catalog", 0, 20], ["refresh_catalog", 0, 20], ["search_catalog", 20, 20],
  ]);
});

test("freshness-only refresh preserves pending pages and source revisions discard them", async () => {
  let finishRemote;
  let finishPage;
  let generation = 1;
  const { load } = fixture("catalogSourceRevision", async (command, args) => {
    if (command === "refresh_catalog") return new Promise(resolve => { finishRemote = resolve; });
    if (args.offset !== 0) return new Promise(resolve => { finishPage = resolve; });
    return result({ ...args, generation });
  });
  const { catalog, runCatalogSearch, loadCatalogPage } = await import(await load("src/lib/stores/catalog.ts"));
  const { source } = await import(await load("src/lib/stores/source"));
  source.set(snapshot("content-1", "avail-1"));
  const search = runCatalogSearch("portal", filtered);
  await frame();
  source.set(snapshot("content-1", "avail-1", 200));
  generation = 2;
  finishRemote(result({ generation }, 45, null, 201));
  await search;
  assert.equal(get(catalog).results[0].steamAppId, 201);

  const loading = loadCatalogPage(2);
  source.set(snapshot("content-1", "avail-1", 300));
  finishPage(result({ offset: 20, generation: 2 }, 45, null, 201));
  await loading;
  assert.equal(get(catalog).results[0].steamAppId, 221);

  const stalePage = loadCatalogPage(3);
  source.set(snapshot("content-2", "avail-1", 400));
  finishPage(result({ offset: 40, generation: 2 }, 45, null, 901));
  await stalePage;
  assert.equal(get(catalog).results[0].steamAppId, 221);

  const renewed = runCatalogSearch("portal", filtered);
  await frame();
  source.set(snapshot("content-2", "avail-2", 500));
  finishRemote(result({ generation: 3 }, 45, null, 901));
  await renewed;
  assert.equal(get(catalog).results[0].steamAppId, 1);
});

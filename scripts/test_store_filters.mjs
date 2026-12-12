import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { compile } from "svelte/compiler";
import { get, writable } from "svelte/store";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "navigator", "Node", "Text", "Comment", "Element", "customElements", "HTMLElement", "HTMLMediaElement", "Event", "KeyboardEvent", "MouseEvent"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
HTMLElement.prototype.showPopover = function () {};
HTMLElement.prototype.animate = () => ({});
Element.prototype.scrollIntoView = function () {};
globalThis.matchMedia = () => ({ matches: true });
const { mount, unmount, flushSync } = await import("svelte");
const settle = async () => { flushSync(); await new Promise(resolve => setImmediate(resolve)); flushSync(); };
const searchDelay = async () => { await settle(); await new Promise(resolve => setTimeout(resolve, 330)); await settle(); };

test("store controls combine filters and reset pagination when either choice changes", async () => {
  const calls = [];
  const pages = [];
  const retries = [];
  const notifications = [];
  const lookups = [];
  globalThis.storeFilterNotifications = notifications;
  const results = Array.from({ length: 80 }, (_, index) => ({ steamAppId: 80 - index, name: `Game ${80 - index}`, availability: "unverified" }));
  const showPage = (page) => ({ results: results.slice((page - 1) * 20, page * 20), offset: (page - 1) * 20, total: results.length, status: "ready", refreshing: false, error: null, nextRemoteOffset: null });
  const catalog = writable({ ...showPage(1), results: [], status: "loading", refreshing: true });
  globalThis.storeFilterFixture = {
    catalog,
    settings: writable({ data: { storeSort: "relevance", storeAvailability: "all" }, status: "ready" }),
    source: writable({ data: { manifest: null, contentRevision: "none", availabilityRevision: "none", warning: null } }),
    query: writable("portal"),
    search: (...args) => { calls.push(args); catalog.set(showPage(1)); },
    page: (page) => { pages.push(page); catalog.set(showPage(page)); },
    retry: () => retries.push(get(catalog).offset),
    releases: (_manifest, id) => {
      lookups.push(id);
      return id === 80 ? [{ entry: { id: "first" } }, { entry: { id: "second" } }] : [];
    },
  };
  const stores = import.meta.resolve("svelte/store");
  const mocks = {
    "src/lib/i18n": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const language = writable("it"); export const t = (value, language, values = []) => value.replace(/\\{(\\d+)\\}/g, (_, index) => String(values[index] ?? ""));`),
    "src/lib/stores/catalog": dataModule("export const catalog = globalThis.storeFilterFixture.catalog; export const runCatalogSearch = (...args) => globalThis.storeFilterFixture.search(...args); export const loadCatalogPage = page => globalThis.storeFilterFixture.page(page); export const cancelCatalogSearch = () => {}; export const retryCatalogSearch = () => globalThis.storeFilterFixture.retry();"),
    "src/lib/stores/library-ui": dataModule("export const storeQuery = globalThis.storeFilterFixture.query;"),
    "src/lib/stores/source": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const source = globalThis.storeFilterFixture.source; export const sourceRefreshError = writable(null); export const refreshSource = async () => {};`),
    "src/lib/stores/settings": dataModule(`import { get } from ${JSON.stringify(stores)}; export const settings = globalThis.storeFilterFixture.settings; export const updateSettings = async patch => { const current = get(settings).data; const updated = { ...current, ...patch }; settings.set({ data: updated, status: "ready" }); return updated; };`),
    "src/lib/stores/navigation": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const activeSection = writable("store"); export const selectedStoreGame = writable(null); export const openStoreGame = () => {};`),
    "src/lib/stores/toast": dataModule("export const showToast = (...args) => globalThis.storeFilterNotifications.push(args);"),
    "src/lib/features/store/source-status": dataModule("export const sourceReleasesFor = (...args) => globalThis.storeFilterFixture.releases(...args);"),
    "src/lib/features/store/StoreGameDetail.svelte": dataModule("export default function () {}"),
  };
  const { load, resolveImports } = createModuleLoader(mocks);
  const card = '<script>let { steamAppId, name, status } = $props();</script><li data-id={steamAppId} data-release={status.entry === null ? "none" : status.entry.id} data-availability={status.availability}>{name}</li>';
  mocks["src/lib/features/store/StoreGameCard.svelte"] = dataModule(await resolveImports(compile(card, { generate: "client" }).js.code, "stub.svelte"));
  const StoreView = (await import(await load("src/lib/features/store/StoreView.svelte"))).default;
  const { titleBarContent } = await import(await load("src/lib/stores/title-bar.ts"));
  const host = dataModule(await resolveImports(compile("<script>let { content } = $props();</script>{@render content.start?.()}", { generate: "client" }).js.code, "stub.svelte"));
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(StoreView, { target });
  await settle();
  const bar = document.createElement("div");
  document.body.append(bar);
  const barInstance = mount((await import(host)).default, { target: bar, props: { content: get(titleBarContent) } });
  const pageButton = label => target.querySelector(`button[aria-label="${label}"]`);
  const loadMore = () => pageButton("Pagina successiva").click();
  const current = () => target.querySelector('nav button[aria-pressed="true"]')?.getAttribute("aria-label");
  const trigger = () => bar.querySelector('button[aria-haspopup="dialog"]');
  const cards = () => [...target.querySelectorAll("li[data-id]")];
  function assertPage(start, end) {
    const ids = results.slice(start, end).map(result => result.steamAppId);
    assert.deepEqual(lookups.splice(0), ids, "only look up releases for the visible page");
    assert.deepEqual(cards().map(card => Number(card.dataset.id)), ids, "render games in catalog order");
  }
  async function choose(group, label) {
    assert.ok(trigger(), "the filter menu must be available before a search returns results");
    if (trigger().getAttribute("aria-expanded") !== "true") { trigger().click(); await settle(); }
    [...bar.querySelectorAll(`[role="radiogroup"][aria-label="${group}"] [role="radio"]`)].find(option => option.textContent.trim() === label).click();
    await searchDelay();
  }
  try {
    await searchDelay();
    assert.deepEqual(calls.at(-1), ["portal", { sort: "relevance", availability: "all" }]);
    assert.equal(current(), "Pagina 1");
    assertPage(0, 20);
    assert.equal(cards()[0].dataset.release, "first");
    assert.equal(cards()[0].dataset.availability, "unverified");
    assert.equal(cards()[1].dataset.release, "none");
    assert.equal(trigger().getAttribute("aria-label"), "Filtri", "default filters show no indicator");
    loadMore(); await settle();
    assertPage(20, 40);
    loadMore(); await settle();
    assert.equal(current(), "Pagina 3");
    assertPage(40, 60);
    loadMore(); await settle();
    assert.equal(current(), "Pagina 4");
    assertPage(60, 80);
    pageButton("Pagina precedente").click(); await settle();
    assert.equal(current(), "Pagina 3");
    assertPage(40, 60);
    assert.deepEqual(pages, [2, 3, 4, 3]);
    await choose("Ordina per", "Alfabetico decrescente (Z-A)");
    assert.deepEqual(calls.at(-1), ["portal", { sort: "name_desc", availability: "all" }]);
    assert.equal(trigger().getAttribute("aria-label"), "Filtri, attivi");
    assert.equal(current(), "Pagina 1", "changing sort must restart at the first page");
    loadMore(); await settle();
    assert.equal(pages.at(-1), 2);
    loadMore(); await settle();
    await choose("Disponibilità", "Solo verified");
    assert.deepEqual(calls.at(-1), ["portal", { sort: "name_desc", availability: "verified" }]);
    loadMore(); await settle();
    assert.equal(current(), "Pagina 2");
    assert.equal(pages.at(-1), 2, "changing availability must restart at the first page");
    await choose("Disponibilità", "Solo disponibili");
    assert.deepEqual(calls.at(-1), ["portal", { sort: "name_desc", availability: "available" }]);
    assert.deepEqual(get(globalThis.storeFilterFixture.settings).data, { storeSort: "name_desc", storeAvailability: "available" });
    globalThis.storeFilterFixture.source.set({ data: { manifest: { verified: [], unverified: [] }, contentRevision: "content-1", availabilityRevision: "avail-1", warning: null } });
    await searchDelay();
    assert.deepEqual(calls.at(-1), ["portal", { sort: "name_desc", availability: "available" }]);
    loadMore(); await settle();
    assert.equal(current(), "Pagina 2");
    catalog.update(state => ({ ...state, error: "Offline" }));
    await settle();
    assert.match(target.querySelector('[role="alert"]')?.textContent ?? "", /Offline/, "a failed refresh must offer retry while retaining cached games");
    assert.equal(cards()[0].dataset.id, String(results[20].steamAppId));
    target.querySelector('[role="alert"] button').click();
    assert.deepEqual(retries, [20]);
    lookups.length = 0;
    catalog.set({ ...showPage(1), results: results.slice(0, 15), total: 15, refreshing: true });
    await settle();
    assertPage(0, 15);
    assert.equal(target.querySelector("nav"), null, "a 15-result search without a remote cursor has no second page");
    assert.equal(target.querySelector('[aria-busy="true"]'), null, "cached games suppress loading skeletons");
    catalog.set({ ...showPage(1), results: [], total: 0, status: "loading", refreshing: true });
    await settle();
    assertPage(0, 0);
    assert.ok(target.querySelector('[role="status"][aria-busy="true"]'), "loading shows skeletons without cached games");
    catalog.update(state => ({ ...state, status: "empty", refreshing: false }));
    await settle();
    assert.equal(target.querySelector('[aria-busy="true"]'), null);
    assert.match(target.textContent, /Nessun gioco corrisponde ai filtri selezionati/);
  } finally { await unmount(barInstance); await unmount(instance); bar.remove(); target.remove(); }
  assert.equal(get(titleBarContent), null, "the filter menu leaves the title bar with the page");
});

test("store keeps pagination on freshness refresh and resets on revision changes", async () => {
  const calls = [];
  const results = Array.from({ length: 80 }, (_, index) => ({ steamAppId: 80 - index, name: `Game ${80 - index}`, availability: "verified" }));
  const showPage = (page) => ({ results: results.slice((page - 1) * 20, page * 20), offset: (page - 1) * 20, total: results.length, status: "ready", refreshing: false, error: null, nextRemoteOffset: null });
  const catalog = writable(showPage(1));
  globalThis.storeRevisionFixture = {
    catalog,
    settings: writable({ data: { storeSort: "relevance", storeAvailability: "all" }, status: "ready" }),
    source: writable({
      data: {
        manifest: { verified: [], unverified: [] },
        contentRevision: "content-1",
        availabilityRevision: "avail-1",
        cachedAt: 100,
        stale: true,
        warning: null,
      },
    }),
    query: writable("portal"),
    search: (...args) => { calls.push(args); catalog.set(showPage(1)); },
    page: (page) => catalog.set(showPage(page)),
    releases: () => [],
  };
  const stores = import.meta.resolve("svelte/store");
  const mocks = {
    "src/lib/i18n": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const language = writable("it"); export const t = (value, language, values = []) => value.replace(/\\{(\\d+)\\}/g, (_, index) => String(values[index] ?? ""));`),
    "src/lib/stores/catalog": dataModule("export const catalog = globalThis.storeRevisionFixture.catalog; export const runCatalogSearch = (...args) => globalThis.storeRevisionFixture.search(...args); export const loadCatalogPage = page => globalThis.storeRevisionFixture.page(page); export const cancelCatalogSearch = () => {}; export const retryCatalogSearch = () => {};"),
    "src/lib/stores/library-ui": dataModule("export const storeQuery = globalThis.storeRevisionFixture.query;"),
    "src/lib/stores/source": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const source = globalThis.storeRevisionFixture.source; export const sourceRefreshError = writable(null); export const refreshSource = async () => {};`),
    "src/lib/stores/settings": dataModule(`export const settings = globalThis.storeRevisionFixture.settings; export const updateSettings = async () => {};`),
    "src/lib/stores/navigation": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const activeSection = writable("store"); export const selectedStoreGame = writable(null); export const openStoreGame = () => {};`),
    "src/lib/stores/toast": dataModule("export const showToast = () => {};"),
    "src/lib/features/store/source-status": dataModule("export const sourceReleasesFor = (...args) => globalThis.storeRevisionFixture.releases(...args);"),
    "src/lib/features/store/StoreGameDetail.svelte": dataModule("export default function () {}"),
  };
  const { load, resolveImports } = createModuleLoader(mocks);
  const card = '<script>let { steamAppId, name } = $props();</script><li data-id={steamAppId}>{name}</li>';
  mocks["src/lib/features/store/StoreGameCard.svelte"] = dataModule(await resolveImports(compile(card, { generate: "client" }).js.code, "stub.svelte"));
  const StoreView = (await import(await load("src/lib/features/store/StoreView.svelte"))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(StoreView, { target });
  const nextPage = () => target.querySelector('button[aria-label="Pagina successiva"]').click();
  const current = () => target.querySelector('nav button[aria-pressed="true"]')?.getAttribute("aria-label");
  try {
    await searchDelay();
    assert.equal(calls.length, 1);
    assert.equal(current(), "Pagina 1");

    nextPage(); await settle();
    nextPage(); await settle();
    assert.equal(current(), "Pagina 3");

    // Freshness-only refresh with a new manifest object must preserve pagination and skip search.
    globalThis.storeRevisionFixture.source.set({
      data: {
        manifest: { verified: [], unverified: [] },
        contentRevision: "content-1",
        availabilityRevision: "avail-1",
        cachedAt: 200,
        stale: false,
        warning: null,
      },
    });
    await searchDelay();
    assert.equal(current(), "Pagina 3", "freshness-only refresh must not reset pagination");
    assert.equal(calls.length, 1, "freshness-only refresh must not re-run catalog search");

    // Content-only change resets pagination and re-runs search.
    globalThis.storeRevisionFixture.source.set({
      data: {
        manifest: { verified: [], unverified: [] },
        contentRevision: "content-2",
        availabilityRevision: "avail-1",
        cachedAt: 201,
        stale: false,
        warning: null,
      },
    });
    await searchDelay();
    assert.equal(current(), "Pagina 1", "content revision change must reset pagination");
    assert.equal(calls.length, 2, "content revision change must re-run catalog search");

    nextPage(); await settle();
    assert.equal(current(), "Pagina 2");

    // Availability change resets pagination and re-runs search.
    globalThis.storeRevisionFixture.source.set({
      data: {
        manifest: { verified: [], unverified: [] },
        contentRevision: "content-3",
        availabilityRevision: "avail-2",
        cachedAt: 202,
        stale: false,
        warning: null,
      },
    });
    await searchDelay();
    assert.equal(current(), "Pagina 1", "availability revision change must reset pagination");
    assert.equal(calls.length, 3, "availability revision change must re-run catalog search");
  } finally { await unmount(instance); target.remove(); }
});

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
  let retries = 0;
  const notifications = [];
  globalThis.storeFilterNotifications = notifications;
  const results = Array.from({ length: 80 }, (_, index) => ({ steamAppId: index + 1, name: `Game ${index + 1}`, availability: "verified" }));
  const showPage = (page) => {
    const offset = (page - 1) * 20;
    return { results: results.slice(offset, offset + 20), offset, total: results.length, status: "ready", refreshing: false, error: null, nextRemoteOffset: null };
  };
  const catalog = writable(showPage(1));
  globalThis.storeFilterFixture = {
    catalog,
    settings: writable({ data: { storeSort: "relevance", storeAvailability: "all" }, status: "ready" }),
    source: writable({ data: { manifest: null, contentRevision: "none", availabilityRevision: "none", warning: null } }),
    query: writable("portal"),
    search: (...args) => { calls.push(args); catalog.set(showPage(1)); },
    page: (page) => { pages.push(page); catalog.set(showPage(page)); },
    retry: () => { retries++; },
  };
  const stores = import.meta.resolve("svelte/store");
  const { load, resolveImports } = createModuleLoader({
    "src/lib/i18n": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const language = writable("it"); export const t = (value, language, values = []) => value.replace(/\\{(\\d+)\\}/g, (_, index) => String(values[index] ?? ""));`),
    "src/lib/stores/catalog": dataModule(`
      export const catalog = globalThis.storeFilterFixture.catalog;
      export const runCatalogSearch = (...args) => globalThis.storeFilterFixture.search(...args);
      export const loadCatalogPage = page => globalThis.storeFilterFixture.page(page);
      export const cancelCatalogSearch = () => {};
      export const retryCatalogSearch = () => globalThis.storeFilterFixture.retry();
    `),
    "src/lib/stores/library-ui": dataModule("export const storeQuery = globalThis.storeFilterFixture.query;"),
    "src/lib/stores/source": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const source = globalThis.storeFilterFixture.source; export const sourceRefreshError = writable(null); export const refreshSource = async () => {};`),
    "src/lib/stores/settings": dataModule(`import { get } from ${JSON.stringify(stores)}; export const settings = globalThis.storeFilterFixture.settings; export const updateSettings = async patch => { const current = get(settings).data; const updated = { ...current, ...patch }; settings.set({ data: updated, status: "ready" }); return updated; };`),
    "src/lib/stores/navigation": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const activeSection = writable("store"); export const selectedStoreGame = writable(null); export const openStoreGame = () => {};`),
    "src/lib/stores/toast": dataModule("export const showToast = (...args) => globalThis.storeFilterNotifications.push(args);"),
    "src/lib/features/store/StoreGameCard.svelte": dataModule("export default function () {}"),
    "src/lib/features/store/StoreGameDetail.svelte": dataModule("export default function () {}"),
  });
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
    assert.equal(trigger().getAttribute("aria-label"), "Filtri", "default filters show no indicator");
    loadMore(); await settle();
    loadMore(); await settle();
    assert.equal(current(), "Pagina 3");
    loadMore(); await settle();
    assert.equal(current(), "Pagina 4");
    pageButton("Pagina precedente").click(); await settle();
    assert.equal(current(), "Pagina 3");
    assert.deepEqual(pages, [2, 3, 4, 3]);
    await choose("Ordina per", "Alfabetico decrescente (Z-A)");
    assert.deepEqual(calls.at(-1), ["portal", { sort: "name_desc", availability: "all" }]);
    assert.equal(trigger().getAttribute("aria-label"), "Filtri, attivi");
    assert.equal(current(), "Pagina 1", "changing sort must restart at the first page");
    loadMore(); await settle();
    assert.equal(pages.at(-1), 2);
    loadMore(); await settle();
    await choose("Disponibilità", "Solo verificati");
    assert.deepEqual(calls.at(-1), ["portal", { sort: "name_desc", availability: "verified" }]);
    loadMore(); await settle();
    assert.equal(current(), "Pagina 2");
    assert.equal(pages.at(-1), 2, "changing availability must restart at the first page");
    await choose("Disponibilità", "Solo disponibili");
    assert.deepEqual(calls.at(-1), ["portal", { sort: "name_desc", availability: "available" }]);
    assert.deepEqual(get(globalThis.storeFilterFixture.settings).data, { storeSort: "name_desc", storeAvailability: "available" });
    const before = calls.length;
    globalThis.storeFilterFixture.source.set({ data: { manifest: { verified: [], unverified: [] }, contentRevision: "content-1", availabilityRevision: "avail-1", warning: null } });
    await searchDelay();
    assert.deepEqual(calls.slice(before), [["portal", { sort: "name_desc", availability: "available" }]]);
    catalog.update(state => ({ ...state, error: "Offline" }));
    await settle();
    assert.equal(target.querySelector('[role="alert"]'), null, "cached results do not get an inline error");
    catalog.update(state => ({ ...state, status: "error", results: [] }));
    await settle();
    const retry = [...target.querySelectorAll("button")].find(button => button.textContent.trim() === "Riprova");
    assert.ok(retry);
    retry.click();
    assert.equal(retries, 1);
    catalog.set({ ...showPage(1), results: results.slice(0, 15), total: 15 });
    await settle();
    assert.equal(target.querySelector("nav"), null, "a 15-result search must not offer another page");
  } finally { await unmount(barInstance); await unmount(instance); bar.remove(); target.remove(); }
  assert.equal(get(titleBarContent), null, "the filter menu leaves the title bar with the page");
});

test("Steam picker retries an invalidated response without claiming the query is empty", async () => {
  const calls = [];
  let freshCalls = 0;
  globalThis.steamPickerFixture = {
    cached: () => null,
    search: (query) => { calls.push(["search", query]); return Promise.resolve(null); },
    refresh: (query) => {
      calls.push(["refresh", query]);
      return Promise.resolve(++freshCalls < 3 ? null : { games: [{ steamAppId: 400, name: "Portal" }] });
    },
  };
  const stores = import.meta.resolve("svelte/store");
  const { load } = createModuleLoader({
    "src/lib/i18n": dataModule(`import { writable } from ${JSON.stringify(stores)}; export const language = writable("it"); export const t = value => value;`),
    "src/lib/services/catalog.ts": dataModule(`
      export const cachedCatalogSearch = query => globalThis.steamPickerFixture.cached(query);
      export const searchCatalog = query => globalThis.steamPickerFixture.search(query);
      export const refreshCatalogCached = query => globalThis.steamPickerFixture.refresh(query);
    `),
  });
  const Search = (await import(await load("src/lib/features/library/SteamGameSearch.svelte"))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const component = mount(Search, { target, props: { id: "picker", value: "portal", onSelect: () => true } });
  try {
    await searchDelay();
    assert.deepEqual(calls, [["search", "portal"], ["refresh", "portal"], ["search", "portal"], ["refresh", "portal"]]);
    assert.doesNotMatch(target.textContent, /Nessun risultato/);
    const retry = Array.from(target.querySelectorAll("button")).find((button) => button.textContent.trim() === "Riprova");
    assert.ok(retry, "a twice-invalidated request offers a retry");
    retry.click();
    await searchDelay();
    assert.match(target.textContent, /Portal/);
    assert.doesNotMatch(target.textContent, /Nessun risultato/);
  } finally {
    await unmount(component);
    target.remove();
    delete globalThis.steamPickerFixture;
  }
});

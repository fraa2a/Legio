import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "navigator", "HTMLElement", "HTMLDialogElement", "HTMLMediaElement", "HTMLInputElement", "Element", "customElements", "Node", "Text", "Comment", "Event", "MouseEvent", "CustomEvent", "MutationObserver", "getComputedStyle"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
globalThis.requestAnimationFrame = (callback) => setTimeout(callback, 0);
globalThis.cancelAnimationFrame = clearTimeout;
HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
HTMLDialogElement.prototype.close = function () { this.removeAttribute("open"); };
// jsdom has no Web Animations API; Svelte applies zero-duration outros through animate().
HTMLElement.prototype.animate = () => ({ set onfinish(callback) { callback(); }, cancel() {} });
const { mount, unmount, flushSync } = await import("svelte");
const { get, writable } = await import("svelte/store");
const storeImport = `import { writable } from "${import.meta.resolve("svelte/store")}";`;
const mocks = {
  "src/lib/i18n": dataModule(storeImport + 'export const language = writable("it"); export const t = (value, _language, args = []) => value.replace(/\\{(\\d+)\\}/g, (_, index) => args[index]);'),
  "src/lib/utils/motion": dataModule("export const reducedMotion = true; export const popoverDuration = 0; export const popoverEasing = 'linear'; export const fadeDuration = 0; export const pageTransitionDuration = 0;"),
};
const { load } = createModuleLoader(mocks);
const notices = await import(await load("src/lib/stores/toast.ts"));
const history = await import(await load("src/lib/stores/notifications.ts"));
const settle = async () => {
  for (let index = 0; index < 6; index++) { await new Promise(resolve => setImmediate(resolve)); flushSync(); }
};
const clearNotices = () => { for (const notice of get(notices.toast)) notices.dismissToast(notice.id); };

test("notifications deduplicate messages, preserve different tones, dismiss individually and expire after five seconds", async () => {
  const scheduled = [];
  const original = globalThis.setTimeout;
  globalThis.setTimeout = (callback, delay) => { scheduled.push({ callback, delay }); return original(() => {}, 0); };
  try {
    notices.showToast("Saved", "success");
    notices.showToast("Saved", "success");
    notices.showToast("Icon could not be read", "error");
    notices.showToast("Information");
    assert.deepEqual(get(notices.toast).map(notice => notice.tone), ["success", "error", "info"]);
    assert.equal(scheduled.length, 3);
    assert.ok(scheduled.every(timer => timer.delay === 5000));
    notices.dismissToast(get(notices.toast)[1].id);
    assert.equal(get(notices.toast).length, 2);
    for (const timer of scheduled) timer.callback();
    assert.equal(get(notices.toast).length, 0);
  } finally { globalThis.setTimeout = original; clearNotices(); }
});

test("an imported game with an icon warning closes the add dialog and reports successful addition", async () => {
  const game = { id: "manual", name: "My game", steamAppId: 400, executablePath: "/games/game.exe", steamInstallPath: null };
  const games = writable({ data: [] });
  const scan = writable({ status: "ready", selectedPath: "/games/game.exe", directory: "/games", gameName: "My game", candidates: [], error: null });
  globalThis.feedbackImport = { games, scan };
  mocks["src/lib/stores/games"] = dataModule("export const games = globalThis.feedbackImport.games; export const addGame = async () => {};");
  mocks["src/lib/stores/manual-import"] = dataModule(`
    export const manualImport = globalThis.feedbackImport.scan;
    export const resetManualImport = () => {};
    export const setScanGameName = gameName => manualImport.update(state => ({...state, gameName}));
    export const importScannedGame = () => globalThis.feedbackImport.add();
    export const browseGameDirectory = async () => {};
    export const chooseCandidate = () => {};
    export const pickExecutable = async () => {};
    export const rescanCurrentDirectory = async () => {};
  `);
  mocks["src/lib/services/manual-import"] = dataModule("export const previewManualGameSteamAppId = async () => ({ status: 'not_found', steamAppId: null, name: null });");
  mocks["src/lib/services/catalog"] = dataModule("export const cachedCatalogSearch = async () => ({games:[]}); export const refreshCatalogCached = async () => {}; export const searchCatalog = async () => ({games:[]});");
  mocks["src/lib/stores/steam-details"] = dataModule(storeImport + 'export const steamDetails = writable({}); export const ensureSteamDetails = () => {};');
  mocks["src/lib/features/library/SteamArtwork.svelte"] = dataModule("export default () => {};");
  let imports = 0;
  let closed = 0;
  globalThis.feedbackImport.add = async () => {
    imports++;
    games.set({ data: [game] });
    return { game, linkingError: null, shortcutWarning: "Could not extract shortcut icon: invalid icon definition" };
  };
  const component = (await import(await load("src/lib/features/library/AddGameDialog.svelte"))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(component, { target, props: { onClose: () => closed++, prefill: { steamAppId: 400, name: "My game", suggestedName: "My game" } } });
  try {
    await settle();
    const add = [...target.querySelectorAll("button")].find(button => button.textContent.includes("Aggiungi alla libreria"));
    assert.equal(add.disabled, false);
    add.click();
    await settle();
    assert.equal(imports, 1);
    assert.equal(closed, 1);
    assert.ok(get(notices.toast).some(notice => notice.tone === "success"));
    assert.ok(get(notices.toast).some(notice => notice.message.includes("shortcut icon")));
    assert.ok(!target.textContent.includes("Could not extract shortcut icon"));
  } finally { await unmount(instance); target.remove(); clearNotices(); delete globalThis.feedbackImport; }
});

test("notifications remain dismissible while a modal is open and return outside after it closes", async () => {
  const popovers = new WeakSet();
  const originalCss = globalThis.CSS;
  globalThis.CSS = { supports: () => true };
  const query = document.querySelectorAll.bind(document);
  const matches = Element.prototype.matches;
  document.querySelectorAll = (selector) => query(selector === "dialog:modal" ? "dialog[open]" : selector);
  Element.prototype.matches = function (selector) {
    if (selector === ":popover-open") return popovers.has(this) && this.isConnected;
    return matches.call(this, selector === ":modal" ? "dialog[open]" : selector);
  };
  HTMLElement.prototype.showPopover = function () {
    assert.ok(this.isConnected, "showPopover requires a connected element");
    popovers.add(this);
  };
  HTMLElement.prototype.hidePopover = function () { popovers.delete(this); };
  const dialog = document.createElement("dialog");
  dialog.setAttribute("open", "");
  const target = document.createElement("div");
  document.body.append(dialog, target);
  const component = (await import(await load("src/lib/components/ui/ToastNotice.svelte"))).default;
  const instance = mount(component, { target });
  try {
    notices.showToast("Launch warning", "error");
    await settle();
    const notice = document.querySelector(".legio-toast");
    assert.equal(notice.parentNode, dialog);
    assert.ok(popovers.has(notice));
    notice.querySelector('button[aria-label="Chiudi notifica"]').click();
    await settle();
    assert.equal(get(notices.toast).length, 0);
    notices.showToast("Saved", "success");
    dialog.removeAttribute("open");
    await settle();
    assert.equal(notice.parentNode, target);
    assert.ok(popovers.has(notice));
    notice.querySelector("button").click();
    await settle();
    assert.equal(get(notices.toast).length, 0);

    dialog.setAttribute("open", "");
    await settle();
    assert.equal(notice.parentNode, dialog);
    dialog.remove();
    flushSync(() => notices.showToast("Saved during dialog removal", "success"));
    assert.equal(notice.parentNode, target);
    assert.ok(popovers.has(notice));
  } finally {
    await unmount(instance);
    clearNotices();
    dialog.remove(); target.remove();
    document.querySelectorAll = query;
    Element.prototype.matches = matches;
    delete HTMLElement.prototype.showPopover;
    delete HTMLElement.prototype.hidePopover;
    globalThis.CSS = originalCss;
  }
});

test("each retry belongs to one history entry", async () => {
  const calls = [];
  const first = notices.showToast("Download failed", "error", { detail: "Offline", onRetry: () => calls.push(1) });
  const second = notices.showToast("Download failed", "error", { detail: "Offline", onRetry: () => calls.push(2) });
  try {
    assert.notEqual(first, second);
    assert.equal(history.retryNotification(first), true);
    assert.deepEqual(get(notices.toast).map(notice => notice.entryId), [second]);
    assert.equal(history.retryNotification(first), false);
    get(notices.toast)[0].onRetry();
    assert.deepEqual(calls, [1, 2]);
    assert.equal(get(notices.toast).length, 0);
    assert.equal(get(history.notifications).filter(entry => entry.id === first || entry.id === second).length, 2);
  } finally { clearNotices(); }
});

test("a persisted failed download exposes copyable details without a toast", async () => {
  const copied = [];
  globalThis.feedbackClipboard = (text) => copied.push(text);
  const { load } = createModuleLoader({
    ...mocks,
    "src/lib/features/downloads/DownloadCover.svelte": dataModule("export default () => {};"),
    "src/lib/services/clipboard": dataModule("export const copyToClipboard = (text) => globalThis.feedbackClipboard(text);"),
  });
  const { notifications } = await import(await load("src/lib/stores/notifications.ts"));
  const { default: DownloadList } = await import(await load("src/lib/features/downloads/DownloadList.svelte"));
  const target = document.createElement("div");
  document.body.append(target);
  const noop = () => {};
  const instance = mount(DownloadList, { target, props: {
    jobs: [{ id: "failed", name: "Game", status: "failed", error: "Mirror unavailable", releaseVersion: "1", sizeBytes: 0, downloadedBytes: 0, actions: {} }],
    onPause: noop, onResume: noop, onRetry: noop, onCancel: noop, onRemove: noop,
  } });
  try {
    await settle();
    assert.deepEqual(get(notifications), []);
    assert.doesNotMatch(target.textContent, /Mirror unavailable/);
    [...target.querySelectorAll("button")].find((button) => button.textContent.trim() === "Dettagli").click();
    await settle();
    assert.equal(target.querySelector("dialog[open] pre").textContent, "Mirror unavailable");
    target.querySelector('button[aria-label="Copia l\'errore"]').click();
    await settle();
    assert.deepEqual(copied, ["Mirror unavailable"]);
  } finally { await unmount(instance); target.remove(); delete globalThis.feedbackClipboard; }
});

test("a partial cleanup reloads the list and reports the count and the failure", async () => {
  let jobs = ["a", "b"].map((id) => ({ id, name: id, status: "installed", error: null, releaseVersion: "1", sizeBytes: 0, downloadedBytes: 0, updatedAt: 0, actions: {} }));
  globalThis.feedbackCleanup = async (command) => {
    if (command !== "remove_finished_downloads") return { jobs, hasUnfinishedWork: false };
    jobs = jobs.filter((job) => job.id !== "a");
    return { removed: ["a"], error: "File is locked" };
  };
  const stub = dataModule("export default () => {};");
  const feature = "src/lib/features/downloads/";
  const { load } = createModuleLoader({
    ...mocks,
    "@tauri-apps/api/core": dataModule("export const invoke = (command) => globalThis.feedbackCleanup(command);"),
    ...Object.fromEntries(["ActiveDownloadCard", "DownloadCover", "QueueShutdownPanel", "SystemInfoPanel", "CancelDownloadDialog"].map((name) => [`${feature}${name}.svelte`, stub])),
    "src/lib/stores/games": dataModule(storeImport + "export const games = writable({ data: [] }); games.reload = async () => {};"),
    "src/lib/stores/game-updates": dataModule("export const gameUpdates = { load: async () => {}, reload: async () => {} };"),
    "src/lib/stores/launch": dataModule(storeImport + "export const launchStateByGame = writable(new Map()); export const pendingGameId = writable(null); export const playGame = null;"),
    "src/lib/stores/navigation": dataModule("export const selectSection = null;"),
    "src/lib/services/window": dataModule("export const onWindowActivity = () => () => {};"),
  });
  const toasts = await import(await load("src/lib/stores/toast.ts"));
  const { downloads } = await import(await load("src/lib/stores/downloads.ts"));
  await downloads.load();
  const { default: DownloadsView } = await import(await load(`${feature}DownloadsView.svelte`));
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(DownloadsView, { target });
  try {
    await settle();
    [...target.querySelectorAll("button")].find((button) => button.textContent.includes("Rimuovi completati")).click();
    await settle();
    assert.deepEqual(get(downloads).data.map((job) => job.id), ["b"]);
    assert.deepEqual(get(toasts.toast).map((notice) => [notice.message, notice.detail]), [
      ["Download completati rimossi: 1.", undefined],
      ["Non è stato possibile rimuovere tutti i download completati.", "File is locked"],
    ]);
  } finally {
    for (const notice of get(toasts.toast)) toasts.dismissToast(notice.id);
    await unmount(instance); target.remove(); delete globalThis.feedbackCleanup;
  }
});

test("closing the artwork panel invalidates its retry", async () => {
  const acquisitions = [];
  globalThis.feedbackArtwork = acquisitions;
  const { load } = createModuleLoader({
    ...mocks,
    "src/lib/services/game-artwork": dataModule(storeImport + `
      export const gameArtworkRevision = writable({});
      export const acquireGameArtwork = (id, kind) => {
        globalThis.feedbackArtwork.push([id, kind]);
        return { ready: kind === "icon" ? Promise.reject(Error("Artwork unavailable")) : Promise.resolve(null), release() {} };
      };
      export const resetGameBanner = null, resetGameIcon = null, setGameBanner = null, setGameIcon = null;
    `),
    "src/lib/services/dialog": dataModule("export const pickGameArtworkFile = null;"),
    "src/lib/services/steam-details": dataModule("export const refreshSteamImages = null;"),
    "src/lib/stores/steam-details": dataModule("export const loadSteamDetails = null;"),
    "src/lib/features/library/SteamGridDbPicker.svelte": dataModule("export default () => {};"),
  });
  const { notifications, retryNotification } = await import(await load("src/lib/stores/notifications.ts"));
  const { default: GameArtworkPanel } = await import(await load("src/lib/features/library/GameArtworkPanel.svelte"));
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(GameArtworkPanel, { target, props: { game: { id: "game", name: "Game", steamAppId: null } } });
  await settle();
  const [failure] = get(notifications);
  await unmount(instance);
  try {
    assert.equal(failure.message, "Artwork unavailable");
    assert.equal(retryNotification(failure.id), false);
    assert.deepEqual(acquisitions, [["game", "icon"], ["game", "banner"]]);
  } finally { target.remove(); delete globalThis.feedbackArtwork; }
});

test("icon button titles appear as a tooltip after a delay and hide on leave or Escape", async () => {
  const shown = [];
  HTMLElement.prototype.showPopover = function () { shown.push(this); };
  const { createRawSnippet } = await import("svelte");
  const IconButton = (await import(await load("src/lib/components/ui/IconButton.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(IconButton, { target, props: { label: "Reload", title: "Reload store", onClick() {}, children: createRawSnippet(() => ({ render: () => "<i>x</i>" })) } });
  try {
    await settle();
    const button = target.querySelector("button");
    assert.equal(button.getAttribute("title"), null, "the native title is replaced");
    assert.equal(button.getAttribute("aria-label"), "Reload");
    const anchor = button.parentElement;
    anchor.dispatchEvent(new window.Event("pointerenter"));
    await new Promise(resolve => setTimeout(resolve, 100)); await settle();
    assert.equal(target.querySelector("[popover]"), null, "nothing shows before the delay");
    await new Promise(resolve => setTimeout(resolve, 450)); await settle();
    assert.equal(target.querySelector("[popover]").textContent, "Reload store");
    assert.equal(shown.length, 1);
    anchor.dispatchEvent(new window.Event("pointerleave"));
    await settle();
    assert.equal(target.querySelector("[popover]"), null);
    button.dispatchEvent(new window.Event("focusin", { bubbles: true }));
    await new Promise(resolve => setTimeout(resolve, 20)); await settle();
    assert.ok(target.querySelector("[popover]"), "keyboard focus shows it immediately");
    window.dispatchEvent(new window.KeyboardEvent("keydown", { key: "Escape" }));
    await settle();
    assert.equal(target.querySelector("[popover]"), null);
  } finally { await unmount(instance); target.remove(); }
});

test("top bar search ranks games and pages, moves with the arrows and runs the chosen entry", async () => {
  const calls = [];
  globalThis.paletteFixture = { calls, games: writable({ data: [{ id: "g1", name: "Hollow Knight" }, { id: "g2", name: "Portal 2" }] }), query: writable("") };
  const { load: loadPalette } = createModuleLoader({
    ...mocks,
    "src/lib/stores/games": dataModule("export const games = globalThis.paletteFixture.games;"),
    "src/lib/stores/app-info": dataModule(storeImport + 'export const appInfo = writable({ data: { platform: "linux" } });'),
    "src/lib/stores/library-ui": dataModule("export const addGameDialogOpen = { set: value => globalThis.paletteFixture.calls.push(['add-dialog', value]) }; export const storeQuery = globalThis.paletteFixture.query;"),
    "src/lib/stores/navigation": dataModule(`export const sections = ["home", "library", "store", "downloads"]; export const sectionLabels = { home: "Home", library: "Libreria", store: "Store", downloads: "Download" };
      export const selectSection = section => globalThis.paletteFixture.calls.push(["section", section]);
      export const openGame = id => globalThis.paletteFixture.calls.push(["game", id]);
      export const openSettings = id => globalThis.paletteFixture.calls.push(["settings", id]);
      export const openPlaytimeRecap = () => globalThis.paletteFixture.calls.push(["recap"]);`),
  });
  const PaletteSearch = (await import(await loadPalette("src/lib/features/palette/PaletteSearch.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(PaletteSearch, { target, props: { id: "title-bar-search" } });
  const field = () => document.querySelector('input[role="combobox"]');
  const press = (key) => field().dispatchEvent(new window.KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
  const type = (value) => { field().value = value; field().dispatchEvent(new window.Event("input", { bubbles: true })); };
  const labels = () => [...document.querySelectorAll('[role="option"]')].map(option => option.querySelector("span.truncate").textContent);
  try {
    await settle();
    assert.equal(field().getAttribute("aria-expanded"), "false");
    assert.equal(document.querySelector('[role="listbox"]'), null, "the list stays closed until the field is used");
    field().focus(); await settle();
    assert.equal(field().getAttribute("aria-expanded"), "true");
    assert.deepEqual(labels().slice(0, 4), ["Home", "Libreria", "Store", "Download"]);
    type("kni"); await settle();
    assert.deepEqual(labels(), ["Hollow Knight", "Cerca nello Store: kni"]);
    press("ArrowDown"); await settle();
    assert.equal(document.querySelector('[aria-selected="true"]').textContent.includes("Cerca nello Store"), true);
    press("Enter"); await settle();
    assert.deepEqual(calls, [["section", "store"]]);
    assert.equal(get(globalThis.paletteFixture.query), "kni");
    assert.equal(document.querySelector('[role="listbox"]'), null, "choosing an entry closes the list");
    assert.equal(field().value, "", "and clears the query");
    calls.length = 0;
    type("aspetto"); await settle();
    press("Enter"); await settle();
    assert.deepEqual(calls, [["settings", "appearance"]]);
    type("zzzz"); await settle();
    assert.deepEqual(labels(), ["Cerca nello Store: zzzz"]);
    press("Escape"); await settle();
    assert.equal(document.querySelector('[role="listbox"]'), null, "Escape closes the list");
    assert.equal(field().getAttribute("aria-expanded"), "false");
    press("ArrowDown"); await settle();
    assert.deepEqual(labels(), ["Cerca nello Store: zzzz"], "an arrow key opens it again");
  } finally { await unmount(instance); target.remove(); delete globalThis.paletteFixture; }
});

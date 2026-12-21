import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { compile } from "svelte/compiler";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "navigator", "HTMLElement", "HTMLInputElement", "HTMLTextAreaElement", "Element", "customElements", "Node", "Text", "Comment", "Event", "KeyboardEvent", "MouseEvent", "FocusEvent", "MutationObserver", "HTMLMediaElement"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
// jsdom has no popover API and keeps a closed [popover] hidden, where nothing can take focus.
HTMLElement.prototype.showPopover = function () { this.style.display = "block"; };
globalThis.matchMedia = () => ({ matches: true });
const { mount, unmount, flushSync } = await import("svelte");
const { get, writable } = await import("svelte/store");
const settle = async () => { for (let i = 0; i < 6; i++) { await new Promise(resolve => setImmediate(resolve)); flushSync(); } };

const storeImport = `import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))};`;
const i18n = dataModule(`${storeImport} export const language = writable("it"); export const t = (value, _language, values = []) => value.replace(/\\{(\\d+)\\}/g, (_, index) => String(values[Number(index)] ?? ""));`);
const stub = async source => dataModule(await createModuleLoader({}).resolveImports(compile(source, { generate: "client" }).js.code, "stub.svelte"));
// Mocked modules are evaluated once per source, so each fixture lives under its own global for the whole run.
const fromGlobal = (fixture, names) => dataModule(names.map(name => `export const ${name} = globalThis.${fixture}.${name};`).join("\n"));
const button = (target, label) => [...target.querySelectorAll("button")].find(item => item.getAttribute("aria-label") === label || item.textContent.trim() === label);
const key = (target, name) => target.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));

const modelLoader = createModuleLoader({ "src/lib/i18n": i18n });
const { titleBarPath } = await import(await modelLoader.load("src/lib/components/layout/title-bar-model.ts"));

const names = { a: "Alpha", b: "Beta" };
const path = (location) => titleBarPath(
  { section: "home", gameId: null, storeGame: null, modGame: null, recapOpen: false, ...location },
  id => names[id] ?? null,
  section => `[${section}]`,
  "Recap",
);

test("the path ignores selections of other sections and unknown games", () => {
  // A game page stays selected while another section is shown.
  assert.deepEqual(path({ section: "downloads", gameId: "a" }), { back: null, current: "[downloads]" });
  assert.deepEqual(path({ section: "library", gameId: "gone" }), { back: null, current: "[library]" });
  assert.deepEqual(path({ section: "mods", modGame: { gameId: "gone", returnTo: "game" } }), { back: "[library]", current: "[mods]" });
});

// Modules with the same source share one instance, so every test starts from empty stores.
async function notificationStores(load = createModuleLoader({}).load) {
  const notifications = await import(await load("src/lib/stores/notifications.ts"));
  const toast = await import(await load("src/lib/stores/toast.ts"));
  notifications.clearNotifications();
  for (const notice of get(toast.toast)) toast.dismissToast(notice.id);
  return { notifications, toast };
}

test("the history keeps the newest hundred entries and counts errors apart", async () => {
  const { notifications: history } = await notificationStores();
  for (let index = 0; index < 105; index++) history.recordNotification(`info ${index}`, "info", undefined, index);
  history.recordNotification("broken", "error");
  history.recordNotification("careful", "warning");
  const entries = get(history.notifications);
  assert.equal(entries.length, history.notificationLimit);
  assert.deepEqual(entries.slice(0, 3).map(entry => entry.message), ["careful", "broken", "info 104"]);
  assert.equal(entries.at(-1).message, "info 7");
  assert.deepEqual(get(history.unreadNotifications), { attention: 2, other: 98 });
  history.markNotificationsRead();
  assert.deepEqual(get(history.unreadNotifications), { attention: 0, other: 0 });
  history.recordNotification("later", "success");
  assert.deepEqual(get(history.unreadNotifications), { attention: 0, other: 1 });
  history.clearNotifications();
  assert.deepEqual(get(history.notifications), []);
  assert.deepEqual(get(history.unreadNotifications), { attention: 0, other: 0 });
});

test("a retry runs once and stops once it no longer applies", async () => {
  const { notifications: history } = await notificationStores();
  let runs = 0;
  const first = history.recordNotification("failed", "error", { run: () => runs++ });
  assert.equal(history.retryNotification(first), true);
  assert.equal(history.retryNotification(first), false);
  assert.equal(runs, 1);
  const second = history.recordNotification("failed again", "error", { run: () => runs++ });
  history.dropNotificationRetry(second);
  assert.equal(get(history.notifications)[0].retry, null);
  assert.equal(history.retryNotification(second), false);
  const evicted = history.recordNotification("old", "error", { run: () => runs++ });
  for (let index = 0; index < history.notificationLimit; index++) history.recordNotification("new", "info");
  assert.equal(history.retryNotification(evicted), false);
  assert.equal(runs, 1);
});

test("toasts are recorded once and share their retry with the history", async () => {
  const { notifications: history, toast } = await notificationStores();
  let runs = 0;
  toast.showToast("Saved", "success", { persistent: true });
  toast.showToast("Saved", "success", { persistent: true });
  toast.showToast("Offline", "error", { onRetry: () => runs++, persistent: true });
  assert.deepEqual(get(history.notifications).map(entry => [entry.message, entry.tone]), [["Offline", "error"], ["Saved", "success"]]);
  get(toast.toast).at(-1).onRetry();
  assert.equal(runs, 1);
  assert.equal(get(history.notifications)[0].retry, null, "the history cannot retry what the toast already retried");
});

test("background download and update outcomes show a toast and enter history", async () => {
  const downloads = writable({ status: "idle", data: [], error: null });
  const updateState = writable({ version: null });
  const retried = [];
  globalThis.notificationEvents = { downloadSnapshot: downloads, updateState, retryJob: async id => { retried.push(id); } };
  const { load } = createModuleLoader({
    "src/lib/i18n": i18n,
    "src/lib/stores/downloads": fromGlobal("notificationEvents", ["downloadSnapshot", "retryJob"]),
    "src/lib/stores/app-updater": fromGlobal("notificationEvents", ["updateState"]),
  });
  const { notifications: history, toast } = await notificationStores(load);
  const { startNotificationEvents } = await import(await load("src/lib/stores/notification-events.ts"));
  const stop = startNotificationEvents();
  try {
    const job = (id, status, error = null) => ({ id, name: id.toUpperCase(), status, error });
    downloads.set({ status: "ready", data: [job("a", "downloading"), job("b", "installed"), job("c", "failed", "old")], error: null });
    assert.deepEqual(get(history.notifications), [], "outcomes from before the session are not replayed");
    downloads.set({ status: "ready", data: [job("a", "failed", "disk full"), job("b", "installed"), job("c", "failed", "old")], error: null });
    const failure = get(history.notifications)[0];
    assert.deepEqual([failure.message, failure.tone, failure.detail], ["Download di A non riuscito.", "error", "disk full"]);
    assert.equal(get(toast.toast).at(-1).detail, "disk full");
    downloads.set({ status: "ready", data: [job("a", "queued"), job("b", "installed")], error: null });
    history.retryNotification(failure.id);
    assert.deepEqual(retried, [], "a download retried elsewhere cannot be retried from history");
    downloads.set({ status: "ready", data: [job("a", "installed"), job("b", "installed")], error: null });
    assert.equal(get(history.notifications)[0].message, "A installato.");

    // The warning may arrive after the job is already installed.
    const publish = (error) => downloads.set({ status: "ready", data: [job("a", "installed", error), job("d", "installed", "no shortcut")], error: null });
    publish("no shortcut");
    publish("no shortcut");
    publish("no shortcut\nno sync");
    assert.deepEqual(get(history.notifications).slice(0, 2).map(entry => [entry.message, entry.tone, entry.detail]), [
      ["D installato con un avviso.", "warning", "no shortcut"],
      ["A installato con un avviso.", "warning", "no shortcut\nno sync"],
    ]);
    assert.ok(!get(history.notifications).some(entry => entry.message === "A installato."), "the warning replaces the success");
    assert.deepEqual(get(toast.toast).filter(notice => notice.message.startsWith("A installato")).map(notice => [notice.tone, notice.detail]), [["warning", "no shortcut\nno sync"]]);
    assert.ok(get(toast.toast).every(notice => notice.tone !== "warning" || notice.onRetry === undefined));

    updateState.set({ version: "2.0.0" });
    updateState.set({ version: "2.0.0" });
    const messages = get(history.notifications).map(entry => entry.message);
    assert.deepEqual(messages.slice(0, 2), ["Legio 2.0.0 disponibile.", "D installato con un avviso."]);
    assert.equal(get(toast.toast).at(-1).message, "Legio 2.0.0 disponibile.");
  } finally {
    stop();
    for (const notice of get(toast.toast)) toast.dismissToast(notice.id);
  }
});

const fixture = {
  appInfo: writable({ data: { desktopEnvironment: null, platform: "linux" } }),
  games: writable({ data: [{ id: "g1", name: "A very long game name" }] }),
  settings: writable({ status: "ready", data: { onboardingCompleted: true } }),
  updateSettings: async () => {},
  addGameDialogOpen: writable(false),
  libraryPortrait: writable(false),
  libraryQuery: writable(""),
  storeQuery: writable(""),
  catalog: writable({ status: "ready" }),
  runCatalogSearch: async () => {},
  refreshSource: async () => {},
  sourceBusy: writable(false),
  activeDownloads: writable([]),
};
globalThis.titleBarFixture = fixture;

async function titleBar() {
  fixture.libraryQuery.set("");
  fixture.activeDownloads.set([]);
  const { load } = createModuleLoader({
    "src/lib/i18n": i18n,
    "src/lib/components/ui/Icon.svelte": await stub("<span></span>"),
    "src/lib/utils/motion": dataModule("export const reducedMotion = true, fadeDuration = 0, pageTransitionDuration = 0, popoverDuration = 0, popoverEasing = 'linear';"),
    "src/lib/services/window": dataModule("export const closeWindow = async () => {}, isWindowMaximized = async () => false, minimizeWindow = async () => {}, onWindowActivity = () => () => {}, onWindowResized = async () => () => {}, toggleMaximizeWindow = async () => {};"),
    "src/lib/stores/app-info": fromGlobal("titleBarFixture", ["appInfo"]),
    "src/lib/stores/games": fromGlobal("titleBarFixture", ["games"]),
    "src/lib/stores/settings": fromGlobal("titleBarFixture", ["settings", "updateSettings"]),
    "src/lib/stores/library-ui": fromGlobal("titleBarFixture", ["addGameDialogOpen", "libraryPortrait", "libraryQuery", "storeQuery"]),
    "src/lib/stores/catalog": fromGlobal("titleBarFixture", ["catalog", "runCatalogSearch"]),
    "src/lib/stores/source": fromGlobal("titleBarFixture", ["refreshSource", "sourceBusy"]),
    "src/lib/stores/downloads": fromGlobal("titleBarFixture", ["activeDownloads"]),
  });
  const navigation = await import(await load("src/lib/stores/navigation.ts"));
  const { notifications: history, toast } = await notificationStores(load);
  navigation.selectSection("home");
  const Component = (await import(await load("src/lib/components/layout/TitleBar.svelte"))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(Component, { target });
  await settle();
  const destroy = async () => { await unmount(instance); target.remove(); };
  return { fixture, navigation, toast, history, target, destroy, load };
}

test("the title bar shows the path and goes back from its first crumb or Escape", async () => {
  const { navigation, target, destroy } = await titleBar();
  try {
    navigation.openGame("g1"); await settle();
    const heading = target.querySelector("[data-page-heading]");
    assert.equal(heading.textContent.trim(), "A very long game name");
    assert.equal(heading.title, "A very long game name", "a truncated name stays readable");
    assert.ok(target.querySelector("[data-tauri-drag-region] [data-page-heading]"));
    button(target, "Torna a Libreria").click(); await settle();
    assert.equal(get(navigation.selectedGameId), null);
    assert.equal(target.querySelector("[data-page-heading]").textContent.trim(), "Libreria");
    assert.equal(button(target, "Torna a Libreria"), undefined);

    navigation.openStoreGame({ steamAppId: 7, name: "Shop game" }); await settle();
    assert.ok(button(target, "Torna a Store"));
    key(window, "Escape"); await settle();
    assert.equal(get(navigation.selectedStoreGame), null);
  } finally { await destroy(); }
});

test("list views filter from the title bar while other views search everywhere inline", async () => {
  const { fixture, navigation, target, destroy } = await titleBar();
  try {
    navigation.selectSection("library"); await settle();
    const filter = target.querySelector("#title-bar-search");
    assert.ok(filter, "Ctrl+F finds the library filter");
    assert.equal(filter.getAttribute("role"), null);
    filter.value = "knight";
    filter.dispatchEvent(new Event("input", { bubbles: true }));
    assert.equal(get(fixture.libraryQuery), "knight");

    navigation.selectSection("home"); await settle();
    const search = target.querySelector("#title-bar-search");
    assert.equal(search.getAttribute("role"), "combobox", "the same field id searches everywhere");
    assert.equal(target.querySelector("[role=listbox]"), null);
    search.focus(); await settle();
    assert.equal(search.getAttribute("aria-expanded"), "true");
    search.value = "very"; search.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    assert.ok([...target.querySelectorAll("[role=option]")].some(option => option.textContent.includes("A very long game name")));
    search.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); await settle();
    assert.equal(get(navigation.selectedGameId), "g1", "Enter opens the first result");
    assert.equal(get(navigation.activeSection), "library");
  } finally { await destroy(); }
});

test("the bell counts unread notices and opens an accessible history panel", async () => {
  const { toast, history, target, destroy } = await titleBar();
  try {
    toast.showToast("Saved", "success", { persistent: true });
    toast.showToast("Disk full", "error", { persistent: true });
    await settle();
    const bell = () => target.querySelector('[aria-haspopup="dialog"][aria-controls]');
    assert.equal(bell().getAttribute("aria-label"), "Notifiche, 2 non lette, di cui 1 errori o avvisi");
    assert.equal(bell().getAttribute("aria-expanded"), "false");
    bell().click(); await settle();
    assert.equal(bell().getAttribute("aria-expanded"), "true");
    const panel = document.getElementById(bell().getAttribute("aria-controls"));
    assert.equal(panel.getAttribute("role"), "dialog");
    assert.equal(document.activeElement, panel, "the panel takes the focus");
    assert.deepEqual([...panel.querySelectorAll("li p")].map(item => item.textContent.trim()), ["Nuova: Disk full", "Nuova: Saved"]);
    assert.deepEqual(get(history.unreadNotifications), { attention: 0, other: 0 }, "opening marks the history as read");
    assert.equal(bell().getAttribute("aria-label"), "Notifiche");
    key(panel, "Escape"); await settle();
    assert.equal(bell().getAttribute("aria-expanded"), "false");
    assert.equal(document.activeElement, bell(), "the focus returns to the bell");
    assert.equal(document.getElementById(bell().getAttribute("aria-controls")), null);

    bell().click(); await settle();
    button(target, "Cancella tutto").click(); await settle();
    assert.ok(target.textContent.includes("Nessuna notifica in questa sessione."));
    document.body.click(); await settle();
    assert.equal(bell().getAttribute("aria-expanded"), "false", "a click outside closes the panel");
  } finally { await destroy(); }
});

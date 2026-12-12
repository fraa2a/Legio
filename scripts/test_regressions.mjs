import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { basename, join } from "node:path";
import ts from "typescript";
import { get, writable } from "svelte/store";
import { artworkPacket, createModuleLoader } from "./test_module_loader.mjs";

const dataModule = (code) => `data:text/javascript;base64,${Buffer.from(code).toString("base64")}`;
const localeSource = await readFile(new URL("../src/lib/i18n/index.ts", import.meta.url), "utf8");
const catalog = await readFile(new URL("../src/lib/i18n/en.json", import.meta.url), "utf8");
const localeCode = ts.transpileModule(localeSource, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText
  .replace('from "svelte/store"', `from "${import.meta.resolve("svelte/store")}"`)
  .replace('from "./en.json"', `from "${dataModule("export default " + catalog)}"`);
const localeUrl = dataModule(localeCode);
async function loadModule(path, imports = {}) {
  const source = await readFile(new URL(path, import.meta.url), "utf8");
  let code = ts.transpileModule(source, { compilerOptions: { target: ts.ScriptTarget.ES2022, module: ts.ModuleKind.ESNext } }).outputText;
  for (const [specifier, url] of Object.entries({ "svelte/store": import.meta.resolve("svelte/store"), "../i18n": localeUrl, "./application-log": dataModule("export const logApplicationEvent = () => {};"), ...imports })) {
    code = code.replaceAll(`from "${specifier}"`, `from "${url}"`);
  }
  return import(dataModule(code));
}
const errors = dataModule("export const toMessage = error => String(error);");
const deferred = () => {
  let resolve, reject;
  const promise = new Promise((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
};

test("resource reload invalidates an older read and coalesces mutation refreshes", async () => {
  const { createResource } = await loadModule("../src/lib/stores/resource.ts", { "../utils/errors": errors });
  const reads = [];
  const resource = createResource([], () => { const request = deferred(); reads.push(request); return request.promise; });
  const initial = resource.load();
  const duplicate = resource.load();
  assert.equal(reads.length, 1);
  const refresh = resource.reload();
  const joined = resource.reload();
  reads[0].resolve(["removed"]);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(reads.length, 2);
  assert.deepEqual(get(resource).data, []);
  reads[1].resolve(["current"]);
  await Promise.all([initial, duplicate, refresh, joined]);
  assert.equal(get(resource).status, "ready");
  assert.deepEqual(get(resource).data, ["current"]);
});

test("resource set supersedes an invalidated pending read", async () => {
  const { createResource } = await loadModule("../src/lib/stores/resource.ts", { "../utils/errors": errors });
  const read = deferred();
  const resource = createResource([], () => read.promise);
  const loading = resource.load();
  const refresh = resource.reload();
  resource.set(["saved"]);
  read.resolve(["old"]);
  await Promise.all([loading, refresh]);
  assert.deepEqual(get(resource).data, ["saved"]);
});

test("Steam refresh survives older success and failure without losing cached data", async () => {
  const pending = [];
  globalThis.legioDetailsMock = () => { const request = deferred(); pending.push(request); return request.promise; };
  const service = dataModule("export const getSteamDetails = (...args) => globalThis.legioDetailsMock(...args);");
  const { steamDetails, loadSteamDetails } = await loadModule("../src/lib/stores/steam-details.ts", {
    "../services/steam-metadata": service, "../services/artwork-work": dataModule("export const isArtworkCancelled = () => false; export const createArtworkWork = () => ({ requestId: 'test', origin: 'visible', release() {} });"), "../utils/errors": errors,
  });
  const old = loadSteamDetails(42, "cache_or_fetch");
  const fresh = loadSteamDetails(42, "force_refresh");
  const joined = loadSteamDetails(42, "cache_or_fetch");
  assert.equal(pending.length, 2, "another consumer shares the current native request");
  pending[1].resolve({ details: { name: "NEW" }, cachedAt: 2, stale: false });
  await Promise.all([fresh, joined]);
  pending[0].resolve({ details: { name: "OLD" }, cachedAt: 1, stale: true });
  await old;
  assert.equal(get(steamDetails)[42].details.name, "NEW");
  const refresh = loadSteamDetails(42, "force_refresh");
  pending[2].reject(new Error("offline"));
  await assert.rejects(refresh);
  assert.equal(get(steamDetails)[42].details.name, "NEW");
  assert.equal(get(steamDetails)[42].status, "ready");
  const { setLanguage } = await import(localeUrl);
  const oldLanguage = loadSteamDetails(43, "cache_or_fetch");
  setLanguage("it");
  const newLanguage = loadSteamDetails(43, "cache_or_fetch");
  pending[4].resolve({ details: { name: "ITALIAN" }, cachedAt: 4, stale: false });
  await newLanguage;
  pending[3].resolve({ details: { name: "ENGLISH" }, cachedAt: 3, stale: false });
  await oldLanguage;
  assert.equal(get(steamDetails)[43].details.name, "ITALIAN");
  setLanguage("en");
});

test("custom artwork shares URLs and invalidates only the changed kind", async () => {
  const calls = [];
  globalThis.legioInvokeMock = (command, args) => {
    calls.push([command, args]);
    return Promise.resolve(artworkPacket({ bytes: [1, 2], contentType: "image/png" }));
  };
  const api = dataModule("export const invoke = (...args) => globalThis.legioInvokeMock(...args);");
  const { load } = createModuleLoader({ "@tauri-apps/api/core": api });
  const { acquireGameArtwork, setGameIcon } = await import(await load("src/lib/services/game-artwork.ts"));
  const icon = acquireGameArtwork("game", "icon");
  const again = acquireGameArtwork("game", "icon");
  const banner = acquireGameArtwork("game", "banner");
  assert.equal(await icon.ready, await again.ready);
  const bannerUrl = await banner.ready;
  icon.release(); again.release(); banner.release();
  const cached = acquireGameArtwork("game", "icon");
  assert.equal(cached.url, await cached.ready);
  assert.equal(calls.length, 2);
  await setGameIcon("game", "/image.png");
  const keptBanner = acquireGameArtwork("game", "banner");
  assert.equal(keptBanner.url, bannerUrl);
  const changed = acquireGameArtwork("game", "icon");
  assert.notEqual(await changed.ready, cached.url);
  cached.release(); keptBanner.release(); changed.release();
});

test("language selection preserves regional formatting and interpolates translations", async () => {
  const { language, setLanguage, setSystemLanguage, t } = await import(localeUrl);
  setLanguage("system");
  setSystemLanguage("it");
  assert.equal(get(language), "it");
  setLanguage("en");
  setSystemLanguage("en");
  assert.equal(t("Versione {0}", "en", ["1.2"]), "Version 1.2");
  assert.equal(t("Versione {0}", "it", ["1.2"]), "Versione 1.2");
  assert.equal(t("  Chiudi  ", "en"), "  Close  ");
});

test("date and size formatting follows the app language and keeps a matching system region", async () => {
  const { regionalLocale, formatDate, formatBytes } = await loadModule("../src/lib/utils/format.ts");
  assert.equal(regionalLocale("en", ["it-IT", "en-GB", "en-US"]), "en-GB");
  assert.equal(regionalLocale("it", ["en-US"]), "it");
  assert.equal(regionalLocale("en", []), "en");
  assert.equal(formatDate("2026-10-26T12:00:00Z", "it", { month: "long", year: "numeric" }), "ottobre 2026");
  assert.equal(formatDate("2026-10-26T12:00:00Z", "en", { month: "long", year: "numeric" }), "October 2026");
  assert.equal(formatBytes(1536 * 1024 * 1024, "it"), "1,5 GB");
  assert.equal(formatBytes(1536 * 1024 * 1024, "en"), "1.5 GB");
});

test("Steam image cache preserves artwork identity across metadata timestamps and separates monitor profiles", async () => {
  let requests = 0;
  globalThis.legioInvokeMock = command => {
    if (command !== "get_steam_asset") return Promise.resolve();
    requests++;
    return Promise.resolve(artworkPacket({ bytes: [1], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: Date.now() + 60_000 }));
  };
  const api = dataModule("export const invoke = (...args) => globalThis.legioInvokeMock(...args);");
  const { load } = createModuleLoader({ "@tauri-apps/api/core": api, "src/lib/i18n": localeUrl });
  const { loadSteamImage } = await import(await load("src/lib/services/steam-details.ts"));
  const request = { steamAppId: 999, asset: "hero", fallbackAsset: null, index: null, version: 1, full: false };
  const oldImage = await loadSteamImage(request);
  const newImage = await loadSteamImage({ ...request, version: 2 });
  assert.equal(requests, 1);
  assert.equal(oldImage.url, newImage.url);
  const firstHeader = await loadSteamImage({ ...request, asset: "header" });
  const secondHeader = await loadSteamImage({ ...request, asset: "header", version: 2 });
  assert.equal(requests, 2);
  assert.equal(firstHeader.url, secondHeader.url);
  const hdRequest = { ...request, displayWidth: 1920 };
  const hd = await loadSteamImage(hdRequest);
  const full = await loadSteamImage({ ...hdRequest, full: true });
  assert.equal(hd.url, full.url, "viewer and banner share the selected monitor profile");
  assert.equal(requests, 2);
  const qhd = await loadSteamImage({ ...request, displayWidth: 2560 });
  assert.equal(requests, 3);
  assert.notEqual(hd.url, qhd.url);
  assert.equal((await loadSteamImage(hdRequest)).url, hd.url, "returning to a monitor profile reuses its cache");
  const unchangedHeader = await loadSteamImage({ ...request, asset: "header", displayWidth: 2560 });
  assert.equal(unchangedHeader.url, firstHeader.url);
  assert.equal(requests, 3, "monitor resolution only separates hero variants");
  const screenshot = { ...request, asset: "screenshot", index: 0, screenshotIdentity: "https://cdn.steamstatic.com/a.jpg" };
  await loadSteamImage(screenshot);
  await loadSteamImage({ ...screenshot, screenshotIdentity: "https://cdn.steamstatic.com/b.jpg" });
  assert.equal(requests, 5, "different screenshot sources must not share a cache entry");
  URL.revokeObjectURL(qhd.url);
  URL.revokeObjectURL(oldImage.url);
  URL.revokeObjectURL(newImage.url);
});

test("binary artwork response retains metadata and views bytes without a second buffer", async () => {
  const { decodeImageResponse } = await loadModule("../src/lib/services/image-response.ts");
  const packet = artworkPacket({ bytes: [4, 5, 6], contentType: "image/webp", stale: true, cacheWarning: "offline", refreshAfter: 123 });
  const decoded = decodeImageResponse(packet);
  assert.equal(decoded.bytes.buffer, packet);
  assert.deepEqual([...decoded.bytes], [4, 5, 6]);
  assert.equal(decoded.cacheWarning, "offline");
  assert.equal(decoded.refreshAfter, 123);
  assert.throws(() => decodeImageResponse(new ArrayBuffer(2)));
});

test("catalog remote cursor survives a refresh that cannot fill the requested page", async () => {
  const calls = [];
  let generation = 1;
  let total = 35;
  globalThis.legioCatalogMock = async (command, { offset, limit, skip }) => {
    calls.push([command, offset, limit, skip]);
    let nextRemoteOffset = null;
    if (command === "refresh_catalog") {
      generation++;
      if (skip === 50) total = 39;
      if (skip === 100) total = 41;
      nextRemoteOffset = skip < 100 ? skip + 50 : null;
    }
    const games = Array.from({ length: Math.max(0, Math.min(limit, total - offset)) }, (_, index) => ({
      steamAppId: offset + index + 1, name: "Portal", availability: "unavailable",
    }));
    return { generation, offset, games, total, nextRemoteOffset, nextOffset: offset + limit < total ? offset + limit : null, cachedAt: 1, stale: false };
  };
  const { load } = createModuleLoader({
    "@tauri-apps/api/core": dataModule("export const invoke = (...args) => globalThis.legioCatalogMock(...args);"),
    "src/lib/utils/errors": errors,
    "src/lib/stores/source": dataModule(`import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))}; export const source = writable({ data: { manifest: null } });`),
  });
  const { catalog: state, runCatalogSearch, loadCatalogPage } = await import(await load("src/lib/stores/catalog.ts"));
  await runCatalogSearch("portal");
  await loadCatalogPage(2);
  assert.equal(get(state).results.length, 15);
  assert.equal(get(state).nextRemoteOffset, 50);
  await loadCatalogPage(3);
  assert.equal(get(state).offset, 20);
  assert.equal(get(state).results.length, 19);
  assert.equal(get(state).nextRemoteOffset, 100);
  await loadCatalogPage(3);
  assert.equal(get(state).offset, 40);
  assert.deepEqual(get(state).results.map(game => game.steamAppId), [41]);
  assert.equal(get(state).nextRemoteOffset, null);
  assert.deepEqual(calls, [
    ["search_catalog", 0, 20, undefined], ["refresh_catalog", 0, 20, 0], ["search_catalog", 20, 20, undefined],
    ["refresh_catalog", 40, 20, 50], ["search_catalog", 20, 20, undefined], ["refresh_catalog", 40, 20, 100],
  ]);
});

test("library groups preserve matching versions and sum all installations through the summary index", async () => {
  const { libraryGroups, libraryItems } = await loadModule("../src/lib/features/library/library-model.ts");
  const games = [
    { id: "first", name: "Portal original", steamAppId: 400, steamInstallPath: "/steam" },
    { id: "second", name: "Portal modded", steamAppId: 400, steamInstallPath: null },
    { id: "manual", name: "Other game", steamAppId: null, steamInstallPath: null },
  ];
  const summaries = new Map([["first", { totalMilliseconds: 100 }], ["second", { totalMilliseconds: 200 }]]);
  const launches = new Map([["second", { status: "running" }]]);
  assert.equal(libraryGroups(games, "").length, 2);
  const modded = libraryItems(libraryGroups(games, "modded"), "modded", summaries, launches);
  assert.equal(modded[0].game.id, "second");
  assert.equal(modded[0].totalMilliseconds, 300);
  const original = libraryItems(libraryGroups(games, "original"), "original", summaries, launches);
  assert.equal(original[0].game.id, "first", "running versions do not override a different query match");
});

test("source indexing preserves verified precedence and release order", async () => {
  const { sourceReleasesFor } = await loadModule("../src/lib/features/store/source-status.ts");
  const manifest = { verified: [{ steamAppId: 400, name: "verified" }, { steamAppId: 400, name: "second" }], unverified: [{ steamAppId: 400, name: "unverified" }] };
  assert.deepEqual(sourceReleasesFor(manifest, 400).map(({ entry }) => entry.name), ["verified", "second", "unverified"]);
  assert.deepEqual(sourceReleasesFor(manifest, 401), []);
  assert.deepEqual(sourceReleasesFor(null, 400), []);
});

test("native launch events invalidate stale reads and reduce polling during games", async () => {
  const settings = writable({ data: { hideOnGameStart: false } });
  const info = writable({ data: { trayAvailable: true } });
  const request = deferred();
  let stateListener, failureListener;
  globalThis.legioLaunchEvents = {
    settings, info, active: writable(true), toasts: [],
    list: () => request.promise,
    states: (callback) => { stateListener = callback; return Promise.resolve(() => {}); },
    failure: (callback) => { failureListener = callback; return Promise.resolve(() => {}); },
  };
  const service = dataModule(`
    export const listGameLaunchStates = () => globalThis.legioLaunchEvents.list();
    export const onGameLaunchStates = callback => globalThis.legioLaunchEvents.states(callback);
    export const onShortcutLaunchFailure = callback => globalThis.legioLaunchEvents.failure(callback);
    export const cancelGameLaunch = async () => {};
    export const inspectSteamGameLaunch = async () => ({});
    export const stopGame = async () => {};
  `);
  const intervals = [];
  const originalSetInterval = globalThis.setInterval;
  const originalClearInterval = globalThis.clearInterval;
  globalThis.setInterval = (_callback, milliseconds) => { const timer = { milliseconds }; intervals.push(timer); return timer; };
  globalThis.clearInterval = (timer) => { timer.cleared = true; };
  try {
    const { load } = createModuleLoader({ "src/lib/utils/errors": errors });
    const launch = await loadModule("../src/lib/stores/launch.ts", {
      "../services/steam-accounts": service,
      "../utils/errors": errors,
      "./resource": await load("src/lib/stores/resource.ts"),
      "./toast": dataModule("export const showToast = (message, tone, action) => globalThis.legioLaunchEvents.toasts.push([message, tone, action?.detail]);"),
      "./window-activity": dataModule("export const windowActive = globalThis.legioLaunchEvents.active;"),
      "./app-info": dataModule("export const appInfo = globalThis.legioLaunchEvents.info;"),
      "./settings": dataModule("export const settings = globalThis.legioLaunchEvents.settings;"),
      "../services/launch": dataModule("export const launchGame = async () => {};"),
      "../services/game-settings": dataModule("export const getCompatibilityLogsDirectory = async () => ''; export const usesCompatibilityRunner=(game,platform)=>platform===\"linux\"&&(game.executablePath===null||game.executablePath.toLowerCase().endsWith(\".exe\"));"),
      "../services/window": dataModule("export const hideWindow = async () => {}; export const showWindow = async () => {};"),
      "../utils/modding-errors": dataModule("export const describeModdingError = (message) => message;"),
    });
    await launch.startLaunchEvents();
    const pending = launch.launchStates.load();
    stateListener([{ gameId: "game", status: "launching" }]);
    assert.equal(get(launch.hasPendingLaunch), true, "launching still needs state updates");
    assert.equal(get(launch.hasRunningGame), false, "launch preparation must not pause media");
    stateListener([{ gameId: "game", status: "running" }]);
    assert.equal(get(launch.hasRunningGame), true);
    stateListener([{ gameId: "game", status: "launching" }, { gameId: "other", status: "running" }]);
    assert.equal(get(launch.hasRunningGame), true, "any running game suspends media");
    assert.equal(intervals.at(-1).milliseconds, 30000);
    request.resolve([]);
    await pending;
    assert.equal(get(launch.hasPendingLaunch), true, "an old snapshot cannot replace a newer native event");
    globalThis.legioLaunchEvents.active.set(false);
    assert.equal(intervals.at(-1).cleared, true, "native events continue without background UI polling");
    failureListener("shortcut failure");
    assert.equal(get(launch.launchError), "shortcut failure");
    assert.deepEqual(globalThis.legioLaunchEvents.toasts, [["Could not start the game.", "error", "shortcut failure"]], "launch errors surface once, as a toast");
    stateListener([{ gameId: "game", status: "idle", error: "launch failed" }]);
    assert.equal(get(launch.hasRunningGame), false, "failed launches leave media active");
    assert.equal(get(launch.hasPendingLaunch), false);
    assert.equal(intervals.at(-1).cleared, true);
  } finally {
    globalThis.setInterval = originalSetInterval;
    globalThis.clearInterval = originalClearInterval;
    delete globalThis.legioLaunchEvents;
  }
});

test("root updates wait for startup recovery", async () => {
  for (const [module, command] of [["library", "update_game"], ["settings", "save_settings"]]) {
    const source = await readFile(new URL(`../src-tauri/src/commands/${module}.rs`, import.meta.url), "utf8");
    const body = source.split(`pub async fn ${command}(`)[1]?.split("{")[1];
    assert.match(body ?? "", /^\s*(?:\/\/[^\n]*\n\s*)*crate::startup_recovery::wait\(&app\)\.await\?;/, command);
  }
});

test("first mount uses the configured route", { timeout: 5000 }, async (t) => {
  globalThis.document = { documentElement: {}, getElementById: () => ({}) };
  globalThis.requestAnimationFrame = () => {};
  t.after(() => {
    delete globalThis.document;
    delete globalThis.requestAnimationFrame;
  });
  for (const [launchInLibrary, gameId, section] of [
    [false, null, "home"], [true, null, "library"], [false, "shortcut", "library"], [true, "shortcut", "library"],
  ]) {
    const config = deferred();
    const requested = deferred();
    const mounted = deferred();
    const settings = writable({ status: "idle", data: {} });
    globalThis.legioEntry = {
      settings: { ...settings, load: async () => settings.set({ status: "ready", data: await config.promise }) },
      invoke: async (command) => {
        assert.equal(command, "get_app_info");
        requested.resolve();
        return { systemLanguage: "it", startupLaunchGameId: gameId, startupWarnings: [], startupLaunchError: null, recoveryError: null };
      },
    };
    try {
      const { load } = createModuleLoader({
        "svelte": dataModule("export const mount = () => globalThis.legioEntry.mount();"),
        "src/lib/i18n": `${localeUrl}#entry-${launchInLibrary}-${gameId}`,
        "src/app.css": dataModule(""),
        "src/App.svelte": dataModule("export default () => {};"),
        "src/lib/services/invoke": dataModule("export const invoke = command => globalThis.legioEntry.invoke(command);"),
        "src/lib/services/application-log": dataModule("export const logApplicationEvent = () => {}; export const installApplicationLogging = () => () => {}; export const describeApplicationError = String; export const applicationErrorStack = () => undefined;"),
        "src/lib/stores/settings": `${dataModule("export const settings = globalThis.legioEntry.settings;")}#${launchInLibrary}-${gameId}`,
      });
      const navigation = await import(await load("src/lib/stores/navigation.ts"));
      const atMount = [];
      globalThis.legioEntry.mount = () => {
        atMount.push(get(navigation.activeSection), get(navigation.selectedGameId), document.documentElement.lang);
        mounted.resolve();
      };
      await import(await load("src/main.ts"));
      await requested.promise;
      assert.deepEqual(atMount, [], "the shell waits for settings even after static app info is available");
      config.resolve({ launchInLibrary, language: "system" });
      await mounted.promise;
      assert.deepEqual(atMount, [section, gameId, "it"]);
      navigation.selectSection("downloads");
      settings.set({ status: "ready", data: { launchInLibrary: true, language: "en" } });
      assert.equal(get(navigation.activeSection), "downloads", "a later settings update cannot replay startup navigation");
    } finally {
      delete globalThis.legioEntry;
    }
  }
});

test("hydration waits for recovery and separates startup errors", async () => {
  const ready = deferred();
  const calls = [];
  const resource = (name) => ({ ...writable({ data: [] }), load: async () => { calls.push(name); } });
  const appInfo = { ...writable({ status: "ready", data: { startupLaunchGameId: null } }), load: async () => { calls.push("appInfo"); } };
  const settings = writable({ status: "ready", data: { launchInLibrary: false, steamLibraryPollMinutes: 30, syncSteamGames: false } });
  const launchError = writable(null);
  globalThis.legioBootstrap = { appInfo, settings, launchError, listeners: [], calls, toasts: [],
    games: resource("games"), downloads: resource("downloads"), bandwidthLimit: resource("bandwidth"), installedFolder: resource("folder"),
    source: resource("source"), network: resource("network"), launchStates: resource("launch"), playtime: resource("playtime"),
    hasPendingLaunch: writable(false),
    databaseFailure: { ...writable({ data: null }), load: async () => {} },
    status: () => { calls.push("get_startup_recovery_status"); return ready.promise; },
  };
  const fromGlobal = (...names) => dataModule(names.map((name) => `export const ${name} = globalThis.legioBootstrap.${name};`).join("\n"));
  const { load } = createModuleLoader({
    "src/lib/stores/game-updates": dataModule("export const gameUpdates = { load: async () => {}, reload: async () => {} };"),
    "src/lib/services/game-updates": dataModule("export const listenDownloadsChanged = async () => { globalThis.legioBootstrap.listeners.push('downloads'); return () => {}; }; export const listenGameUpdatesChanged = async () => { globalThis.legioBootstrap.listeners.push('updates'); return () => {}; };"),
    "src/lib/services/invoke": dataModule("export const invoke = command => { if (command !== 'get_startup_recovery_status') throw new Error(command); return globalThis.legioBootstrap.status(); };"),
    "src/lib/utils/startup-metrics": dataModule("export const markStartup = phase => globalThis.legioBootstrap.calls.push(phase);"),
    "src/lib/stores/database-recovery": fromGlobal("databaseFailure"),
    "src/lib/stores/changelog": dataModule("export const loadChangelog = async () => {};"),
    "src/lib/stores/app-info": fromGlobal("appInfo"),
    "src/lib/stores/settings": fromGlobal("settings"),
    "src/lib/stores/games": fromGlobal("games"),
    "src/lib/stores/playtime": fromGlobal("playtime"),
    "src/lib/stores/downloads": dataModule(["downloads", "bandwidthLimit", "installedFolder"].map((name) => `export const ${name} = globalThis.legioBootstrap.${name};`).join("\n") + "export const startDownloadProgressPolling = () => {};"),
    "src/lib/stores/queue-shutdown": dataModule("export const startQueueShutdown = async () => { globalThis.legioBootstrap.listeners.push('queue'); };"),
    "src/lib/stores/source-links": dataModule("export const startSourceLinks = async () => {};"),
    "src/lib/stores/mod-links": dataModule("export const startModLinks = async () => {};"),
    "src/lib/stores/source": dataModule("export const source = globalThis.legioBootstrap.source; export const refreshSource = async () => {};"),
    "src/lib/stores/network": dataModule("export const network = globalThis.legioBootstrap.network; export const checkConnectivity = async () => {};"),
    "src/lib/stores/launch": dataModule(["hasPendingLaunch", "launchError", "launchStates"].map((name) => `export const ${name} = globalThis.legioBootstrap.${name};`).join("\n") + "export const startLaunchEvents = async () => {};"),
    "src/lib/stores/steam-library": dataModule("export const importSteamLibrary = async () => { globalThis.legioBootstrap.calls.push('steamImport'); };"),
    "src/lib/stores/toast": dataModule("export const showToast = (message, tone) => globalThis.legioBootstrap.toasts.push([message, tone]);"),
    "src/lib/stores/update-notes": dataModule("export const MAX_NOTES_CHARS = 100; export const rememberPendingNotes = async () => {}; export const announceInstalledVersion = async () => {};"),
    "src/lib/i18n": dataModule('export const t = (value, _language, args = []) => value.replace(/\\{(\\d+)\\}/g, (_, index) => args[index]);'),
  });
  const originalInterval = globalThis.setInterval;
  const originalClearInterval = globalThis.clearInterval;
  const intervals = [];
  globalThis.setInterval = () => { const timer = { cleared: false }; intervals.push(timer); return timer; };
  globalThis.clearInterval = timer => { timer.cleared = true; };
  try {
    const { hydrateApp, configureSteamScanInterval } = await import(await load("src/lib/stores/bootstrap.ts"));
    const hydration = hydrateApp();
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(calls, ["get_startup_recovery_status"], "game and folder operations wait for native recovery");
    ready.resolve({ recoveryError: "Startup recovery failed: marker conflict", startupLaunchError: null,
      startupWarnings: ["Download recovery: stage locked"], revision: 1 });
    await hydration;
    assert.deepEqual(calls.slice(1, 3), ["recovery-ready", "games"]);
    assert.ok(calls.includes("folder"));
    assert.equal(get(launchError), null);
    assert.deepEqual(globalThis.legioBootstrap.toasts, [
      ["Startup recovery failed: marker conflict", "error"],
      ["Alcuni dati non sono stati caricati all'avvio: Download recovery: stage locked", "warning"],
    ]);
    globalThis.legioBootstrap.status = async () => ({ recoveryError: null, startupLaunchError: "Shortcut failed", startupWarnings: [], revision: 2 });
    await hydrateApp();
    assert.equal(get(launchError), "Shortcut failed");
    assert.equal(globalThis.legioBootstrap.toasts.length, 2);
    assert.deepEqual(globalThis.legioBootstrap.listeners, ["queue", "downloads", "updates"], "a retried hydration registers listeners once");
    assert.equal(calls.includes("steamImport"), false, "disabled Steam sync skips startup scan");
    assert.equal(intervals.length, 0, "disabled Steam sync has no polling timer");
    settings.set({ status: "ready", data: { launchInLibrary: false, steamLibraryPollMinutes: 30, syncSteamGames: true } });
    configureSteamScanInterval(30);
    assert.equal(intervals.length, 1);
    settings.set({ status: "ready", data: { launchInLibrary: false, steamLibraryPollMinutes: 30, syncSteamGames: false } });
    configureSteamScanInterval(30);
    assert.equal(intervals[0].cleared, true, "turning off Steam sync stops polling");
  } finally {
    globalThis.setInterval = originalInterval;
    globalThis.clearInterval = originalClearInterval;
    delete globalThis.legioBootstrap;
  }
});

test("download UI polling stops while hidden and catches completed work on restore", async () => {
  const active = writable(false);
  let jobs = [{ id: "download", status: "downloading" }];
  let requests = 0;
  globalThis.legioDownloadVisibility = { active, invoke: async (command) => {
    assert.equal(command, "list_downloads");
    requests++;
    return { jobs, hasUnfinishedWork: true };
  } };
  const { load } = createModuleLoader({
    "@tauri-apps/api/core": dataModule("export const invoke = (...args) => globalThis.legioDownloadVisibility.invoke(...args);"),
    "src/lib/i18n": localeUrl,
    "src/lib/stores/game-updates": dataModule("export const gameUpdates = { load: async () => {}, reload: async () => {} };"),
    "src/lib/services/download-events": dataModule("export const onDownloadListChanged = async (callback) => { globalThis.legioDownloadVisibility.emit = callback; return () => {}; }; export const onDownloadProgress = async (callback) => { globalThis.legioDownloadVisibility.emitProgress = callback; return () => {}; };"),
    "src/lib/stores/window-activity": dataModule("export const windowVisible = globalThis.legioDownloadVisibility.active;"),
  });
  const timers = new Set();
  const delays = [];
  const originalSet = globalThis.setInterval;
  const originalClear = globalThis.clearInterval;
  globalThis.setInterval = (_callback, delay) => { const timer = {}; timers.add(timer); delays.push(delay); return timer; };
  globalThis.clearInterval = (timer) => timers.delete(timer);
  try {
    const module = await import(await load("src/lib/stores/downloads.ts"));
    module.downloads.set(jobs);
    module.startDownloadProgressPolling();
    assert.equal(timers.size, 0);
    active.set(true);
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(requests, 1);
    assert.equal(timers.size, 1);
    assert.equal(delays.at(-1), 30000, "events replace the one second poll with a safety net");
    globalThis.legioDownloadVisibility.emit();
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(requests, 2, "a download change event reloads the list");
    active.set(false);
    globalThis.legioDownloadVisibility.emit();
    assert.equal(requests, 2, "hidden windows ignore download change events");
    assert.equal(timers.size, 0);
    jobs = [{ id: "download", status: "installed" }];
    assert.equal(requests, 2, "native work can continue without hidden UI requests");
    active.set(true);
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(requests, 3);
    assert.equal(get(module.downloads).data[0].status, "installed");
    assert.equal(timers.size, 0);
  } finally {
    active.set(false);
    globalThis.setInterval = originalSet;
    globalThis.clearInterval = originalClear;
    delete globalThis.legioDownloadVisibility;
  }
});

test("manual artwork refresh renews its visible URLs while retaining other games", async () => {
  const calls = [];
  let revision = 0;
  globalThis.legioRefreshArtwork = async (command, args) => {
    calls.push([command, args]);
    if (command !== "get_steam_asset") return;
    if (args.policy === "force_refresh") revision++;
    return artworkPacket({ bytes: [revision + 1], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: Date.now() + 100000 });
  };
  const { load } = createModuleLoader({ "@tauri-apps/api/core": dataModule("export const invoke = (...args) => globalThis.legioRefreshArtwork(...args);"), "src/lib/i18n": localeUrl });
  const images = await import(await load("src/lib/services/steam-details.ts"));
  const request = (steamAppId) => ({ steamAppId, asset: "logo", fallbackAsset: null, index: null, version: null, full: false });
  const old = await images.loadSteamImage(request(400));
  const untouched = await images.loadSteamImage(request(401));
  const retained = images.retainSteamImage(request(400));
  const first = images.refreshSteamImages(400);
  assert.equal(images.refreshSteamImages(400), first);
  await first;
  assert.notEqual(images.peekSteamImage(request(400)).url, old.url);
  assert.equal(images.peekSteamImage(request(401)).url, untouched.url);
  assert.ok(calls.filter(([command, args]) => command === "get_steam_asset" && args.policy === "force_refresh").every(([, args]) => args.steamAppId === 400));
  retained.release();
});

test("missing updater platform is unavailable, not current, and invalidates a prior installer", async () => {
  let checks = 0; let installs = 0;
  globalThis.legioUpdaterCheck = async () => {
    if (++checks === 1) return { update: { version: "9.0.0", close: async () => {}, downloadAndInstall: async () => { installs++; } }, unavailable: false };
    return { update: null, unavailable: true };
  };
  const { load } = createModuleLoader({
    "src/lib/i18n": dataModule("export const t = value => value;"),
    "@tauri-apps/plugin-updater": dataModule("export class Update { constructor(metadata) { Object.assign(this, metadata); } }"),
    "@tauri-apps/plugin-process": dataModule("export const relaunch = async () => {};"),
    "src/lib/stores/update-notes": dataModule("export const MAX_NOTES_CHARS = 100; export const rememberPendingNotes = async () => {};"),
    "src/lib/services/invoke": dataModule("export const invoke = async command => command === 'is_aur_package' ? false : command === 'check_app_update' ? globalThis.legioUpdaterCheck() : undefined;"),
  });
  const updater = await import(await load("src/lib/services/app-updater.ts"));
  try {
    await updater.checkForAppUpdate(); assert.equal(get(updater.updateState).version, "9.0.0");
    await updater.checkForAppUpdate(); const state = get(updater.updateState);
    assert.equal(state.unavailable, true); assert.equal(state.version, null); assert.equal(state.error, null);
    await updater.installAppUpdate();assert.equal(installs, 0);
    globalThis.legioUpdaterCheck = async () => { throw new Error("Network unavailable"); };
    await updater.checkForAppUpdate();assert.match(get(updater.updateState).error,/Network unavailable/);assert.equal(get(updater.updateState).unavailable,false);
  } finally { delete globalThis.legioUpdaterCheck; }
});

test("download progress delta does not discard in-flight authoritative list reload", async () => {
  let resolveReload;
  let notifyReloadStarted;
  const reloadStarted = new Promise((resolve) => {
    notifyReloadStarted = resolve;
  });
  let calls = 0;
  let progressHandler;
  globalThis.legioDeltaRace = {
    windowVisible: writable(false),
    invoke: async (command) => {
      assert.equal(command, "list_downloads");
      calls += 1;
      if (calls === 1) {
        return {
          jobs: [{ id: "job-a", status: "downloading", downloadedBytes: 100, speedBps: 10, etaSeconds: 5 }],
          hasUnfinishedWork: true,
        };
      }
      return new Promise((resolve) => {
        resolveReload = resolve;
        notifyReloadStarted();
      });
    },
    listenProgress: async (handler) => {
      progressHandler = handler;
      return () => {};
    },
  };
  const { load } = createModuleLoader({
    "@tauri-apps/api/core": dataModule("export const invoke = (...args) => globalThis.legioDeltaRace.invoke(...args);"),
    "src/lib/services/download-events": dataModule("export const onDownloadListChanged = async () => () => {}; export const onDownloadProgress = (handler) => globalThis.legioDeltaRace.listenProgress(handler);"),
    "src/lib/stores/game-updates": dataModule("export const gameUpdates = { load: async () => {}, reload: async () => {} };"),
    "src/lib/stores/games": dataModule("export const games = { load: async () => {}, reload: async () => {} };"),
    "src/lib/stores/window-activity": dataModule("export const windowVisible = globalThis.legioDeltaRace.windowVisible;"),
    "src/lib/i18n": dataModule("export const t = (v) => v;"),
  });
  const originalSetInterval = globalThis.setInterval;
  const originalClearInterval = globalThis.clearInterval;
  const intervals = [];
  globalThis.setInterval = () => {
    const handle = { cleared: false };
    intervals.push(handle);
    return handle;
  };
  globalThis.clearInterval = (handle) => {
    if (handle) handle.cleared = true;
  };
  try {
    const store = await import(await load("src/lib/stores/downloads.ts"));
    await store.downloads.load();
    store.startDownloadProgressPolling();
    globalThis.legioDeltaRace.windowVisible.set(true);
    await new Promise((resolve) => setImmediate(resolve));
    await reloadStarted;
    progressHandler({ id: "job-a", downloadedBytes: 250, speedBps: 20, etaSeconds: 3 });
    resolveReload({
      jobs: [
        { id: "job-a", status: "downloading", downloadedBytes: 250, speedBps: 20, etaSeconds: 3 },
        { id: "job-b", status: "queued", downloadedBytes: 0, speedBps: 0, etaSeconds: null },
      ],
      hasUnfinishedWork: true,
    });
    await store.downloads.load();

    const current = get(store.downloads);
    assert.deepEqual(current.data.map((job) => job.id), ["job-a", "job-b"]);
  } finally {
    globalThis.setInterval = originalSetInterval;
    globalThis.clearInterval = originalClearInterval;
    delete globalThis.legioDeltaRace;
  }
});

test("bootstrap keeps successful listeners and retries only the failed subscription", async () => {
  let updatesAttempts = 0;
  const unsubscribed = [];
  const timeouts = [];
  globalThis.legioBootstrapRetry = {
    databaseFailure: writable({ data: null }),
    appInfo: Object.assign(writable({ status: "ready", data: { startupLaunchGameId: null, startupLaunchError: null, startupWarnings: [] } }), { load: async () => {} }),
    settings: Object.assign(writable({ status: "ready", data: { launchInLibrary: false, syncSteamGames: false, steamLibraryPollMinutes: 30 } }), { load: async () => {} }),
    games: { load: async () => {} },
    downloads: { load: async () => {}, reload: async () => {} },
    bandwidthLimit: { load: async () => {} },
    installedFolder: { load: async () => {} },
    source: { load: async () => {}, reload: async () => {} },
    gameUpdates: { load: async () => {}, reload: async () => {} },
    network: { load: async () => {} },
    playtime: { load: async () => {} },
    hasPendingLaunch: writable(false),
    launchError: writable(null),
    launchStates: { load: async () => {} },
    subscriptions: [],
    startQueueShutdown: async () => {
      globalThis.legioBootstrapRetry.subscriptions.push("queue");
      return () => unsubscribed.push("queue");
    },
    listenDownloadsChanged: async () => {
      globalThis.legioBootstrapRetry.subscriptions.push("downloads");
      return () => unsubscribed.push("downloads");
    },
    listenGameUpdatesChanged: async () => {
      updatesAttempts += 1;
      if (updatesAttempts === 1) throw new Error("transient ipc failure");
      globalThis.legioBootstrapRetry.subscriptions.push("updates");
      return () => unsubscribed.push("updates");
    },
  };
  const { load } = createModuleLoader({
    "src/lib/stores/database-recovery": dataModule("export const databaseFailure = Object.assign(globalThis.legioBootstrapRetry.databaseFailure, { load: async () => {} });"),
    "src/lib/stores/app-info": dataModule("export const appInfo = globalThis.legioBootstrapRetry.appInfo;"),
    "src/lib/stores/settings": dataModule("export const settings = globalThis.legioBootstrapRetry.settings;"),
    "src/lib/stores/games": dataModule("export const games = globalThis.legioBootstrapRetry.games;"),
    "src/lib/stores/downloads": dataModule("export const downloads = globalThis.legioBootstrapRetry.downloads; export const bandwidthLimit = globalThis.legioBootstrapRetry.bandwidthLimit; export const installedFolder = globalThis.legioBootstrapRetry.installedFolder; export const startDownloadProgressPolling = () => {};"),
    "src/lib/stores/queue-shutdown": dataModule("export const startQueueShutdown = () => globalThis.legioBootstrapRetry.startQueueShutdown();"),
    "src/lib/services/game-updates": dataModule("export const listenDownloadsChanged = () => globalThis.legioBootstrapRetry.listenDownloadsChanged(); export const listenGameUpdatesChanged = () => globalThis.legioBootstrapRetry.listenGameUpdatesChanged();"),
    "src/lib/stores/source-links": dataModule("export const startSourceLinks = async () => {};"),
    "src/lib/stores/mod-links": dataModule("export const startModLinks = async () => {};"),
    "src/lib/stores/source": dataModule("export const source = globalThis.legioBootstrapRetry.source; export const refreshSource = async () => {};"),
    "src/lib/stores/game-updates": dataModule("export const gameUpdates = globalThis.legioBootstrapRetry.gameUpdates;"),
    "src/lib/stores/changelog": dataModule("export const loadChangelog = async () => {};"),
    "src/lib/services/app-updater": dataModule("export const checkForAppUpdate = async () => {};"),
    "src/lib/stores/network": dataModule("export const network = globalThis.legioBootstrapRetry.network; export const checkConnectivity = async () => {};"),
    "src/lib/stores/launch": dataModule("export const hasPendingLaunch = globalThis.legioBootstrapRetry.hasPendingLaunch; export const launchError = globalThis.legioBootstrapRetry.launchError; export const launchStates = globalThis.legioBootstrapRetry.launchStates; export const startLaunchEvents = async () => {};"),
    "src/lib/stores/playtime": dataModule("export const playtime = globalThis.legioBootstrapRetry.playtime;"),
    "src/lib/stores/steam-library": dataModule("export const importSteamLibrary = async () => {};"),
    "src/lib/services/app": dataModule("export const getStartupRecoveryStatus = async () => ({ startupWarnings: [], recoveryError: null, startupLaunchError: null, revision: 1 });"),
    "src/lib/stores/toast": dataModule("export const showToast = () => {};"),
    "src/lib/stores/update-notes": dataModule("export const MAX_NOTES_CHARS = 100; export const rememberPendingNotes = async () => {}; export const announceInstalledVersion = async () => {};"),
    "src/lib/i18n": dataModule("export const t = (v) => v;"),
  });
  const originalSetTimeout = globalThis.setTimeout;
  const originalClearTimeout = globalThis.clearTimeout;
  globalThis.setTimeout = (fn) => {
    const handle = { cleared: false, fn };
    timeouts.push(handle);
    return handle;
  };
  globalThis.clearTimeout = (handle) => {
    if (handle) handle.cleared = true;
  };
  try {
    const { hydrateApp } = await import(await load("src/lib/stores/bootstrap.ts"));
    await hydrateApp();
    assert.deepEqual(globalThis.legioBootstrapRetry.subscriptions, ["queue", "downloads"]);
    assert.deepEqual(unsubscribed, []);
    assert.equal(timeouts.length, 1);

    await timeouts[0].fn();
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(globalThis.legioBootstrapRetry.subscriptions, ["queue", "downloads", "updates"]);
  } finally {
    globalThis.setTimeout = originalSetTimeout;
    globalThis.clearTimeout = originalClearTimeout;
    delete globalThis.legioBootstrapRetry;
  }
});

async function loaderFixture(t, filename) {
  const directory = await mkdtemp(new URL("./loader-cache-", import.meta.url));
  t.after(() => rm(directory, { recursive: true, force: true }));
  return {
    path: `scripts/${basename(directory)}/${filename}`,
    write: (source) => writeFile(join(directory, filename), source),
  };
}

test("loader cache isolates mocks and state", async (t) => {
  const fixture = await loaderFixture(t, "state.ts");
  await fixture.write(`
    import { value } from "fixture-dependency";
    export { value };
    export let count: number = 0;
    export const increment = () => ++count;
  `);
  const load = (value) => createModuleLoader({
    "fixture-dependency": dataModule(`export const value = ${value};`),
  }).load(fixture.path);

  const firstUrl = await load(1);
  const first = await import(firstUrl);
  first.increment();
  const secondUrl = await load(2);
  const second = await import(secondUrl);
  assert.notEqual(new URL(".", firstUrl).href, new URL(".", secondUrl).href);
  assert.equal(first.value, 1);
  assert.equal(second.value, 2);
  assert.equal(first.count, 1);
  assert.equal(second.count, 0);
});

test("loader cache invalidates edited sources", async (t) => {
  const fixture = await loaderFixture(t, "value.svelte.ts");
  const load = async () => import(await createModuleLoader({}).load(fixture.path));
  await fixture.write("export const value: number = 1;");
  assert.equal((await load()).value, 1);
  await fixture.write("export const value: number = 2;");
  assert.equal((await load()).value, 2);
});

test("loader cache recovers from compile errors", async (t) => {
  const fixture = await loaderFixture(t, "Broken.svelte");
  const load = () => createModuleLoader({}).load(fixture.path);
  await fixture.write("<p></div>");
  await assert.rejects(load(), { name: "CompileError" });
  await fixture.write("<p>Fixed</p>");
  assert.equal(typeof (await import(await load())).default, "function");
});

test("loader cache leaves package modules shared", async () => {
  const path = "node_modules/@lucide/svelte/dist/icons/check.js";
  const first = await createModuleLoader({}).load(path);
  const second = await createModuleLoader({}).load(path);
  assert.equal(second, first);
  assert.equal(typeof (await import(second)).default, "function");
});

test("download progress attemptId resets on mirror switch or retry, ignores stale deltas, prunes finished jobs, and decouples structural derivations", async () => {
  let snapshotJobs = [];
  let progressHandler;
  let gamesReloads = 0;
  let updatesReloads = 0;
  globalThis.legioAttemptFixture = {
    windowVisible: writable(true),
    invoke: async (command) => {
      assert.equal(command, "list_downloads");
      return { jobs: snapshotJobs, hasUnfinishedWork: snapshotJobs.some((job) => job.status === "downloading") };
    },
    listenProgress: async (handler) => {
      progressHandler = handler;
      return () => {};
    },
    reloadGames: async () => { gamesReloads += 1; },
    reloadUpdates: async () => { updatesReloads += 1; },
  };
  const { load } = createModuleLoader({
    "@tauri-apps/api/core": dataModule("export const invoke = (...args) => globalThis.legioAttemptFixture.invoke(...args);"),
    "src/lib/services/download-events": dataModule("export const onDownloadListChanged = async () => () => {}; export const onDownloadProgress = (handler) => globalThis.legioAttemptFixture.listenProgress(handler);"),
    "src/lib/stores/game-updates": dataModule("export const gameUpdates = { load: async () => {}, reload: () => globalThis.legioAttemptFixture.reloadUpdates() };"),
    "src/lib/stores/games": dataModule("export const games = { load: async () => {}, reload: () => globalThis.legioAttemptFixture.reloadGames() };"),
    "src/lib/stores/window-activity": dataModule("export const windowVisible = globalThis.legioAttemptFixture.windowVisible;"),
    "src/lib/i18n": dataModule("export const t = (v) => v;"),
  });
  const originalSetInterval = globalThis.setInterval;
  const originalClearInterval = globalThis.clearInterval;
  globalThis.setInterval = () => ({});
  globalThis.clearInterval = () => {};
  try {
    const store = await import(await load("src/lib/stores/downloads.ts"));
    snapshotJobs = [
      { id: "job-a", status: "downloading", attemptId: 1, downloadedBytes: 500, speedBps: 10, etaSeconds: 5, updatedAt: 10 },
      { id: "job-done", status: "installed", attemptId: 1, downloadedBytes: 1000, speedBps: 0, etaSeconds: null, updatedAt: 1000 },
    ];
    store.startDownloadProgressPolling();
    await new Promise((resolve) => setImmediate(resolve));
    await store.downloads.load();
    assert.equal(gamesReloads, 1);
    assert.equal(updatesReloads, 1);

    let structuralNotifications = 0;
    let activeCountNotifications = 0;
    let finishedCountNotifications = 0;
    let downloadsNotifications = 0;
    const stopStructural = store.downloadSnapshot.subscribe(() => { structuralNotifications += 1; });
    const stopActiveCount = store.activeDownloadCount.subscribe(() => { activeCountNotifications += 1; });
    const stopFinishedCount = store.finishedDownloadCount.subscribe(() => { finishedCountNotifications += 1; });
    const stopDownloads = store.downloads.subscribe(() => { downloadsNotifications += 1; });
    try {
      // Advance within attempt 1, then verify out-of-order smaller byte count is ignored.
      progressHandler({ id: "job-a", attemptId: 1, downloadedBytes: 800, speedBps: 100, etaSeconds: 2 });
      assert.equal(get(store.downloads).data[0].downloadedBytes, 800);
      progressHandler({ id: "job-a", attemptId: 1, downloadedBytes: 600, speedBps: 50, etaSeconds: 5 });
      assert.equal(get(store.downloads).data[0].downloadedBytes, 800);
      assert.equal(get(store.downloads).data[0].speedBps, 100);

      // Mirror switch or retry with strictly newer attemptId resets downloadedBytes to 0.
      progressHandler({ id: "job-a", attemptId: 2, downloadedBytes: 0, speedBps: 0, etaSeconds: null });
      assert.equal(get(store.downloads).data[0].downloadedBytes, 0);
      assert.equal(get(store.downloads).data[0].attemptId, 2);
      assert.equal(get(store.activeDownloads)[0].downloadedBytes, 0);
      assert.equal(get(store.currentDownload).downloadedBytes, 0);

      // Progress advances on attempt 2, while a late delta from attempt 1 is ignored.
      progressHandler({ id: "job-a", attemptId: 2, downloadedBytes: 150, speedBps: 75, etaSeconds: 10 });
      assert.equal(get(store.downloads).data[0].downloadedBytes, 150);
      progressHandler({ id: "job-a", attemptId: 1, downloadedBytes: 950, speedBps: 200, etaSeconds: 1 });
      assert.equal(get(store.downloads).data[0].downloadedBytes, 150);
      assert.equal(get(store.downloads).data[0].attemptId, 2);
      assert.equal(get(store.currentDownload).downloadedBytes, 150);

      // Byte progress ticks must not re-fire structural stores or installedRevision reloads.
      assert.equal(structuralNotifications, 1);
      assert.equal(activeCountNotifications, 1);
      assert.equal(finishedCountNotifications, 1);
      assert.equal(gamesReloads, 1);
      assert.equal(updatesReloads, 1);
      assert.ok(downloadsNotifications >= 4);

      // Completed and removed jobs are pruned from progressById when snapshot updates.
      snapshotJobs = [
        { id: "job-a", status: "installed", attemptId: 2, downloadedBytes: 1000, speedBps: 0, etaSeconds: null, updatedAt: 2000 },
        { id: "job-b", status: "downloading", downloadedBytes: 50, speedBps: 10, etaSeconds: 5, updatedAt: 20 },
        { id: "job-done", status: "installed", attemptId: 1, downloadedBytes: 1000, speedBps: 0, etaSeconds: null, updatedAt: 1000 },
      ];
      await store.downloads.reload();
      assert.equal(gamesReloads, 2, "newly installed job triggers installedRevision reload");
      assert.equal(updatesReloads, 2);
      assert.equal(get(store.activeDownloadCount), 1);
      assert.equal(get(store.finishedDownloadCount), 2);

      // Record live progress for job-b (omitting attemptId like legacy stubs), then remove job-b.
      progressHandler({ id: "job-b", downloadedBytes: 400, speedBps: 40, etaSeconds: 1 });
      assert.equal(get(store.downloads).data[1].downloadedBytes, 400);
      snapshotJobs = [
        { id: "job-done", status: "installed", attemptId: 1, downloadedBytes: 1000, speedBps: 0, etaSeconds: null, updatedAt: 1000 },
      ];
      await store.downloads.reload();

      // Re-introducing job-a and job-b at 0 bytes without attemptId proves old progress entries were pruned.
      snapshotJobs = [
        { id: "job-a", status: "downloading", downloadedBytes: 0, speedBps: 0, etaSeconds: null, updatedAt: 30 },
        { id: "job-b", status: "downloading", downloadedBytes: 0, speedBps: 0, etaSeconds: null, updatedAt: 30 },
      ];
      await store.downloads.reload();
      assert.equal(get(store.downloads).data[0].downloadedBytes, 0);
      assert.equal(get(store.downloads).data[1].downloadedBytes, 0);
    } finally {
      stopStructural();
      stopActiveCount();
      stopFinishedCount();
      stopDownloads();
    }
  } finally {
    globalThis.setInterval = originalSetInterval;
    globalThis.clearInterval = originalClearInterval;
    delete globalThis.legioAttemptFixture;
  }
});

test("currentDownload single-pass scan preserves exact status rank and tie-break order", async () => {
  const { load } = createModuleLoader({
    "@tauri-apps/api/core": dataModule("export const invoke = async () => ({ jobs: [], hasUnfinishedWork: false });"),
    "src/lib/services/download-events": dataModule("export const onDownloadListChanged = async () => () => {}; export const onDownloadProgress = async () => () => {};"),
    "src/lib/stores/game-updates": dataModule("export const gameUpdates = { load: async () => {}, reload: async () => {} };"),
    "src/lib/stores/games": dataModule("export const games = { load: async () => {}, reload: async () => {} };"),
    "src/lib/stores/window-activity": dataModule("export const windowVisible = { subscribe: (fn) => { fn(false); return () => {}; } };"),
    "src/lib/i18n": dataModule("export const t = (v) => v;"),
  });
  const store = await import(await load("src/lib/stores/downloads.ts"));
  const job = (id, status) => ({ id, status, downloadedBytes: 0, speedBps: 0, etaSeconds: null, updatedAt: 1 });

  store.downloads.set([]);
  assert.equal(get(store.currentDownload), null);

  store.downloads.set([job("f", "failed"), job("i", "installed"), job("c", "cancelled")]);
  assert.equal(get(store.currentDownload), null);

  store.downloads.set([job("f", "failed"), job("p1", "paused"), job("p2", "paused")]);
  assert.equal(get(store.currentDownload)?.id, "p1");

  // Active jobs always beat paused jobs even when staged has higher numeric rank (4 > 2).
  store.downloads.set([job("p", "paused"), job("s", "staged")]);
  assert.equal(get(store.currentDownload)?.id, "s");

  store.downloads.set([job("s", "staged"), job("q", "queued")]);
  assert.equal(get(store.currentDownload)?.id, "q");

  // Ties at the same rank preserve input order.
  store.downloads.set([job("w", "waiting"), job("q", "queued")]);
  assert.equal(get(store.currentDownload)?.id, "w");

  store.downloads.set([job("q", "queued"), job("d", "downloading"), job("st", "staging")]);
  assert.equal(get(store.currentDownload)?.id, "d");

  store.downloads.set([job("st", "staging"), job("d", "downloading")]);
  assert.equal(get(store.currentDownload)?.id, "st");

  store.downloads.set([job("fin", "finalizing"), job("dn", "downloaded"), job("d", "downloading")]);
  assert.equal(get(store.currentDownload)?.id, "fin");

  store.downloads.set([job("u", "unknown_future_status"), job("p", "paused")]);
  assert.equal(get(store.currentDownload)?.id, "p");
});

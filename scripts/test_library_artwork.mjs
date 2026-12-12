import assert from "node:assert/strict";
import { test } from "node:test";
import { compile } from "svelte/compiler";
import { JSDOM } from "jsdom";
import { artworkPacket, createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "navigator", "Node", "Text", "Comment", "Element", "customElements", "HTMLElement", "HTMLMediaElement", "Event", "CustomEvent", "getComputedStyle", "MutationObserver", "requestAnimationFrame", "cancelAnimationFrame"]) {
  const value = dom.window[key];
  Object.defineProperty(globalThis, key, { configurable: true, value: typeof value === "function" && key.endsWith("AnimationFrame") ? value.bind(dom.window) : value });
}
// jsdom has no ResizeObserver; the library grid's reflow action only needs it to exist.
globalThis.ResizeObserver = class { observe() {} unobserve() {} disconnect() {} };
// jsdom has no Web Animations; Svelte transitions such as the disclosure slide need it.
dom.window.HTMLElement.prototype.animate = () => ({ set onfinish(callback) { callback(); }, cancel() {} });
const { mount, unmount, flushSync } = await import("svelte");
const { get, writable } = await import("svelte/store");
const mocks = {
  "src/lib/stores/window-activity": dataModule(`import { writable } from "${import.meta.resolve("svelte/store")}"; export const windowActive = writable(true); export const windowVisible = writable(true);`),
  "@tauri-apps/api/core": dataModule('export const invoke = (...args) => args[0] === "cancel_artwork_request" ? (globalThis.cancelledMetadata?.push(args[1].requestId), Promise.resolve()) : globalThis.artworkInvoke(...args);'),
  "src/lib/i18n": dataModule(`import { writable } from "${import.meta.resolve("svelte/store")}"; export const language = writable("en"); export const t = value => value;`),
  "src/lib/utils/motion": dataModule("export const reducedMotion = false; export const popoverDuration = 200; export const popoverEasing = 'linear'; export const fadeDuration = 0; export const pageTransitionDuration = 0;"),
};
const { load: moduleUrl, resolveImports } = createModuleLoader(mocks);
const logger = await import(await moduleUrl("src/lib/services/application-log.ts"));
logger.setApplicationLoggingEnabled(false);
const requests = [];
globalThis.artworkInvoke = (command, args) => {
  requests.push([command, args]);
  assert.equal(command, "get_steam_asset");
  return Promise.resolve(artworkPacket({ bytes: [1], contentType: "image/png", stale: false, cacheWarning: null }));
};
const settle = async () => {
  for (let i = 0; i < 8; i++) { await new Promise((resolve) => setImmediate(resolve)); flushSync(); }
};

function mockVisibility(onDisconnect = () => {}) {
  const observers = new Set();
  globalThis.IntersectionObserver = class {
    nodes = new Set();

    constructor(notify) { this.notify = notify; observers.add(this); }
    observe(node) { this.nodes.add(node); }
    unobserve(node) { this.nodes.delete(node); }
    disconnect() { this.nodes.clear(); observers.delete(this); onDisconnect(); }
  };
  return isIntersecting => {
    for (const observer of observers) {
      observer.notify([...observer.nodes].map(target => ({ target, isIntersecting })));
    }
  };
}

// Each App ID starts with empty details and image caches.
test("library cover releases its image outside the viewport and reuses the shared cache on return", async () => {
  const images = await import(await moduleUrl("src/lib/services/steam-details.ts"));
  await images.loadSteamImage({ steamAppId: 7999, asset: "hero_blur", fallbackAsset: null, index: null, version: null, full: false });
  requests.length = 0;
  const intersect = mockVisibility();
  const source = `<script>import ArtworkTile from "./src/lib/components/ui/ArtworkTile.svelte";</script><ul><ArtworkTile steamAppId={7999} monogram="P">Portal</ArtworkTile></ul>`;
  const url = dataModule(await resolveImports(compile(source, { generate: "client" }).js.code, "offscreen-fixture.svelte"));
  const target = document.createElement("div");
  const component = mount((await import(url)).default, { target });
  try {
    await settle(); intersect(true); await settle();
    const before = target.querySelector("img").src;
    intersect(false); await settle();
    assert.equal(target.querySelector("img"), null);
    intersect(true); await settle();
    assert.equal(target.querySelector("img").src, before);
    assert.equal(requests.filter(([command]) => command === "get_steam_asset").length, 0);
  } finally { await unmount(component); delete globalThis.IntersectionObserver; }
});

test("visible library cover loads without requesting textual metadata", async () => {
  requests.length = 0;
  const intersect = mockVisibility();
  const source = `<script>import ArtworkTile from "./src/lib/components/ui/ArtworkTile.svelte";</script><ul><ArtworkTile steamAppId={400} monogram="P">Portal</ArtworkTile></ul>`;
  const url = dataModule(await resolveImports(compile(source, { generate: "client" }).js.code, "fixture.svelte"));
  const target = document.createElement("div");
  document.body.append(target);
  const component = mount((await import(url)).default, { target });
  try {
    await settle();
    assert.equal(requests.length, 0, "offscreen covers must remain lazy");
    intersect(true);
    await settle();
    assert.equal(requests.filter(([command]) => command === "get_steam_details").length, 0);
    assert.ok(requests.some(([command, args]) => command === "get_steam_asset" && args.steamAppId === 400 && args.asset === "hero_blur"));
    assert.match(target.querySelector("img")?.src ?? "", /^blob:/);
    assert.equal(requests.find(([command]) => command === "get_steam_asset")[1].origin, "visible");
    await settle();
    assert.match(target.querySelector("img")?.src ?? "", /^blob:/);
  } finally {
    await unmount(component);
    target.remove();
    delete globalThis.IntersectionObserver;
  }
});

test("stale artwork stays visible during refresh and is replaced when ready", async () => {
  const { default: SteamArtwork } = await import(await moduleUrl("src/lib/features/library/SteamArtwork.svelte"));
  const calls = [];
  let completeRefresh;
  globalThis.artworkInvoke = (command, args) => {
    calls.push(args);
    if (args.policy === "refresh_if_expired") return new Promise(resolve => { completeRefresh = resolve; });
    return Promise.resolve(artworkPacket({ bytes: [1], contentType: "image/webp", stale: true, cacheWarning: null, refreshAfter: 0 }));
  };
  const target = document.createElement("div");
  const component = mount(SteamArtwork, { target, props: { steamAppId: 501, asset: "hero" } });
  try {
    await settle();
    const oldUrl = target.querySelector("img").src;
    const images = await import(await moduleUrl("src/lib/services/steam-details.ts"));
    const opening = images.refreshSteamImagesOnOpen(501, { requestId: "open-501", origin: "visible", release() {} });
    await settle();
    assert.equal(calls.length, 2);
    assert.equal(calls[1].policy, "refresh_if_expired");
    await settle();
    assert.equal(target.querySelector("img").src, oldUrl);
    completeRefresh(artworkPacket({ bytes: [2], contentType: "image/webp", stale: false, cacheWarning: null, refreshAfter: Date.now() + 120 * 3600000 }));
    await opening; await settle();
    assert.notEqual(target.querySelector("img").src, oldUrl);
    assert.equal(calls.length, 2);
  } finally { await unmount(component); }
});

test("failed background refresh preserves the cached cover", async () => {
  const { default: SteamArtwork } = await import(await moduleUrl("src/lib/features/library/SteamArtwork.svelte"));
  globalThis.artworkInvoke = (command, args) => args.policy === "refresh_if_expired"
    ? Promise.reject(new Error("offline"))
    : Promise.resolve(artworkPacket({ bytes: [1], contentType: "image/webp", stale: true, cacheWarning: null }));
  const target = document.createElement("div");
  const component = mount(SteamArtwork, { target, props: { steamAppId: 502, asset: "hero" } });
  try {
    await settle();
    assert.match(target.querySelector("img").src, /^blob:/);
    const images = await import(await moduleUrl("src/lib/services/steam-details.ts"));
    await assert.rejects(images.refreshSteamImagesOnOpen(502, { requestId: "open-502", origin: "visible", release() {} }));
    await settle(); assert.match(target.textContent, /offline/);
  } finally { await unmount(component); }
});

test("game icons prioritize custom artwork, fall back to Steam client icons and reset without EXE extraction", async () => {
  const { default: GameIcon } = await import(await moduleUrl("src/lib/features/library/GameIcon.svelte"));
  const artwork = await import(await moduleUrl("src/lib/services/game-artwork.ts"));
  const game = { id: "custom-icon", name: "Portal", steamAppId: 7140, executablePath: "/games/game.exe" };
  let custom = true;
  let resolveCustom;
  requests.length = 0;
  globalThis.artworkInvoke = (command, args) => {
    requests.push([command, args]);
    if (command === "get_game_icon") return new Promise(resolve => { resolveCustom = resolve; });
    if (command === "reset_game_icon") { custom = false; return Promise.resolve(); }
    assert.equal(command, "get_steam_asset");
    assert.equal(args.asset, "client_icon");
    return Promise.resolve(artworkPacket({ bytes: [2], contentType: "image/png", stale: false, cacheWarning: null }));
  };
  const target = document.createElement("div");
  const component = mount(GameIcon, { target, props: { game } });
  try {
    await settle();
    assert.deepEqual(requests.map(([command]) => command), ["get_game_icon"], "wait for custom artwork before requesting a fallback");
    resolveCustom(artworkPacket({ bytes: [1], contentType: "image/png" }));
    await settle();
    const customUrl = target.querySelector("img").src;
    assert.match(customUrl, /^blob:/);
    assert.equal(target.querySelector("img").draggable, false);
    assert.equal(requests.length, 1);
    await artwork.resetGameIcon(game.id);
    await settle();
    assert.equal(custom, false);
    resolveCustom(new ArrayBuffer(0));
    await settle();
    assert.ok(requests.some(([command, args]) => command === "get_steam_asset" && args.asset === "client_icon"));
    assert.notEqual(target.querySelector("img").src, customUrl);
  } finally { await unmount(component); }
});

test("library renders repeated Steam diagnostics and stays usable after refresh", async () => {
  const games = writable({ data: [], status: "ready", error: null });
  games.load = async () => {};
  const steamLibrary = writable({ importing: false, error: null, importResult: null });
  globalThis.libraryCrashFixture = { games, steamLibrary };
  const storeImport = `import { writable } from "${import.meta.resolve("svelte/store")}";`;
  const { load: libraryModuleUrl } = createModuleLoader({ ...mocks,
    "src/lib/stores/games": dataModule("export const games = globalThis.libraryCrashFixture.games;"),
    "src/lib/stores/steam-library": dataModule("export const steamLibrary = globalThis.libraryCrashFixture.steamLibrary; export const importSteamLibrary = async () => {};"),
    "src/lib/stores/settings": dataModule(storeImport + 'export const settings = writable({ data: { syncSteamGames: true } });'),
    "src/lib/stores/library-ui": dataModule(storeImport + 'export const addGameDialogOpen = writable(false), libraryPortrait = writable(false), libraryQuery = writable(""), libraryView = writable({ mode: "grid", sort: "name", descending: false, coverScale: 100, favoritesOnly: false, playStatus: null }); export const previewLibraryView = () => {}, updateLibraryView = async () => {};'),
    "src/lib/stores/library-organization": dataModule(storeImport + 'export const libraryOrganization = writable({ status: "ready", data: { games: [], collections: [] }, error: null }); libraryOrganization.load = async () => {}; export const organizationByGame = writable(new Map()); export const setFavorite = async () => {}, setPlayStatus = async () => {}, setCollections = async () => {}, addCollection = async () => "", renameExistingCollection = async () => {}, removeCollection = async () => {}, moveCollection = async () => {};'),
    "src/lib/stores/launch": dataModule(storeImport + "export const launchError = writable(null), launchStateByGame = writable(new Map());"),
    "src/lib/stores/playtime": dataModule(storeImport + "export const playtime = writable({data:[]}); playtime.load = async () => {};"),
    "src/lib/stores/navigation": dataModule(storeImport + "export const openGame = () => {}, activeSection = writable(\"library\"), selectedGameId = writable(null);"),
    "src/lib/features/library/GameCard.svelte": dataModule(await resolveImports(compile('<script>let { game } = $props();</script><li>{game.name}</li>', { generate: "client" }).js.code, "card-fixture.svelte")),
    "src/lib/features/library/AddGameDialog.svelte": dataModule("export default () => {};"),
  });
  const { default: LibraryView } = await import(await libraryModuleUrl("src/lib/features/library/LibraryView.svelte"));
  const { titleBarContent } = await import(await libraryModuleUrl("src/lib/stores/title-bar.ts"));
  const target = document.createElement("div");
  document.body.append(target);
  let component;
  try {
    const warning = "ignored a Steam app without verified game type";
    steamLibrary.set({ importing: false, error: null, importResult: { diagnostics: [warning, warning] } });
    component = mount(LibraryView, { target });
    await settle();
    assert.equal(target.querySelectorAll('[aria-label="Diagnostica Steam"] li').length, 2);
    assert.equal(get(titleBarContent), null, "the view controls wait for games");
    games.set({ data: [{ id: "portal", name: "Portal", steamAppId: 400, steamInstallPath: "C:\\Steam\\Portal" }], status: "ready", error: null });
    steamLibrary.set({ importing: false, error: null, importResult: { diagnostics: [warning, warning, warning] } });
    await settle();
    target.querySelector('button[aria-expanded="false"]').click();
    await settle();
    assert.equal(target.querySelectorAll('[aria-label="Diagnostica Steam"] li').length, 3);
    assert.ok(get(titleBarContent)?.start, "the view controls move into the title bar");
    assert.match(target.textContent, /Portal/);
    steamLibrary.set({ importing: false, error: null, importResult: { diagnostics: [] } });
    await settle();
    assert.equal(target.querySelector('[aria-label="Diagnostica Steam"]'), null);
    assert.match(target.textContent, /Portal/);
  } finally {
    if (component) await unmount(component);
    target.remove();
  }
  assert.equal(get(titleBarContent), null);
});

test("Store row releases metadata demand as soon as it leaves view", async () => {
  let detailsResolve;
  globalThis.cancelledMetadata = [];
  requests.length = 0;
  globalThis.artworkInvoke = (command, args) => {
    requests.push([command, args]);
    if (command === "get_steam_details") return new Promise(resolve => { detailsResolve = resolve; });
    if (command === "get_steam_asset") return Promise.resolve(artworkPacket({ bytes: [1], contentType: "image/png", stale: false, cacheWarning: null }));
    return Promise.resolve();
  };
  const intersect = mockVisibility();
  const { default: StoreGameCard } = await import(await moduleUrl("src/lib/features/store/StoreGameCard.svelte"));
  const target = document.createElement("ul"); document.body.append(target);
  const component = mount(StoreGameCard, { target, props: { steamAppId: 824, name: "Portal", status: { availability: "unavailable", entry: null }, onOpen() {} } });
  try {
    await settle(); intersect(true); await settle();
    const metadata = requests.find(([command, args]) => command === "get_steam_details" && args.steamAppId === 824);
    assert.ok(metadata, "visible row starts metadata");
    intersect(false); await settle();
    assert.ok(globalThis.cancelledMetadata.includes(metadata[1].requestId), "offscreen row must release native metadata demand");
    detailsResolve({ details: null, cachedAt: null, stale: false }); await settle();
  } finally {
    await unmount(component); target.remove(); delete globalThis.IntersectionObserver; delete globalThis.cancelledMetadata;
  }
});

test("offscreen library cards release cached branding as well as their covers", async () => {
  const calls = [];
  globalThis.artworkInvoke = (command, args) => {
    calls.push([command, args]);
    return Promise.resolve(artworkPacket({ bytes: [1], contentType: "image/png", stale: false, cacheWarning: null }));
  };
  const images = await import(await moduleUrl("src/lib/services/steam-details.ts"));
  const logo = await images.loadSteamImage({ steamAppId: 7998, asset: "logo", fallbackAsset: null, index: null, full: false });
  calls.length = 0;
  const intersect = mockVisibility();
  const { default: GameCard } = await import(await moduleUrl("src/lib/features/library/GameCard.svelte"));
  const target = document.createElement("div");
  const component = mount(GameCard, { target, props: { game: { id: "cached-branding", name: "Portal", steamAppId: 7998 }, onOpen() {} } });
  try {
    await settle();
    assert.equal(target.querySelectorAll("img").length, 0);
    intersect(true); await settle();
    assert.ok([...target.querySelectorAll("img")].some(image => image.src === logo.url));
    intersect(false); await settle();
    assert.equal(target.querySelectorAll("img").length, 0);
    intersect(true); await settle();
    assert.ok([...target.querySelectorAll("img")].some(image => image.src === logo.url));
    assert.equal(calls.filter(([command, args]) => command === "get_steam_asset" && args.asset === "logo").length, 0);
  } finally { await unmount(component); delete globalThis.IntersectionObserver; }
});

test("outgoing page preserves its cached image after demand stops", async () => {
  globalThis.pageArtworkActive = writable(true);
  const calls = [];
  globalThis.artworkInvoke = (command, args) => {
    calls.push([command, args]);
    return Promise.resolve(artworkPacket({ bytes: [1], contentType: "image/png", stale: false, cacheWarning: null }));
  };
  const source = `<script>import ArtworkScope from "./src/lib/components/ui/ArtworkScope.svelte"; import SteamArtwork from "./src/lib/features/library/SteamArtwork.svelte"; const active = globalThis.pageArtworkActive;</script><ArtworkScope active={$active}><SteamArtwork steamAppId={7901} asset="header" caption={false}/></ArtworkScope>`;
  const url = dataModule(await resolveImports(compile(source, { generate: "client" }).js.code, "fixture.svelte"));
  const target = document.createElement("div");
  const component = mount((await import(url)).default, { target });
  try {
    await settle(); const before = target.querySelector("img").src;
    globalThis.pageArtworkActive.set(false); await settle();
    assert.equal(target.querySelector("img").src, before);
    assert.equal(calls.filter(([command]) => command === "get_steam_asset").length, 1);
  } finally { await unmount(component); }
});

test("outgoing page cancels a pending image before unmount", async () => {
  globalThis.pageArtworkActive = writable(true);
  globalThis.cancelledMetadata = [];
  let complete;
  globalThis.artworkInvoke = () => new Promise(resolve => { complete = resolve; });
  const source = `<script>import ArtworkScope from "./src/lib/components/ui/ArtworkScope.svelte"; import SteamArtwork from "./src/lib/features/library/SteamArtwork.svelte"; const active = globalThis.pageArtworkActive;</script><ArtworkScope active={$active}><SteamArtwork steamAppId={7902} asset="header" caption={false}/></ArtworkScope>`;
  const url = dataModule(await resolveImports(compile(source, { generate: "client" }).js.code, "pending-fixture.svelte"));
  const component = mount((await import(url)).default, { target: document.createElement("div") });
  try {
    await settle(); assert.equal(typeof complete, "function");
    globalThis.pageArtworkActive.set(false); await settle();
    assert.equal(globalThis.cancelledMetadata.length, 1);
  } finally {
    complete(artworkPacket({ bytes: [1], contentType: "image/png", stale: false, cacheWarning: null }));
    await settle(); await unmount(component); delete globalThis.cancelledMetadata;
  }
});

test("sidebar continues observing after its icon becomes visible", async () => {
  let disconnects = 0;
  const intersect = mockVisibility(() => { disconnects++; });
  const { default: Item } = await import(await moduleUrl("src/lib/components/layout/SidebarGameItem.svelte"));
  const component = mount(Item, { target: document.createElement("ul"), props: { game: { id: "observer", name: "Manual", steamAppId: null }, expanded: false } });
  try {
    await settle(); const initial = disconnects;
    intersect(true); await settle();
    assert.equal(disconnects, initial, "Visibility changes must not disconnect the viewport observer");
    intersect(false); await settle();
  } finally { await unmount(component); delete globalThis.IntersectionObserver; }
});

let instrumentedSequence = 0;

async function createInstrumentedArtworkLoader() {
  const baseLoader = createModuleLoader(mocks);
  const realUrl = await baseLoader.load("src/lib/services/steam-details.ts");
  const realImages = await import(realUrl);
  const events = { retains: [], releases: [], peeks: [] };
  globalThis.instrumentedSteamDetails = { realImages, events };
  const wrapper = dataModule(`
    // instrumented ${++instrumentedSequence}
    const { realImages, events } = globalThis.instrumentedSteamDetails;
    export const steamImageRevision = realImages.steamImageRevision;
    export const acquireSteamImage = realImages.acquireSteamImage;
    export const subscribeSteamImage = realImages.subscribeSteamImage;
    export const loadSteamImage = realImages.loadSteamImage;
    export const refreshSteamImages = realImages.refreshSteamImages;
    export const refreshSteamImagesOnOpen = realImages.refreshSteamImagesOnOpen;
    export const setArtworkDisplayWidth = realImages.setArtworkDisplayWidth;
    export const getSteamDetails = realImages.getSteamDetails;
    export function peekSteamImage(request) {
      events.peeks.push({ steamAppId: request.steamAppId, asset: request.asset });
      return realImages.peekSteamImage(request);
    }
    export function retainSteamImage(request) {
      const retained = realImages.retainSteamImage(request);
      if (!retained) return undefined;
      events.retains.push({ steamAppId: request.steamAppId, asset: request.asset, url: retained.url });
      let released = false;
      return {
        ...retained,
        release() {
          if (released) return;
          released = true;
          events.releases.push({ steamAppId: request.steamAppId, asset: request.asset, url: retained.url });
          retained.release();
        },
      };
    }
  `);
  const loader = createModuleLoader({ ...mocks, "src/lib/services/steam-details": wrapper });
  const { default: SteamArtwork } = await import(await loader.load("src/lib/features/library/SteamArtwork.svelte"));
  return { SteamArtwork, images: realImages, events, cleanup: () => { delete globalThis.instrumentedSteamDetails; } };
}

test("publishing an unrelated asset does not release or re-retain another SteamArtwork lease", async () => {
  const waiting = new Map();
  globalThis.artworkInvoke = (command, args) => {
    if (command !== "get_steam_asset") return Promise.resolve({ cacheWarning: null });
    if (args.steamAppId === 8302 && args.policy === "cache_or_fetch") {
      return new Promise(resolve => waiting.set(8302, resolve));
    }
    return Promise.resolve(artworkPacket({ bytes: [args.steamAppId % 255], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: Date.now() + 60_000 }));
  };
  const { SteamArtwork, images, events, cleanup } = await createInstrumentedArtworkLoader();
  const targetA = document.createElement("div");
  const targetB = document.createElement("div");
  const first = mount(SteamArtwork, { target: targetA, props: { steamAppId: 8301, asset: "hero" } });
  const second = mount(SteamArtwork, { target: targetB, props: { steamAppId: 8302, asset: "hero" } });
  try {
    await settle();
    const urlA = targetA.querySelector("img").src;
    const retainsBefore = events.retains.filter(item => item.steamAppId === 8301).length;
    const releasesBefore = events.releases.filter(item => item.steamAppId === 8301).length;
    const peeksBefore = events.peeks.filter(item => item.steamAppId === 8301).length;

    waiting.get(8302)(artworkPacket({ bytes: [2], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: Date.now() + 60_000 }));
    await images.loadSteamImage({ steamAppId: 8303, asset: "hero", fallbackAsset: null, index: null, full: false });
    await settle();

    assert.equal(targetA.querySelector("img").src, urlA);
    assert.ok(targetB.querySelector("img"));
    assert.equal(events.retains.filter(item => item.steamAppId === 8301).length, retainsBefore, "unrelated publishes must not re-retain A");
    assert.equal(events.releases.filter(item => item.steamAppId === 8301).length, releasesBefore, "unrelated publishes must not release A's lease");
    assert.equal(events.peeks.filter(item => item.steamAppId === 8301).length, peeksBefore, "unrelated publishes must not recompute A's cached peek");

    await images.refreshSteamImages(8301);
    await settle();
    assert.notEqual(targetA.querySelector("img").src, urlA);
    assert.equal(events.releases.filter(item => item.steamAppId === 8301 && item.url === urlA).length, 1);
  } finally {
    await unmount(first);
    await unmount(second);
    cleanup();
  }
});

test("switching SteamArtwork props A -> B -> A reuses the cached image without refetch", async () => {
  const calls = [];
  globalThis.artworkInvoke = (command, args) => {
    calls.push([command, args]);
    return Promise.resolve(artworkPacket({ bytes: [args.steamAppId % 255], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: Date.now() + 60_000 }));
  };
  globalThis.switchableAppId = writable(8401);
  const source = `<script>import SteamArtwork from "./src/lib/features/library/SteamArtwork.svelte"; const appId = globalThis.switchableAppId;</script><SteamArtwork steamAppId={$appId} asset="hero" caption={false} />`;
  const url = dataModule(await resolveImports(compile(source, { generate: "client" }).js.code, "switch-fixture.svelte"));
  const target = document.createElement("div");
  const component = mount((await import(url)).default, { target });
  try {
    await settle();
    const urlA = target.querySelector("img").src;
    assert.equal(calls.filter(([, args]) => args.steamAppId === 8401).length, 1);

    globalThis.switchableAppId.set(8402);
    await settle();
    const urlB = target.querySelector("img").src;
    assert.notEqual(urlB, urlA);
    assert.equal(calls.filter(([, args]) => args.steamAppId === 8402).length, 1);

    globalThis.switchableAppId.set(8401);
    await settle();
    assert.equal(target.querySelector("img").src, urlA);
    assert.equal(calls.filter(([, args]) => args.steamAppId === 8401).length, 1, "returning to A must reuse the cached entry without refetch");
  } finally {
    await unmount(component);
    delete globalThis.switchableAppId;
  }
});

test("SteamArtwork updates on fallback refresh, recovers to primary, and ignores later fallback refreshes", async () => {
  let heroMissing = true;
  const heroRefreshAfter = Date.now() + 60_000;
  globalThis.artworkInvoke = (command, args) => {
    if (command !== "get_steam_asset") return Promise.resolve({ cacheWarning: null });
    if (args.steamAppId === 8501 && args.asset === "hero") {
      if (heroMissing) return Promise.reject(new Error("missing hero"));
      return Promise.resolve(artworkPacket({ bytes: [9], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: heroRefreshAfter }));
    }
    return Promise.resolve(artworkPacket({ bytes: [3], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: Date.now() + 60_000 }));
  };
  const { SteamArtwork, images, events, cleanup } = await createInstrumentedArtworkLoader();
  const target = document.createElement("div");
  const component = mount(SteamArtwork, { target, props: { steamAppId: 8501, asset: "hero", fallbackAsset: "header" } });
  try {
    await settle();
    const fallbackUrl1 = target.querySelector("img").src;
    assert.match(fallbackUrl1, /^blob:/);

    await images.refreshSteamImages(8501);
    await settle();
    const fallbackUrl2 = target.querySelector("img").src;
    assert.notEqual(fallbackUrl2, fallbackUrl1, "refreshing the active fallback target must update the component");

    heroMissing = false;
    await images.refreshSteamImages(8501);
    await settle();
    const heroUrl = target.querySelector("img").src;
    assert.notEqual(heroUrl, fallbackUrl2, "recovering the primary asset must switch away from the fallback");

    const retainsAfterRecovery = events.retains.filter(item => item.steamAppId === 8501 && item.asset === "hero").length;
    const releasesAfterRecovery = events.releases.filter(item => item.steamAppId === 8501 && item.asset === "hero").length;

    await images.refreshSteamImagesOnOpen(8501, { requestId: "open-8501", origin: "visible", release() {} });
    await settle();
    assert.equal(target.querySelector("img").src, heroUrl);
    assert.equal(events.retains.filter(item => item.steamAppId === 8501 && item.asset === "hero").length, retainsAfterRecovery);
    assert.equal(events.releases.filter(item => item.steamAppId === 8501 && item.asset === "hero").length, releasesAfterRecovery);
  } finally {
    await unmount(component);
    cleanup();
  }
});

test("SteamArtwork decode failure ignores unrelated publishes and displays a newly published replacement URL", async () => {
  globalThis.artworkInvoke = (command, args) => {
    if (command !== "get_steam_asset") return Promise.resolve({ cacheWarning: null });
    return Promise.resolve(artworkPacket({ bytes: [args.steamAppId % 255], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: Date.now() + 60_000 }));
  };
  const { default: SteamArtwork } = await import(await moduleUrl("src/lib/features/library/SteamArtwork.svelte"));
  const images = await import(await moduleUrl("src/lib/services/steam-details.ts"));
  const target = document.createElement("div");
  const component = mount(SteamArtwork, { target, props: { steamAppId: 8601, asset: "hero", alt: "Portal" } });
  try {
    await settle();
    const rejectedUrl = target.querySelector("img").src;
    target.querySelector("img").dispatchEvent(new Event("error"));
    await settle();
    assert.equal(target.querySelector("img"), null);

    await images.loadSteamImage({ steamAppId: 8602, asset: "hero", fallbackAsset: null, index: null, full: false });
    await settle();
    assert.equal(target.querySelector("img"), null, "unrelated asset publishes must not retry the rejected URL");

    await images.refreshSteamImages(8601);
    await settle();
    const replacement = target.querySelector("img");
    assert.ok(replacement, "a newly published URL for the same asset must replace the failed image");
    assert.notEqual(replacement.src, rejectedUrl);
  } finally { await unmount(component); }
});

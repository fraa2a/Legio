import assert from "node:assert/strict";
import { test } from "node:test";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";
const { load } = createModuleLoader({ "src/lib/i18n": dataModule("export const t = s => s;"), "@tauri-apps/api/core": dataModule("export const invoke = (...args) => globalThis.workInvoke(...args);") });
test("releasing a consumer cancels exactly once", async () => {
  const calls = []; globalThis.workInvoke = async (...args) => { calls.push(args); };
  const { createArtworkWork } = await import(await load("src/lib/services/artwork-work.ts"));
  const work = createArtworkWork(42, "visible"); work.release(); work.release();
  assert.deepEqual(calls, [["cancel_artwork_request", { requestId: work.requestId }]]);
});
let fixtureId = 0;
const selectionFixture = async invoke => {
  const id = ++fixtureId;
  const { writable } = await import("svelte/store");
  globalThis.selectionGames = writable({ data: [{ id: "library-game", steamAppId: 200 }] });
  globalThis.selectionStore = writable(null); globalThis.selectionLibrary = writable(null); globalThis.selectionSection = writable("store");
  globalThis.workInvoke = invoke;
  const loader = createModuleLoader({
    "@tauri-apps/api/core": dataModule("export const invoke = (...args) => globalThis.workInvoke(...args);"),
    "src/lib/stores/games.ts": dataModule(`export const games = globalThis.selectionGames; // ${id}`),
    "src/lib/stores/navigation.ts": dataModule(`export const selectedStoreGame = globalThis.selectionStore; export const selectedGameId = globalThis.selectionLibrary; export const activeSection = globalThis.selectionSection; // ${id}`),
  });
  return import(await loader.load("src/lib/services/artwork-work.ts"));
};
const settle = () => new Promise(resolve => setImmediate(resolve));
test("selection_is_declared_before_page_mount", async () => {
  const calls = []; const service = await selectionFixture(async (command, args) => { if (command === "set_artwork_game") calls.push(args.steamAppId); });
  const stop = service.startArtworkSelectionTracking(); await settle();
  globalThis.selectionStore.set({ steamAppId: 100, name: "Selected game" }); await settle();
  assert.deepEqual(calls, [null, 100]);
  globalThis.selectionSection.set("library"); globalThis.selectionLibrary.set("library-game"); await settle();
  assert.equal(calls.at(-1), 200); stop(); await settle(); assert.equal(calls.at(-1), null);
});
test("rapid_selection_delivers_latest_native_target", async () => {
  const calls = []; const acknowledgements = [];
  const service = await selectionFixture((command, args) => {
    if (command !== "set_artwork_game") return Promise.resolve();
    calls.push(args.steamAppId); return new Promise(resolve => acknowledgements.push(resolve));
  });
  const stop = service.startArtworkSelectionTracking(); acknowledgements.shift()(); await settle();
  globalThis.selectionStore.set({ steamAppId: 100 }); globalThis.selectionStore.set({ steamAppId: 101 }); globalThis.selectionStore.set({ steamAppId: 102 });
  assert.deepEqual(calls, [null, 100]); acknowledgements.shift()(); await settle(); assert.deepEqual(calls, [null, 100, 102]);
  acknowledgements.shift()(); await settle(); stop(); acknowledgements.shift()(); await settle();
});

const loadVisibility = async () => (await import(await load("src/lib/utils/visibility.ts"))).observeVisibility;

function setObserver(t, observer) {
  const original = Object.getOwnPropertyDescriptor(globalThis, "IntersectionObserver");
  globalThis.IntersectionObserver = observer;
  t.after(() => {
    if (original) Object.defineProperty(globalThis, "IntersectionObserver", original);
    else delete globalThis.IntersectionObserver;
  });
}

function mockObservers(t) {
  const observers = [];
  setObserver(t, class {
    observed = new Set();
    unobserved = [];
    disconnects = 0;

    constructor(notify, { rootMargin }) {
      this.notify = notify;
      this.margin = rootMargin;
      observers.push(this);
    }

    observe(node) { this.observed.add(node); }
    unobserve(node) { this.unobserved.push(node); this.observed.delete(node); }
    disconnect() { this.disconnects++; this.observed.clear(); }
  });
  return observers;
}

test("ten nodes share one observer", async t => {
  const observers = mockObservers(t);
  const observeVisibility = await loadVisibility();
  const nodes = Array.from({ length: 10 }, () => ({}));
  const cleanups = nodes.map(node => observeVisibility(node, assert.fail, "100px"));
  assert.equal(observers.length, 1);
  assert.deepEqual([...observers[0].observed], nodes);
  cleanups.forEach(cleanup => cleanup());
});

test("margins keep separate observers", async t => {
  const observers = mockObservers(t);
  const observeVisibility = await loadVisibility();
  const first = {};
  const second = {};
  const stopFirst = observeVisibility(first, assert.fail, "10px");
  const stopSecond = observeVisibility(second, assert.fail, "20px");
  assert.deepEqual(observers.map(observer => observer.margin), ["10px", "20px"]);
  assert.deepEqual([...observers[0].observed], [first]);
  assert.deepEqual([...observers[1].observed], [second]);
  stopFirst();
  assert.equal(observers[1].disconnects, 0);
  stopSecond();
});

test("intersection releases only its target", async t => {
  const observers = mockObservers(t);
  const observeVisibility = await loadVisibility();
  const first = {};
  const second = {};
  const calls = [];
  const stopFirst = observeVisibility(first, visible => calls.push([first, visible]), "30px");
  const stopSecond = observeVisibility(second, visible => calls.push([second, visible]), "30px");
  const [observer] = observers;
  observer.notify([{ target: first, isIntersecting: false }, { target: second, isIntersecting: true }]);
  assert.deepEqual(calls, [[second, true]]);
  assert.deepEqual(observer.unobserved, [second]);
  assert.deepEqual([...observer.observed], [first]);
  assert.equal(observer.disconnects, 0);
  observer.notify([{ target: second, isIntersecting: true }, { target: first, isIntersecting: true }]);
  assert.deepEqual(calls, [[second, true], [first, true]]);
  assert.deepEqual(observer.unobserved, [second, first]);
  assert.equal(observer.disconnects, 1);
  const stopNext = observeVisibility(first, assert.fail, "30px");
  assert.equal(observers.length, 2);
  stopFirst();
  stopSecond();
  assert.equal(observer.disconnects, 1);
  assert.deepEqual([...observers[1].observed], [first]);
  stopNext();
});

test("last cleanup evicts the observer", async t => {
  const observers = mockObservers(t);
  const observeVisibility = await loadVisibility();
  const first = {};
  const second = {};
  const stopFirst = observeVisibility(first, assert.fail, "40px");
  const stopSecond = observeVisibility(second, assert.fail, "40px");
  const [observer] = observers;
  stopFirst();
  stopFirst();
  assert.deepEqual(observer.unobserved, [first]);
  assert.equal(observer.disconnects, 0);
  stopSecond();
  assert.deepEqual(observer.unobserved, [first, second]);
  assert.equal(observer.disconnects, 1);
  observer.notify([{ target: second, isIntersecting: true }]);
  const stopNext = observeVisibility(second, assert.fail, "40px");
  assert.equal(observers.length, 2);
  stopNext();
});

test("continuous nodes share the default observer", async t => {
  const observers = mockObservers(t);
  const observeVisibility = await loadVisibility();
  const oneShot = {};
  const continuous = {};
  const calls = [];
  const stopOnce = observeVisibility(oneShot, visible => calls.push([oneShot, visible]));
  const stopContinuous = observeVisibility(continuous, visible => calls.push([continuous, visible]), false);
  assert.equal(observers.length, 1);
  const [observer] = observers;
  observer.notify([{ target: continuous, isIntersecting: true }, { target: oneShot, isIntersecting: true }]);
  observer.notify([{ target: continuous, isIntersecting: false }]);
  assert.deepEqual(calls, [[continuous, true], [oneShot, true], [continuous, false]]);
  assert.deepEqual(observer.unobserved, [oneShot]);
  stopOnce();
  stopContinuous();
  assert.equal(observer.disconnects, 1);
});

test("fallback is synchronous", async t => {
  setObserver(t, undefined);
  const observeVisibility = await loadVisibility();
  const calls = [];
  const stop = observeVisibility({}, visible => calls.push(visible), "50px");
  assert.deepEqual(calls, [true]);
  stop();
  assert.deepEqual(calls, [true]);
});

import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "HTMLElement", "HTMLMediaElement", "Element", "customElements", "Node", "Text", "Comment", "Event", "MutationObserver"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
globalThis.ResizeObserver = class { observe() {} disconnect() {} };
let focused = true;
let visible = true;
let minimized = false;
let focusChanged;
let resized;
let hiddenChanged;
let removed = 0;
const registered = { focus: 0, resize: 0, hidden: 0 };
const queries = { focus: 0, visible: 0, minimized: 0 };
globalThis.activityWindow = {
  isFocused: async () => { queries.focus++; return focused; },
  isVisible: async () => { queries.visible++; return visible; },
  isMinimized: async () => { queries.minimized++; return minimized; },
  onFocusChanged: async (listener) => { registered.focus++; focusChanged = listener; return () => removed++; },
  onResized: async (listener) => { registered.resize++; resized = listener; return () => removed++; },
  listen: async (event, listener) => {
    assert.equal(event, "legio:window-hidden");
    registered.hidden++;
    hiddenChanged = listener;
    return () => removed++;
  },
  hide: async () => { visible = false; },
  minimize: async () => { minimized = true; },
};
const { load } = createModuleLoader({
  "@tauri-apps/api/window": dataModule("export const getCurrentWindow = () => globalThis.activityWindow;"),
});
const activity = await import(await load("src/lib/services/window.ts"));
const media = await import(await load("src/lib/services/media-playback.ts"));
const { windowActive, windowVisible } = await import(await load("src/lib/stores/window-activity.ts"));
const settle = () => new Promise((resolve) => setImmediate(resolve));

function holdVisibilityRead(t) {
  const { promise, resolve } = Promise.withResolvers();
  const read = activityWindow.isVisible;
  t.mock.method(activityWindow, "isVisible", async () => {
    const result = await read();
    await promise;
    return result;
  }, { times: 1 });
  t.after(resolve);
  return resolve;
}

test("native focus, minimize and hide", async (t) => {
  const values = [];
  const stop = activity.onWindowActivity((value) => values.push(value));
  await settle();
  assert.equal(values.at(-1), true);
  focused = false;
  focusChanged({ payload: false });
  assert.equal(values.at(-1), false);
  focused = true;
  focusChanged({ payload: true });
  await settle();
  assert.equal(values.at(-1), true);
  await activity.minimizeWindow();
  assert.equal(values.at(-1), false);
  minimized = false;
  resized();
  await settle();
  assert.equal(values.at(-1), true);
  await activity.hideWindow();
  assert.equal(values.at(-1), false);
  visible = true;
  focusChanged({ payload: true });
  await settle();
  assert.equal(values.at(-1), true);
  const release = holdVisibilityRead(t);
  focusChanged({ payload: true });
  await settle();
  focused = false;
  focusChanged({ payload: false });
  release();
  await settle();
  assert.equal(values.at(-1), false, "a late query cannot undo a newer blur");
  stop();
  assert.equal(removed, 3);
});

test("stores share listeners and reads", async (t) => {
  focused = true;
  visible = true;
  minimized = false;
  const before = { ...registered };
  const removedBefore = removed;
  Object.assign(queries, { focus: 0, visible: 0, minimized: 0 });
  const release = holdVisibilityRead(t);
  const active = [];
  const shown = [];
  const stopVisible = windowVisible.subscribe((value) => shown.push(value));
  t.after(stopVisible);
  await settle();
  assert.deepEqual(queries, { focus: 0, visible: 1, minimized: 1 });
  const stopActive = windowActive.subscribe((value) => active.push(value));
  t.after(stopActive);
  release();
  await settle();
  assert.deepEqual(queries, { focus: 1, visible: 1, minimized: 1 });
  assert.deepEqual(registered, { focus: before.focus + 1, resize: before.resize + 1, hidden: before.hidden + 1 });
  assert.deepEqual(active, [false, true]);
  assert.deepEqual(shown, [false, true]);

  focused = false;
  focusChanged({ payload: false });
  window.dispatchEvent(new Event("blur"));
  await settle();
  assert.deepEqual(active, [false, true, false]);
  assert.deepEqual(shown, [false, true]);
  assert.deepEqual(queries, { focus: 1, visible: 2, minimized: 2 });

  const releaseBurst = holdVisibilityRead(t);
  focused = true;
  resized();
  focusChanged({ payload: true });
  window.dispatchEvent(new Event("focus"));
  await settle();
  assert.deepEqual(queries, { focus: 2, visible: 3, minimized: 3 });
  minimized = true;
  resized();
  resized();
  await settle();
  assert.deepEqual(queries, { focus: 2, visible: 3, minimized: 3 }, "no overlapping read");
  releaseBurst();
  await settle();
  assert.deepEqual(queries, { focus: 3, visible: 4, minimized: 4 }, "one follow-up reads the newer state");
  assert.deepEqual(active, [false, true, false]);
  assert.deepEqual(shown, [false, true, false]);

  stopActive();
  assert.equal(removed, removedBefore);
  minimized = false;
  resized();
  await settle();
  assert.equal(shown.at(-1), true);
  assert.deepEqual(queries, { focus: 3, visible: 5, minimized: 5 });
  hiddenChanged();
  stopVisible();
  assert.equal(removed, removedBefore + 3);
});

for (const [name, suspend] of [
  ["tray hide", () => hiddenChanged()],
  ["hide", () => activity.hideWindow()],
  ["minimize", () => activity.minimizeWindow()],
  ["document hidden", () => {
    Object.defineProperty(document, "hidden", { configurable: true, value: true });
    document.dispatchEvent(new Event("visibilitychange"));
  }],
]) {
  test(`${name} invalidates a late read`, async (t) => {
    focused = true;
    visible = true;
    minimized = false;
    t.after(() => { delete document.hidden; });
    const active = [];
    const shown = [];
    t.after(windowActive.subscribe((value) => active.push(value)));
    t.after(windowVisible.subscribe((value) => shown.push(value)));
    await settle();
    const release = holdVisibilityRead(t);
    resized();
    await settle();
    resized();
    const before = { ...queries };
    await suspend();
    release();
    await settle();
    assert.deepEqual(active, [false, true, false]);
    assert.deepEqual(shown, [false, true, false]);
    assert.deepEqual(queries, before, "inactivity cancels the queued refresh");
  });
}

test("query failures fall back independently", async (t) => {
  focused = true;
  visible = true;
  minimized = false;
  const active = [];
  const shown = [];
  t.after(windowActive.subscribe((value) => active.push(value)));
  t.after(windowVisible.subscribe((value) => shown.push(value)));
  await settle();
  const warnings = t.mock.method(console, "warn", () => {});
  for (const query of ["isFocused", "isVisible", "isMinimized"]) {
    t.mock.method(activityWindow, query, async () => { throw new Error("Unavailable"); }, { times: 1 });
    resized();
    await settle();
    assert.equal(active.at(-1), false);
    assert.equal(shown.at(-1), query === "isFocused");
    resized();
    await settle();
    assert.equal(active.at(-1), true);
    assert.equal(shown.at(-1), true);
  }
  assert.equal(warnings.mock.callCount(), 3);
  hiddenChanged();
});

test("pending listener registration is cleaned up", async () => {
  const before = removed;
  const values = [];
  activity.onWindowActivity((value) => values.push(value))();
  await settle();
  assert.equal(removed, before + 3);
  assert.deepEqual(values, []);
});

test("visible rendering stays active across focus loss and suspends only when hidden or minimized", async () => {
  focused = true;
  visible = true;
  minimized = false;
  const values = [];
  const stop = media.observeMediaPlayback((listener) => windowVisible.subscribe((value) => {
    values.push(value);
    listener(value);
  }));
  await settle();
  assert.equal(document.documentElement.dataset.motionPaused, "false");
  values.length = 0;
  for (let repeat = 0; repeat < 3; repeat++) {
    focused = false;
    focusChanged({ payload: false });
    window.dispatchEvent(new Event("blur"));
    await settle();
    assert.equal(document.documentElement.dataset.motionPaused, "false");
    focused = true;
    focusChanged({ payload: true });
    window.dispatchEvent(new Event("focus"));
    await settle();
  }
  assert.ok(values.every(Boolean), "focus changes must never pause the visible renderer");
  await activity.minimizeWindow();
  assert.equal(document.documentElement.dataset.motionPaused, "true");
  minimized = false;
  resized();
  await settle();
  assert.equal(document.documentElement.dataset.motionPaused, "false");
  visible = false;
  hiddenChanged();
  assert.equal(document.documentElement.dataset.motionPaused, "true");
  visible = true;
  focused = false;
  focusChanged({ payload: false });
  await settle();
  assert.equal(document.documentElement.dataset.motionPaused, "false", "visible restoration does not require focus");
  focusChanged({ payload: true });
  await activity.hideWindow();
  await settle();
  assert.equal(document.documentElement.dataset.motionPaused, "true", "a late visibility query cannot undo hiding");
  visible = true;
  Object.defineProperty(document, "hidden", { configurable: true, value: true });
  document.dispatchEvent(new Event("visibilitychange"));
  await settle();
  assert.equal(document.documentElement.dataset.motionPaused, "true");
  Object.defineProperty(document, "hidden", { configurable: true, value: false });
  document.dispatchEvent(new Event("visibilitychange"));
  await settle();
  assert.equal(document.documentElement.dataset.motionPaused, "false");
  stop();
  assert.equal(document.documentElement.dataset.motionPaused, undefined);
});

test("only previously playing media resumes and autoplay while inactive is paused", async () => {
  let change;
  let stopped = false;
  const videos = [document.createElement("video"), document.createElement("video")];
  const states = [{ paused: false, plays: 0 }, { paused: true, plays: 0 }];
  for (let index = 0; index < videos.length; index++) {
    const video = videos[index];
    const state = states[index];
    Object.defineProperty(video, "paused", { get: () => state.paused });
    video.pause = () => { state.paused = true; };
    video.play = async () => { state.paused = false; state.plays++; video.dispatchEvent(new Event("play")); };
    document.body.append(video);
  }
  const stop = media.observeMediaPlayback((listener) => { change = listener; listener(false); return () => { stopped = true; }; });
  assert.equal(states[0].paused, true);
  change(true);
  assert.deepEqual(states.map((state) => state.plays), [1, 0]);
  change(false);
  await videos[1].play();
  assert.equal(states[1].paused, true);
  change(true);
  assert.deepEqual(states.map((state) => state.plays), [2, 2]);
  assert.equal(document.documentElement.dataset.motionPaused, "false");
  stop();
  assert.equal(stopped, true);
  for (const video of videos) video.remove();
});

test("particles cancel frames while inactive and resume with the retained canvas", async () => {
  const { writable } = await import("svelte/store");
  const { mount, unmount, flushSync } = await import("svelte");
  const { compile } = await import("svelte/compiler");
  let draws = 0;
  dom.window.HTMLCanvasElement.prototype.getContext = () => ({
    clearRect() { draws++; }, setTransform() {}, beginPath() {}, moveTo() {}, lineTo() {}, stroke() {}, arc() {}, fill() {},
  });
  const frames = new Map();
  let sequence = 0;
  globalThis.requestAnimationFrame = (callback) => { frames.set(++sequence, callback); return sequence; };
  globalThis.cancelAnimationFrame = (id) => frames.delete(id);
  const source = '<script>import Background from "./src/lib/components/layout/AnimatedBackground.svelte";let { active } = $props();</script><Background opacity={50} color="#ffffff" active={$active}/>';
  const code = await (await createModuleLoader({})).resolveImports(compile(source, { generate: "client" }).js.code, "wrapper.svelte");
  const wrapper = (await import(dataModule(code))).default;
  const active = writable(true);
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(wrapper, { target, props: { active } });
  flushSync();
  await settle();
  flushSync();
  assert.equal(frames.size, 1);
  const canvas = target.querySelector("canvas");
  active.set(false);
  flushSync();
  assert.equal(frames.size, 0);
  const pausedDraws = draws;
  await settle();
  assert.equal(draws, pausedDraws);
  active.set(true);
  flushSync();
  assert.equal(frames.size, 1);
  assert.equal(target.querySelector("canvas"), canvas);
  await unmount(instance);
  assert.equal(frames.size, 0);
  target.remove();
});


test("visible refresh has no timer while inactive and refreshes immediately on focus restore", async () => {
  focused = false;
  visible = true;
  minimized = false;
  const intervals = new Map();
  let nextTimer = 0;
  let refreshes = 0;
  const originalSet = globalThis.setInterval;
  const originalClear = globalThis.clearInterval;
  globalThis.setInterval = (callback) => { const id = ++nextTimer; intervals.set(id, callback); return id; };
  globalThis.clearInterval = (id) => intervals.delete(id);
  let stop;
  try {
    const { startVisibleRefresh } = await import(await load("src/lib/stores/visible-refresh.ts"));
    stop = startVisibleRefresh(() => refreshes++, 30000);
    await settle();
    assert.equal(refreshes, 0);
    assert.equal(intervals.size, 0);
    focused = true;
    focusChanged({ payload: true });
    await settle();
    assert.equal(refreshes, 1);
    assert.equal(intervals.size, 1);
    intervals.values().next().value();
    assert.equal(refreshes, 2);
    focused = false;
    focusChanged({ payload: false });
    assert.equal(intervals.size, 0);
    focused = true;
    focusChanged({ payload: true });
    await settle();
    assert.equal(refreshes, 3);
    assert.equal(intervals.size, 1);
    stop();
    stop = undefined;
    assert.equal(intervals.size, 0);
  } finally {
    stop?.();
    globalThis.setInterval = originalSet;
    globalThis.clearInterval = originalClear;
  }
});

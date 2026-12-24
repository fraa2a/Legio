import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { get } from "svelte/store";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "HTMLElement", "HTMLMediaElement", "Element", "customElements", "Node", "Text", "Comment", "Event", "CustomEvent", "MutationObserver", "getComputedStyle"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
globalThis.matchMedia = window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
globalThis.ResizeObserver = class { observe() {} disconnect() {} };
const frames = new Map();
let sequence = 0;
globalThis.requestAnimationFrame = callback => { frames.set(++sequence, callback); return sequence; };
globalThis.cancelAnimationFrame = id => frames.delete(id);
// jsdom has no Web Animations API; this stub finishes animations once the clock passes their duration.
const animations = new Set();
HTMLElement.prototype.animate = function (keyframes, options) {
  let resolve, reject;
  const finished = new Promise((ok, fail) => { resolve = ok; reject = fail; });
  finished.catch(() => {});
  const animation = { node: this, keyframes, options, finished,
    cancel() { animations.delete(animation); reject(new Error("AbortError")); },
    finish() { animations.delete(animation); resolve(animation); } };
  animations.add(animation);
  return animation;
};
const { mount, unmount, flushSync } = await import("svelte");
const { load } = createModuleLoader({});

function advanceFrames(time) {
  const scheduled = [...frames.values()]; frames.clear();
  for (const callback of scheduled) callback(time);
  for (const animation of [...animations]) if (time >= animation.options.duration) animation.finish();
}

test("compositor fade preserves dim foreground and protected glass", async () => {
  animations.clear();
  const { animateForeground } = await import(await load("src/lib/utils/foreground-transition.ts"));
  const root = document.createElement("div"); root.innerHTML = '<div class="legio-panel"><span style="opacity:.45">Text</span></div><div class="legio-glass"><b>Other</b></div>';
  document.body.append(root); const text = root.querySelector("span");
  try {
    const outgoing = animateForeground(root, "out", 100);
    assert.deepEqual([...animations].map(animation => animation.node), [text, root.querySelector("b")]);
    assert.deepEqual([...animations][0].keyframes, [{ opacity: .45 }, { opacity: 0 }]);
    advanceFrames(100); await outgoing.finished;
    assert.equal(text.style.opacity, "0.45");
  } finally { root.remove(); animations.clear(); }
});

test("compositor cancellation restores opacity and settles the transition", async () => {
  animations.clear();
  const { animateForeground } = await import(await load("src/lib/utils/foreground-transition.ts"));
  const node = document.createElement("div"); node.style.opacity = ".45"; document.body.append(node);
  try {
    const outgoing = animateForeground(node, "out", 100);
    outgoing.cancel(); await outgoing.finished;
    assert.equal(Number(node.style.opacity), .45); assert.equal(animations.size, 0);
    const instant = animateForeground(node, "in", 0); await instant.finished; assert.equal(animations.size, 0);
  } finally { node.remove(); animations.clear(); }
});

test("navigation removes previous page content before the new page enters", async () => {
  frames.clear();
  const emptyView = dataModule("export default () => {};");
  const mocks = { "src/lib/i18n": dataModule("export const language = { subscribe: (run) => { run('it'); return () => {}; } }; export const t = (v) => v;") };
  for (const [feature, view] of [["home", "HomeView"], ["recap", "PlaytimeRecapView"], ["library", "LibraryView"], ["library", "LibraryGameDetail"], ["store", "StoreView"], ["modding", "ModdingPage"], ["modding", "GameModsView"], ["downloads", "DownloadsView"]]) {
    mocks[`src/lib/features/${feature}/${view}.svelte`] = emptyView;
  }
  const { load } = createModuleLoader(mocks);
  (await import(await load("src/lib/services/application-log.ts"))).setApplicationLoggingEnabled(false);
  const navigation = await import(await load("src/lib/stores/navigation.ts"));
  const MainContainer = (await import(await load("src/lib/components/layout/MainContainer.svelte"))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(MainContainer, { target });
  const settle = async () => { flushSync(); await new Promise(resolve => setImmediate(resolve)); flushSync(); };
  const finishNavigation = async () => { advanceFrames(0);advanceFrames(105);await settle();advanceFrames(0);advanceFrames(105);await settle(); };
  try {
    await settle();
    navigation.activeSection.set("library");
    await settle();await finishNavigation();
    assert.deepEqual([...target.querySelectorAll("[data-page]")].map(node => node.dataset.page), ["library"]);
    navigation.selectedGameId.set("first");
    await settle();
    navigation.selectedGameId.set("second");
    await settle();await finishNavigation();
    assert.deepEqual([...target.querySelectorAll("[data-page]")].map(node => node.dataset.page), ["library:second"]);
  } finally {
    await unmount(instance);
    target.remove();
    frames.clear();
  }
});

test("page entrance respects reduced motion", async () => {
  const originalMatchMedia = globalThis.matchMedia;
  globalThis.matchMedia = () => ({ matches: true });
  try {
    const motion = await import(await load("src/lib/utils/motion.ts") + "#reduced-motion");
    assert.equal(motion.pageTransitionDuration, 0);
  } finally {
    globalThis.matchMedia = originalMatchMedia;
  }
});

test("foreground_targets_never_contain_backdrop_surface", async () => {
  const { collectForegroundTargets, animateForeground } = await import(await load("src/lib/utils/foreground-transition.ts"));
  const root = document.createElement("div");
  root.innerHTML = '<section><p>Text</p><div class="legio-panel"><b>Panel text</b><div class="legio-glass"><span>Nested glass text</span></div></div></section><article style="backdrop-filter:blur(6px)"><i>Other text</i></article>';
  document.body.append(root);
  const targets = collectForegroundTargets(root);
  assert.equal(targets.length, 4);
  for (const target of targets) {
    assert.ok(!target.matches(".legio-panel,.legio-glass,[style]"));
    assert.equal(target.querySelector(".legio-panel,.legio-glass,[style]"), null);
    for (const other of targets) if (target !== other) assert.equal(target.contains(other), false);
  }
  try {
    animations.clear(); const outgoing = animateForeground(root, "out", 105);
    assert.deepEqual([...animations].map(animation => animation.node), targets);
    advanceFrames(105); await outgoing.finished;
    outgoing.cancel(); await animateForeground(root, "in", 0).finished; assert.equal(animations.size, 0);
  } finally { root.remove(); animations.clear(); }
});

test("navigation_keeps_sidebar_and_canvas_nodes and rapid_navigation_never_republishes_obsolete_target", async () => {
  const previousStart = document.startViewTransition;
  document.startViewTransition = () => { throw new Error("whole document snapshots must not be used"); };
  frames.clear();
  const mocks = { "src/lib/services/application-log": dataModule('export const logApplicationEvent = () => new Promise(() => {});'), "src/lib/i18n": dataModule("export const language = { subscribe: (run) => { run('it'); return () => {}; } }; export const t = (v) => v;") };
  const emptyView = dataModule("export default () => {};");
  for (const [feature, view] of [["home", "HomeView"], ["recap", "PlaytimeRecapView"], ["library", "LibraryView"], ["library", "LibraryGameDetail"], ["store", "StoreView"], ["modding", "ModdingPage"], ["modding", "GameModsView"], ["downloads", "DownloadsView"]]) mocks[`src/lib/features/${feature}/${view}.svelte`] = emptyView;
  const { load } = createModuleLoader(mocks);
  const navigation = await import(await load("src/lib/stores/navigation.ts"));
  navigation.selectedGameId.set(null); navigation.activeSection.set("home");
  const MainContainer = (await import(await load("src/lib/components/layout/MainContainer.svelte"))).default;
  const target = document.createElement("div");
  const sidebar = document.createElement("aside"); const canvas = document.createElement("canvas");
  target.append(sidebar, canvas); document.body.append(target);
  const instance = mount(MainContainer, { target });
  const settle = async () => { flushSync(); await new Promise(resolve => setImmediate(resolve)); flushSync(); };
  try {
    await settle();
    target.querySelector("[data-page]").innerHTML = '<div class="legio-panel"><span>Outgoing foreground</span></div>';
    navigation.activeSection.set("library"); await settle();
    assert.equal(target.querySelector("[data-page]").dataset.page, "home", "outgoing foreground waits for exit");
    assert.equal(animations.size, 1);
    navigation.activeSection.set("store"); await settle();
    advanceFrames(0); await settle();
    assert.equal(target.querySelector("[data-page]").dataset.page, "home", "obsolete exit cannot publish library");
    advanceFrames(200); await settle();
    assert.equal(target.querySelector("[data-page]").dataset.page, "store", "logging_does_not_gate_page_swap");
    assert.equal(target.querySelector("aside"), sidebar); assert.equal(target.querySelector("canvas"), canvas);
    assert.equal(sidebar.style.opacity, ""); assert.equal(canvas.style.opacity, "");
  } finally { await unmount(instance); target.remove(); document.startViewTransition = previousStart; animations.clear(); }
});

test("lazy route shows loading and reports import failures through notifications", async () => {
  const mocks = {
    "src/lib/services/application-log": dataModule("export const logApplicationEvent = () => {}; export const logNavigationCheckpoint = () => {};"),
    "src/lib/i18n": dataModule("export const language = { subscribe: (run) => { run('it'); return () => {}; } }; export const t = (v) => v;"),
  };
  const emptyView = dataModule("export default () => {};");
  for (const [feature, view] of [["home", "HomeView"], ["recap", "PlaytimeRecapView"], ["library", "LibraryView"], ["library", "LibraryGameDetail"], ["modding", "ModdingPage"], ["modding", "GameModsView"], ["downloads", "DownloadsView"]]) {
    mocks[`src/lib/features/${feature}/${view}.svelte`] = emptyView;
  }
  let resolveMods;
  globalThis.legioLazyRouteGate = {
    failStore: () => Promise.reject(new Error("Chunk load failed")),
    pendMods: () => new Promise((resolve) => {
      resolveMods = () => resolve({ default: () => {} });
    }),
  };
  mocks["src/lib/features/store/StoreView.svelte"] = dataModule(
    "const mod = await globalThis.legioLazyRouteGate.failStore(); export default mod.default;",
  );
  mocks["src/lib/features/modding/ModdingPage.svelte"] = dataModule(
    "const mod = await globalThis.legioLazyRouteGate.pendMods(); export default mod.default;",
  );
  const { load } = createModuleLoader(mocks);
  const navigation = await import(await load("src/lib/stores/navigation.ts"));
  const { notifications, retryNotification } = await import(await load("src/lib/stores/notifications.ts"));
  navigation.selectedGameId.set(null);
  navigation.activeSection.set("store");
  const MainContainer = (await import(await load("src/lib/components/layout/MainContainer.svelte"))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(MainContainer, { target });
  const settle = async () => { flushSync(); await new Promise(resolve => setImmediate(resolve)); flushSync(); };
  try {
    await settle();
    assert.equal(target.querySelector('[role="alert"]'), null);
    assert.equal(target.querySelector("button")?.textContent.trim(), "Riprova");
    const [failure] = get(notifications);
    assert.equal(failure.tone, "error");
    assert.match(failure.detail, /Chunk load failed/);
    assert.equal(retryNotification(failure.id), true);
    await settle();

    navigation.activeSection.set("mods");
    await settle();
    advanceFrames(200);
    await settle();
    const status = target.querySelector('[role="status"]');
    assert.ok(status, "pending lazy route renders accessible loading status");
    resolveMods();
    await settle();
    assert.equal(target.querySelector('[role="status"]'), null, "loading status clears after import resolves");
  } finally {
    await unmount(instance);
    target.remove();
    delete globalThis.legioLazyRouteGate;
  }
});

import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "HTMLElement", "HTMLImageElement", "HTMLMediaElement", "Element", "customElements", "Node", "Text", "Comment", "Event", "CustomEvent", "MutationObserver", "getComputedStyle"]) {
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

test("reflow culls and batches glides", async t => {
  const { reflowOnResize } = await import(await load("src/lib/features/library/grid-reflow.ts"));
  const grid = document.createElement("ul");
  const viewport = window.innerHeight;
  const trace = [];
  const gridRect = t.mock.method(grid, "getBoundingClientRect", () => {
    trace.push("read");
    return { top: -3 * viewport };
  });
  const before = [.5, .5, 1.5, 3.1, 4.7, 6, 6];
  const after = [.5, 1, 1.95, 3.2, 6.1, 7, 7.5];
  let positions = before;
  const cards = before.map((_, index) => {
    const card = document.createElement("li");
    for (const [key, read] of Object.entries({
      offsetLeft: () => 0, offsetTop: () => positions[index] * viewport, offsetHeight: () => .2 * viewport,
    })) {
      Object.defineProperty(card, key, { get() { trace.push("read"); return read(); } });
    }
    t.mock.method(card, "getBoundingClientRect", () => assert.fail("reflow measured a card rect"));
    const animate = card.animate;
    t.mock.method(card, "animate", function (...args) {
      trace.push("write");
      return animate.apply(this, args);
    });
    grid.append(card);
    return card;
  });
  const ResizeObserver = globalThis.ResizeObserver;
  let resize;
  globalThis.ResizeObserver = class extends ResizeObserver {
    constructor(callback) { super(); resize = callback; }
  };
  globalThis.DOMMatrixReadOnly = class {
    constructor() { trace.push("transform"); this.m41 = 4; this.m42 = 3; }
  };
  t.after(() => {
    globalThis.ResizeObserver = ResizeObserver;
    delete globalThis.DOMMatrixReadOnly;
  });

  const expected = cards.slice(2, 5);
  function assertGlides() {
    // One card overlaps the upper overscan by its bottom edge, and one leaves lower overscan.
    assert.deepEqual([...animations].map(animation => animation.node), expected);
    assert.ok(trace.lastIndexOf("read") < trace.indexOf("write"));
  }
  document.body.append(grid);
  const reflow = reflowOnResize(grid);
  try {
    trace.length = 0;
    positions = after;
    resize();
    assertGlides();
    assert.equal(gridRect.mock.callCount(), 1);

    trace.length = 0;
    positions = before;
    grid.append(cards.at(-1));
    await Promise.resolve();
    assertGlides();
    assert.equal(gridRect.mock.callCount(), 2);
    assert.equal(trace.filter(event => event === "transform").length, expected.length);
    assert.ok(trace.lastIndexOf("transform") < trace.indexOf("write"));
    assert.match([...animations][0].keyframes[0].transform, /^translate\(4px,/);
  } finally {
    reflow.destroy();
    grid.remove();
    animations.clear();
  }
});

test("morph batches writes after anchoring", async t => {
  const { createGridMorph } = await import(await load("src/lib/features/library/grid-morph.ts"));
  const scroller = document.createElement("div");
  scroller.style.overflowY = "auto";
  const grid = document.createElement("ul");
  scroller.append(grid);
  const trace = [];
  let scrollTop = 250;
  Object.defineProperties(scroller, {
    scrollTop: {
      get() { trace.push("read"); return scrollTop; },
      set(value) { trace.push("scroll"); scrollTop = value; },
    },
    clientHeight: { get() { trace.push("read"); return 100; } },
  });
  t.mock.method(grid, "getBoundingClientRect", () => ({ top: -scrollTop }));
  let positions = [200, 390, 800, 900];
  const cards = positions.map((_, index) => {
    const card = document.createElement("li");
    card.innerHTML = "<div><img></div><span>Content</span>";
    const image = card.querySelector("img");
    Object.defineProperties(image, { complete: { value: true }, naturalWidth: { value: 100 } });
    card.getAnimations = () => [];
    for (const [key, read] of Object.entries({
      offsetLeft: () => 0, offsetTop: () => positions[index], offsetWidth: () => 100, offsetHeight: () => 80,
    })) {
      Object.defineProperty(card, key, { get() { trace.push(`${index}:${key}`); return read(); } });
    }
    const insertBefore = card.insertBefore;
    t.mock.method(card, "insertBefore", function (...args) {
      trace.push("insert");
      return insertBefore.apply(this, args);
    });
    grid.append(card);
    return card;
  });
  const animate = HTMLElement.prototype.animate;
  t.mock.method(HTMLElement.prototype, "animate", function (...args) {
    trace.push("animate");
    return animate.apply(this, args);
  });

  document.body.append(scroller);
  const morph = createGridMorph(grid);
  try {
    const captured = morph.capture();
    assert.equal(captured.anchor, cards[0]);
    trace.length = 0;
    positions = [260, 550, 300, 950];
    morph.play(captured);
    assert.equal(scrollTop, 310);
    assert.equal(positions[0] - scrollTop, 200 - 250);
    const firstWrite = trace.findIndex(event => event === "animate" || event === "insert");
    assert.ok(firstWrite > trace.indexOf("scroll"));
    assert.ok(trace.slice(0, firstWrite).includes("2:offsetWidth"));
    assert.ok(!trace.includes("3:offsetWidth"));
    assert.ok(trace.slice(firstWrite).every(event => event === "animate" || event === "insert"));
    assert.deepEqual([...animations].map(animation => animation.node).filter(node => node.parentElement === grid), cards.slice(0, 3));
    assert.equal(grid.querySelectorAll('[aria-hidden="true"]').length, 2);
  } finally {
    morph.destroy();
    scroller.remove();
    animations.clear();
  }
});

test("navigation removes previous page content before the new page enters", async () => {
  frames.clear();
  const emptyView = dataModule("export default () => {};");
  const mocks = { "src/lib/i18n": dataModule("export const t = (v) => v;") };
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

test("registered zones protect backdrop surfaces", async t => {
  const { collectForegroundTargets, animateForeground } = await import(await load("src/lib/utils/foreground-transition.ts"));
  const root = document.createElement("div");
  root.innerHTML = `
    <section><i>Peer</i><div data-foreground-zone style="opacity:.45"><span>Zone</span></div></section>
    <article data-foreground-zone style="backdrop-filter:blur(6px)">
      <b>Surface content</b><div class="backdrop-blur-sm"><strong>Nested content</strong></div>
    </article>`;
  const targets = [...root.querySelectorAll("i,section > div,b,strong")];
  const surface = root.querySelector("article");
  const query = t.mock.method(Element.prototype, "querySelector");
  const queryAll = t.mock.method(Element.prototype, "querySelectorAll");
  document.body.append(root);
  try {
    assert.deepEqual(collectForegroundTargets(root), targets);
    assert.equal(query.mock.callCount(), 0);
    assert.equal(queryAll.mock.callCount(), 1);
    assert.equal(queryAll.mock.calls[0].this, root);

    const incoming = animateForeground(root, "in", 105);
    assert.deepEqual([...animations].map(animation => animation.node), targets);
    assert.deepEqual([...animations][1].keyframes, [{ opacity: 0 }, { opacity: .45 }]);
    assert.equal(surface.getAttribute("style"), "backdrop-filter:blur(6px)");
    advanceFrames(105);
    await incoming.finished;
  } finally {
    root.remove();
    animations.clear();
  }
});

test("navigation_keeps_sidebar_and_canvas_nodes and rapid_navigation_never_republishes_obsolete_target", async () => {
  const previousStart = document.startViewTransition;
  document.startViewTransition = () => { throw new Error("whole document snapshots must not be used"); };
  frames.clear();
  const mocks = { "src/lib/services/application-log": dataModule('export const logApplicationEvent = () => new Promise(() => {});'), "src/lib/i18n": dataModule("export const t = (v) => v;") };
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

test("lazy route shows accessible loading state and error retry when module import fails", async () => {
  const mocks = {
    "src/lib/services/application-log": dataModule("export const logApplicationEvent = () => {}; export const logNavigationCheckpoint = () => {};"),
    "src/lib/i18n": dataModule("export const t = (v) => v;"),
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
  navigation.selectedGameId.set(null);
  navigation.activeSection.set("store");
  const MainContainer = (await import(await load("src/lib/components/layout/MainContainer.svelte"))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(MainContainer, { target });
  const settle = async () => { flushSync(); await new Promise(resolve => setImmediate(resolve)); flushSync(); };
  try {
    await settle();
    const alert = target.querySelector('[role="alert"]');
    assert.ok(alert, "failed lazy route renders accessible alert");
    assert.match(alert.textContent, /Chunk load failed/);
    const retryButton = alert.querySelector("button");
    assert.ok(retryButton, "failed lazy route provides retry button");
    retryButton.click();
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

import assert from "node:assert/strict";
import { test } from "node:test";
import { readFile } from "node:fs/promises";
import { JSDOM } from "jsdom";
import { compile } from "svelte/compiler";
import { writable } from "svelte/store";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "navigator", "HTMLElement", "HTMLMediaElement", "Element", "customElements", "Node", "Text", "Comment", "Event", "CustomEvent", "MutationObserver", "getComputedStyle"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
let reduced = false;
const motionListeners = new Set();
globalThis.matchMedia = window.matchMedia = () => ({ get matches() { return reduced; }, addEventListener(_type, listener) { motionListeners.add(listener); }, removeEventListener(_type, listener) { motionListeners.delete(listener); } });
const frames = new Map();
let sequence = 0;
let clock = 0;
globalThis.requestAnimationFrame = (callback) => { frames.set(++sequence, callback); return sequence; };
globalThis.cancelAnimationFrame = (id) => frames.delete(id);
const observers = new Set();
globalThis.ResizeObserver = class {
  constructor(notify) { this.notify = notify; }
  observe() { observers.add(this); }
  disconnect() { observers.delete(this); }
};
const advance = (step = 1000 / 60) => { clock += step; const scheduled = [...frames.values()]; frames.clear(); for (const callback of scheduled) callback(clock); };

const presetData = JSON.parse(await readFile(new URL("../src/lib/services/theme-presets.json", import.meta.url), "utf8"));
const { load, resolveImports } = createModuleLoader({
  "@tauri-apps/api/core": dataModule("export const invoke = async () => null;"),
  "@tauri-apps/plugin-dialog": dataModule("export const open = async () => null; export const save = async () => null;"),
  "src/lib/i18n": dataModule("export const t = value => value;"),
  "src/lib/services/theme-presets.json": dataModule("export default " + JSON.stringify(presetData)),
  "src/lib/services/steam-details": dataModule("export const acquireSteamImage = () => ({ promise: new Promise(() => {}), release() {} }); export const setArtworkDisplayWidth = () => {};"),
  "src/lib/services/application-log": dataModule("export const logApplicationEvent = () => {};"),
  "src/lib/stores/ambient-game": dataModule(`import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))}; export const ambientSteamAppId = writable(null);`),
});
const { mount, unmount, flushSync } = await import("svelte");
const loop = await import(await load("src/lib/components/layout/background-loop.ts"));
const ambient = await import(await load("src/lib/services/ambient-palette.ts"));
const tint = await import(await load("src/lib/services/color-tint.ts"));

test("frame-time guard steps down after sustained long frames and ignores stalls", () => {
  let state = loop.initialQuality();
  for (let index = 0; index < 200; index++) state = loop.stepQuality(state, 16.7, 1000 / 60);
  assert.equal(state.level, 0);
  for (let index = 0; index < 200; index++) state = loop.stepQuality(state, 2000, 1000 / 60);
  assert.equal(state.level, 0, "a hidden window is a stall, not a slow frame");
  for (let index = 0; index < 30; index++) state = loop.stepQuality(state, 40, 1000 / 60);
  assert.equal(state.level, 1);
  for (let index = 0; index < 500; index++) state = loop.stepQuality(state, 40, 1000 / 60);
  assert.equal(state.level, loop.qualityLevels.length - 1);
  let capped = loop.initialQuality();
  for (let index = 0; index < 100; index++) capped = loop.stepQuality(capped, 34, 1000 / 30);
  assert.equal(capped.level, 0, "a 30 fps cap is measured against its own interval");
});

test("ambient colors keep text and muted text readable on every palette", () => {
  const samples = [[], ["#ff0000"], ["#ffffff", "#000000"], ["#2040d0", "#f0c000", "#00ff80"], ["#ffe9a8"], ["#3a2a00", "#7f7fff"]];
  for (const preset of presetData) {
    const ground = { ...preset.palette };
    for (const sample of samples) {
      const colors = ambient.ambientColors(sample, ground, preset.scheme);
      assert.equal(colors.length, ambient.ambientColorCount);
      for (const color of colors) {
        const label = `${preset.id} ${sample.join(",")} -> ${color}`;
        assert.match(color, /^#[0-9a-f]{6}$/, label);
        for (const ink of [preset.palette.text, preset.palette.muted]) {
          assert.ok(tint.contrastRatio(ink, color) >= Math.min(4.5, tint.contrastRatio(ink, preset.palette.background)), label);
        }
        const offset = tint.oklchOf(color).lightness - tint.oklchOf(preset.palette.background).lightness;
        assert.ok(Math.abs(offset) <= 0.12, label + " stays near the background");
      }
    }
  }
});

function fakeContext() {
  const calls = new Map();
  const target = {
    get calls() { return calls; },
    lastLine: null,
    lineTo(x, y) { target.lastLine = { x, y }; count("lineTo"); },
    createRadialGradient() { count("createRadialGradient"); return { addColorStop() {} }; },
    createImageData(width, height) { return { data: new Uint8ClampedArray(width * height * 4) }; },
  };
  function count(name) { calls.set(name, (calls.get(name) ?? 0) + 1); }
  return new Proxy(target, {
    get(object, name) { if (name in object) return object[name]; return () => count(String(name)); },
    set() { return true; },
  });
}

async function mountBackground(kind, props = {}) {
  const context = fakeContext();
  let contexts = 0;
  window.HTMLCanvasElement.prototype.getContext = () => { contexts++; return context; };
  const source = `<script>
    import CanvasBackground from "../src/lib/components/layout/CanvasBackground.svelte";
    import { createStarfieldRenderer } from "../src/lib/components/layout/starfield";
    import { createSeasonalRenderer } from "../src/lib/components/layout/seasonal";
    import AmbientBackground from "../src/lib/components/layout/AmbientBackground.svelte";
    import AnimatedBackground from "../src/lib/components/layout/AnimatedBackground.svelte";
    let { active, kind, palette } = $props();
  </script>
  {#if kind === "starfield"}<CanvasBackground opacity={50} active={$active} config={{ density: "medium", color: "#ffffff" }} create={createStarfieldRenderer} maxFps={30} pointer />
  {:else if kind === "seasonal"}<CanvasBackground opacity={50} active={$active} config={{ season: "snow", color: "#ffffff", scheme: "dark" }} create={createSeasonalRenderer} />
  {:else if kind === "particles"}<AnimatedBackground opacity={50} active={$active} color="#ffffff" />
  {:else}<AmbientBackground opacity={50} active={$active} {palette} accent="#c8893a" />{/if}`;
  const code = await resolveImports(compile(source, { generate: "client" }).js.code, "scripts/background_wrapper.svelte");
  const Wrapper = (await import(dataModule(code))).default;
  const active = writable(props.active ?? true);
  const target = document.createElement("div");
  document.body.append(target);
  window.HTMLElement.prototype.getBoundingClientRect = props.measure ?? (() => ({ width: 800, height: 600, left: 0, top: 0 }));
  const instance = mount(Wrapper, { target, props: { active, kind, palette: presetData.find((preset) => preset.id === "dark") } });
  flushSync();
  return { context, target, active, get contexts() { return contexts; }, canvas: target.querySelector("canvas"), unmount: () => { unmount(instance); target.remove(); } };
}

const draws = (context) => (context.calls.get("fillRect") ?? 0) + (context.calls.get("fill") ?? 0);
const movePointer = (clientX, clientY) => window.dispatchEvent(new window.MouseEvent("pointermove", { clientX, clientY }));

for (const kind of ["loop", "particles"]) {
  test(`${kind}: coalesced pointer samples`, async () => {
    reduced = false; frames.clear();
    const bounds = { width: 80, height: 60, left: 10, top: 20 };
    let reads = 0;
    function measure() { reads++; return { ...bounds }; }

    let dispose, sample;
    if (kind === "loop") {
      const container = document.createElement("div");
      container.getBoundingClientRect = measure;
      let point;
      const background = loop.startBackgroundLoop({
        container, canvas: document.createElement("canvas"), config: null, active: true, pointer: true,
        renderer: { configure() {}, resize() {}, draw(frame) { point = frame.pointer; }, animating: () => false, dispose() {} },
      });
      dispose = background.dispose;
      sample = () => point;
    } else {
      const view = await mountBackground(kind, { measure });
      dispose = view.unmount;
      // All particles are within pointer range in this small fixture.
      sample = () => view.context.lastLine;
    }

    try {
      advance();
      const initialReads = reads;
      for (let x = 20; x <= 40; x += 10) movePointer(x, 30);
      assert.equal(reads, initialReads);
      advance();
      assert.equal(reads, initialReads, "clean bounds are reused");
      assert.deepEqual(sample(), { x: 30, y: 10 });

      Object.assign(bounds, { width: 90, left: 25, top: 15 });
      for (const observer of observers) observer.notify();
      movePointer(45, 50);
      movePointer(60, 55);
      assert.equal(reads, initialReads, "resize and pointer input wait for the frame");
      advance();
      assert.equal(reads, initialReads + 1, "resize and pointer sampling share one read");
      assert.deepEqual(sample(), { x: 35, y: 40 });

      for (const type of ["scroll", "resize"]) {
        const before = reads;
        bounds.top += 5;
        const target = type === "scroll" ? document.body : window;
        target.dispatchEvent(new window.Event(type));
        movePointer(60, 60);
        movePointer(65, 65);
        assert.equal(reads, before);
        advance();
        assert.equal(reads, before + 1);
        assert.deepEqual(sample(), { x: 40, y: 65 - bounds.top });
      }
    } finally { dispose(); }
    window.dispatchEvent(new window.Event("resize"));
    movePointer(50, 50);
    assert.equal(frames.size, 0, "listeners do not schedule after teardown");
  });
}

for (const kind of ["starfield", "seasonal", "ambient"]) {
  test(`${kind} draws while active, stops while paused and releases everything on teardown`, async () => {
    reduced = false; frames.clear();
    const view = await mountBackground(kind);
    try {
      assert.equal(view.contexts, 1);
      for (let index = 0; index < 6; index++) advance();
      assert.ok(draws(view.context) > 0, "frames draw");
      assert.equal(frames.size, 1, "an animated background keeps one frame scheduled");
      view.active.set(false); flushSync();
      assert.equal(frames.size, 0, "a paused background schedules nothing");
      const paused = draws(view.context);
      advance(); advance();
      assert.equal(draws(view.context), paused);
      view.active.set(true); flushSync();
      assert.equal(frames.size, 1, "resuming schedules a frame");
    } finally { view.unmount(); }
    assert.equal(frames.size, 0, "teardown cancels the frame");
    assert.equal(view.canvas.width, 0, "teardown drops the backing store");
    assert.equal(observers.size, 0, "teardown disconnects the resize observer");
    assert.equal(motionListeners.size, 0, "teardown removes the motion listener");
  });
}

for (const kind of ["starfield", "seasonal", "ambient", "particles"]) {
  test(`${kind}: single frame under reduced motion`, async () => {
    reduced = true; frames.clear();
    const view = await mountBackground(kind);
    try {
      advance();
      const drawn = draws(view.context);
      assert.ok(drawn > 0);
      assert.equal(frames.size, 0, "no further frames are scheduled");
      movePointer(10, 10);
      movePointer(20, 20);
      assert.equal(frames.size, 0, "pointer input schedules nothing");
      advance();
      assert.equal(draws(view.context), drawn, "the pointer does not move anything");
    } finally { view.unmount(); reduced = false; }
  });
}

test("a lost canvas context stops frames until it is restored", async () => {
  reduced = false; frames.clear();
  const view = await mountBackground("starfield");
  try {
    advance();
    const event = new window.Event("contextlost", { cancelable: true });
    view.canvas.dispatchEvent(event);
    assert.equal(event.defaultPrevented, true);
    for (const observer of observers) observer.notify();
    movePointer(20, 20);
    assert.equal(frames.size, 0);
    view.canvas.dispatchEvent(new window.Event("contextrestored"));
    assert.equal(frames.size, 1);
    const before = draws(view.context);
    advance();
    assert.ok(draws(view.context) > before);
  } finally { view.unmount(); }
});

import assert from "node:assert/strict";
import { test } from "node:test";
import { readFile } from "node:fs/promises";
import { JSDOM } from "jsdom";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "navigator", "Node", "Text", "Comment", "Element", "customElements", "HTMLElement", "HTMLMediaElement", "Event", "KeyboardEvent", "MouseEvent", "CustomEvent", "getComputedStyle"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
HTMLElement.prototype.showPopover = function () {
  // Model an open top-layer element so jsdom will let its descendants receive focus.
  this.removeAttribute("popover");
};
// jsdom has no Web Animations API; Svelte applies zero-duration outros through animate().
HTMLElement.prototype.animate = () => ({ set onfinish(callback) { callback(); }, cancel() {} });
const { mount, unmount, flushSync } = await import("svelte");
const { createClassComponent } = await import("svelte/legacy");
const english = JSON.parse(await readFile(new URL("../src/lib/i18n/en.json", import.meta.url), "utf8"));
const { load } = createModuleLoader({
  "src/lib/utils/motion": dataModule("export const reducedMotion = true; export const popoverDuration = 0; export const fadeDuration = 0; export const popoverEasing = 'linear';"),
  "src/lib/features/library/SteamArtwork.svelte": dataModule("export default function () {}"),
  "src/lib/i18n": dataModule(`import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))}; export const language = writable("en"); const english = ${JSON.stringify(english)}; export const t = (value, _, values = []) => (english[value] ?? value).replace(/\\{(\\d+)\\}/g, (_, index) => String(values[Number(index)] ?? ""));`),
  "src/lib/i18n/en.json": dataModule(`export default ${JSON.stringify(english)}`),
});

const settle = async () => { for (let i = 0; i < 4; i++) { await new Promise(setImmediate); flushSync(); } };
const options = [{ id: "a", name: "Portal", subtitle: "1.0" }];

test("removing the chosen link resets selection even while the link choice is hidden", async () => {
  const component = (await import(await load("src/lib/features/library/ReleasePicker.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const links = ["https://gofile.io/d/one", "https://pixeldrain.com/u/two"];
  const instance = createClassComponent({ component, target, props: { steamAppId: null, options, selectedId: "a", onSelect() {}, links, link: links[1] } });
  try {
    await settle();
    assert.match(target.querySelector("button").textContent, /pixeldrain\.com/);
    instance.$set({ links: [links[0]] }); await settle();
    assert.doesNotMatch(target.querySelector("button").textContent, /pixeldrain\.com/);
    instance.$set({ links }); await settle();
    target.querySelector("button").click(); await settle();
    assert.equal(target.querySelector('[role="radio"][aria-checked="true"]').textContent.trim(), "Automatic");
  } finally { instance.$destroy(); target.remove(); }
});

test("release options move with the arrow keys and Escape returns focus to the trigger", async () => {
  const Component = (await import(await load("src/lib/features/library/ReleasePicker.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const chosen = [];
  const releases = [
    { id: "a", name: "Portal", subtitle: "Version 1", sourceName: "SteamGG", availability: "verified", sizeBytes: 3 * 1024 ** 3 },
    { id: "b", name: "Portal", subtitle: "Version 2", sourceName: "Other", availability: "unverified", sizeBytes: null },
  ];
  const instance = mount(Component, { target, props: { steamAppId: null, options: releases, selectedId: "a", onSelect: id => chosen.push(id), links: [], link: "auto" } });
  try {
    await settle();
    const trigger = target.querySelector("button");
    trigger.click(); await settle();
    const rows = [...target.querySelectorAll('[role="option"]')];
    assert.equal(rows.length, 2);
    assert.equal(document.activeElement, rows[0]);
    document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    assert.equal(document.activeElement, rows[1]);
    document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await settle();
    assert.equal(target.querySelector('[role="listbox"]'), null);
    assert.equal(document.activeElement, trigger);
    trigger.click(); await settle();
    target.querySelectorAll('[role="option"]')[1].click(); await settle();
    assert.deepEqual(chosen, ["b"]);
  } finally { await unmount(instance); target.remove(); }
});

test("only enough space skips the download confirmation", async () => {
  const { spaceWarning } = await import(await load("src/lib/features/downloads/space-forecast.ts"));
  const volume = { path: "/games", freeBytes: 30 * 1024 ** 3, reservedBytes: 0, minimumBytes: 20 * 1024 ** 3, estimatedBytes: 40 * 1024 ** 3 };
  assert.equal(spaceWarning({ verdict: "enough", sizeBytes: 1, volumes: [volume] }, "en"), null);
  assert.equal(spaceWarning({ verdict: "tight", sizeBytes: 1, volumes: [volume] }, "en").tone, "primary");
  assert.equal(spaceWarning({ verdict: "insufficient", sizeBytes: 1, volumes: [volume] }, "en").tone, "danger");
  assert.ok(spaceWarning({ verdict: "unknown", sizeBytes: null, volumes: [{ ...volume, freeBytes: null }] }, "en"));
});

test("collection arrows select within their own group and Escape restores focus", async () => {
  const Component = (await import(await load("src/lib/features/library/LibraryFilterMenu.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const chosen = [];
  const instance = createClassComponent({
    component: Component,
    target,
    props: {
      filters: { favoritesOnly: false, playStatus: null },
      onChange() {},
      collections: [{ id: "a", name: "One" }, { id: "b", name: "Two" }],
      collectionId: null,
      onCollectionChange(id) { chosen.push(id); instance.$set({ collectionId: id }); },
    },
  });
  try {
    await settle();
    const trigger = target.querySelector('[aria-haspopup="dialog"]');
    trigger.click(); await settle();
    const [collections, statuses] = target.querySelectorAll('[role="radiogroup"]');
    const inputs = [...collections.querySelectorAll('button')];
    assert.equal(document.activeElement, inputs[0]);
    assert.deepEqual(inputs.map(button => button.tabIndex), [0, -1, -1]);
    inputs[0].dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
    await settle();
    assert.deepEqual(chosen, ["b"]);
    assert.equal(document.activeElement, inputs[2]);
    assert.deepEqual(inputs.map(button => button.tabIndex), [-1, -1, 0]);
    assert.equal(statuses.querySelectorAll('button[tabindex="0"]').length, 1);
    inputs[2].dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    await settle();
    assert.equal(document.activeElement, trigger);
  } finally { instance.$destroy(); target.remove(); }
});

test("unknown progress animates only for an active transfer", async () => {
  const Component = (await import(await load("src/lib/components/ui/ProgressBar.svelte"))).default;
  const { hasActiveTransfer } = await import(await load("src/lib/features/downloads/downloads-model.ts"));
  const target = document.createElement("div"); document.body.append(target);
  const instance = createClassComponent({ component: Component, target, props: { value: null, label: "Download" } });
  try {
    for (const [status, moving] of [["paused", false], ["queued", false], ["waiting", false], ["downloading", true], ["staging", true]]) {
      instance.$set({ animated: hasActiveTransfer(status) }); await settle();
      const bar = target.querySelector('[role="progressbar"]');
      assert.equal(bar.hasAttribute("aria-valuenow"), false);
      assert.equal(bar.firstElementChild.classList.contains("motion-safe:animate-pulse"), moving, status);
    }
    instance.$set({ value: 31, animated: true }); await settle();
    const bar = target.querySelector('[role="progressbar"]');
    assert.equal(bar.getAttribute("aria-valuenow"), "31");
    assert.equal(bar.firstElementChild.classList.contains("motion-safe:animate-pulse"), false);
  } finally { instance.$destroy(); target.remove(); }
});

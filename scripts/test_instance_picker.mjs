import assert from "node:assert/strict";
import { test } from "node:test";
import { readFile } from "node:fs/promises";
import { JSDOM } from "jsdom";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of ["window", "document", "navigator", "Node", "Text", "Comment", "Element", "customElements", "HTMLElement", "HTMLMediaElement", "Event", "KeyboardEvent", "MouseEvent", "CustomEvent", "getComputedStyle"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
// jsdom has no Web Animations API; Svelte applies zero-duration outros through animate().
HTMLElement.prototype.animate = () => ({ set onfinish(callback) { callback(); }, cancel() {} });
const { mount, unmount, flushSync } = await import("svelte");
const english = JSON.parse(await readFile(new URL("../src/lib/i18n/en.json", import.meta.url), "utf8"));
const { load } = createModuleLoader({
  "src/lib/utils/motion": dataModule("export const reducedMotion = true; export const popoverDuration = 0; export const popoverEasing = 'linear';"),
  "src/lib/features/library/SteamArtwork.svelte": dataModule("export default function () {}"),
  "src/lib/i18n": dataModule(`import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))}; export const language = writable("en"); const english = ${JSON.stringify(english)}; export const t = (value, _language, values = []) => (english[value] ?? value).replace(/\\{(\\d+)\\}/g, (_, index) => String(values[Number(index)] ?? ""));`),
});
const model = await import(await load("src/lib/features/library/instance-options.ts"));

const settle = async () => { for (let i = 0; i < 4; i++) { await new Promise(setImmediate); flushSync(); } };
const profile = (id, gameId, name) => ({ id, gameId, name, createdAt: 1 });
const bases = [
  { id: "g1", name: "Valheim", subtitle: "Mai giocato", isSteam: true },
  { id: "g2", name: "Valheim", subtitle: "Ultima partita: ieri" },
  { id: "g3", name: "Valheim", subtitle: "Mai giocato" },
];

test("option ids encode the instance and the profile unambiguously", () => {
  assert.equal(model.instanceOptionId("g1"), "g1");
  assert.equal(model.instanceOptionId("g1", "p1"), "g1:p1");
  assert.deepEqual(model.parseInstanceOptionId("g1"), { gameId: "g1", profileId: null });
  assert.deepEqual(model.parseInstanceOptionId("g1:p1"), { gameId: "g1", profileId: "p1" });
});

test("a running or busy instance can only keep its current profile", () => {
  const listed = [profile("pa", "g1", "Alpha"), profile("pb", "g1", "Beta")];
  const locked = new Map([["g1", { profiles: listed, activeProfileId: "pa", locked: true }]]);
  const options = model.instanceReleaseOptions(bases.slice(0, 1), locked);
  assert.deepEqual(options.map((option) => [option.id, option.disabled]), [["g1", true], ["g1:pa", false], ["g1:pb", true]]);
  const state = locked.get("g1");
  assert.equal(model.changesProfile({ gameId: "g1", profileId: "pa" }, state), false);
  assert.equal(model.changesProfile({ gameId: "g1", profileId: null }, state), true);
  assert.equal(model.changesProfile({ gameId: "g2", profileId: null }, undefined), false);
});

test("disabled entries cannot be chosen and are skipped by the arrow keys", async () => {
  const Component = (await import(await load("src/lib/features/library/ReleasePicker.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const chosen = [];
  const states = new Map([["g1", { profiles: [profile("pa", "g1", "A"), profile("pb", "g1", "B")], activeProfileId: "pa", locked: true }]]);
  const options = model.instanceReleaseOptions(bases.slice(0, 1), states);
  const instance = mount(Component, { target, props: { steamAppId: null, options, selectedId: "g1:pa", onSelect: (id) => chosen.push(id), links: [], link: "auto" } });
  try {
    await settle();
    target.querySelector("button").click(); await settle();
    const rows = [...target.querySelectorAll('[role="option"]')];
    assert.deepEqual(rows.map((row) => row.disabled), [true, false, true]);
    rows[0].click(); rows[2].click(); await settle();
    assert.deepEqual(chosen, []);
    document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
    assert.equal(document.activeElement, rows[1]);
  } finally { await unmount(instance); target.remove(); }
});

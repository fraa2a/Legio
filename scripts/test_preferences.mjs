import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";
const { load } = createModuleLoader({ "src/lib/i18n": dataModule("export const t = s => s;") });

test("download progress stays finite and bounded for every consumer", async () => {
  const { downloadProgressPercent } = await import(await load("src/lib/services/downloads.ts"));
  for (const [downloadedBytes, sizeBytes, expected] of [
    [25, 100, 25], [120, 100, 100], [-1, 100, 0], [1, 0, 0],
    [1, -1, 0], [NaN, 100, 0], [Infinity, 100, 0], [1, Infinity, 0],
  ]) {
    assert.equal(downloadProgressPercent({ downloadedBytes, sizeBytes }), expected);
  }
});

test("environment maps preserve own properties and reject duplicate special keys", async () => {
  const { parseMap } = await import(await load("src/lib/services/launch-fields.ts"));
  const result = parseMap("__proto__=value\nconstructor=other", "Environment");
  assert.equal(Object.hasOwn(result, "__proto__"), true);
  assert.equal(result.__proto__, "value");
  assert.equal(result.constructor, "other");
  assert.throws(() => parseMap("__proto__=first\n__proto__=second", "Environment"));
});

test("closing a draft waits for its current save then flushes the latest revision", async () => {
  const { createSaveQueue } = await import(await load("src/lib/services/save-queue.ts"));
  const queue = createSaveQueue();
  const calls = [];
  let done;
  const pending = queue.run(async () => { calls.push("first"); await new Promise(resolve => { done = resolve; }); });
  assert.equal(queue.run(async () => { throw new Error("must coalesce"); }), pending);
  const closing = queue.flush(async () => { calls.push("latest"); });
  assert.deepEqual(calls, ["first"]);
  done();
  await closing;
  assert.deepEqual(calls, ["first", "latest"]);
  await assert.rejects(queue.run(async () => { throw new Error("failed"); }), /failed/);
  await queue.run(async () => { calls.push("retry"); });
  assert.equal(calls.at(-1), "retry");
  const failing = queue.enqueue(async () => { throw new Error("failed"); });
  const last = queue.flush(async () => { calls.push("closing"); });
  await assert.rejects(failing, /failed/);
  await last;
  assert.equal(calls.at(-1), "closing");
});

test("text typed during a save is kept and saved afterwards", async () => {
  const dom = new JSDOM("<!doctype html><body></body>");
  for (const name of ["window", "document", "Node", "Element", "HTMLElement", "Text", "Comment", "DocumentFragment"]) {
    globalThis[name] = dom.window[name];
  }
  const { load } = createModuleLoader({
    "src/lib/i18n": dataModule("export const t = s => s;"),
    "src/lib/stores/toast": dataModule("export const showToast = () => 0; export const dismissToastEntry = () => {};"),
  });
  const { mount, unmount, flushSync } = await import("svelte");
  const { default: Harness } = await import(await load("scripts/fixtures/DraftAutosaveHarness.svelte"));
  const saved = [];
  let finish;
  const persist = (draft) => { saved.push(draft); return new Promise((resolve) => { finish = resolve; }); };
  const harness = mount(Harness, { target: document.body, props: { persist } });
  const pause = () => new Promise((resolve) => setTimeout(resolve, 700));

  harness.type("Prova");
  flushSync();
  await pause();
  harness.type("ProvaXYZ");
  flushSync();
  finish();
  await pause();
  assert.deepEqual(saved, ["Prova", "ProvaXYZ"]);
  assert.equal(harness.read(), "ProvaXYZ");
  finish();
  await unmount(harness);
});

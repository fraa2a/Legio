import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM(
  '<!doctype html><body><div id="plain"><span id="outside">x</span></div><p data-selectable><b id="selectable">y</b></p><input id="field"><textarea id="area"></textarea><div contenteditable="true"><i id="editable">z</i></div><div contenteditable="false" id="locked"></div></body>',
  { pretendToBeVisual: true },
);
for (const key of ["window", "document", "navigator", "HTMLElement", "HTMLDialogElement", "HTMLMediaElement", "Element", "customElements", "Node", "Text", "Comment", "Event", "MouseEvent", "CustomEvent", "MutationObserver", "getComputedStyle"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
globalThis.matchMedia = () => ({ matches: true });
const storeImport = `import { writable } from "${import.meta.resolve("svelte/store")}";`;
const mocks = {
  "src/lib/i18n": dataModule(storeImport + 'export const language = writable("it"); export const t = (value, _language, args = []) => value.replace(/\\{(\\d+)\\}/g, (_, index) => args[index]);'),
};
const { load } = createModuleLoader(mocks);
const { allowsNativeContextMenu } = await import(await load("src/lib/utils/context-menu.ts"));
const at = id => document.getElementById(id);

test("the native context menu is allowed on fields, editable content and selectable text only", () => {
  for (const id of ["field", "area", "selectable", "editable"]) assert.equal(allowsNativeContextMenu(at(id)), true, id);
  for (const id of ["outside", "plain", "locked"]) assert.equal(allowsNativeContextMenu(at(id)), false, id);
  assert.equal(allowsNativeContextMenu(null), false);
  assert.equal(allowsNativeContextMenu(document), false);
});

import assert from "node:assert/strict";
import { test } from "node:test";
import { JSDOM } from "jsdom";
import { compile } from "svelte/compiler";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { pretendToBeVisual: true });
for (const key of [
  "window", "document", "navigator", "Node", "Text", "Comment", "Element", "customElements", "HTMLElement", "HTMLInputElement", "HTMLTextAreaElement",
  "HTMLButtonElement", "HTMLMediaElement", "Event", "KeyboardEvent", "MouseEvent", "MutationObserver",
]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
HTMLElement.prototype.showPopover = function () {};
// jsdom has no Web Animations API; finish at once so lists close.
HTMLElement.prototype.animate = () => ({ set onfinish(callback) { callback(); } });
globalThis.matchMedia = () => ({ matches: false });
const { mount, unmount, flushSync } = await import("svelte");
const settle = async () => { for (let i = 0; i < 6; i++) { await new Promise((resolve) => setImmediate(resolve)); flushSync(); } };

const storeImport = `import { writable } from "${import.meta.resolve("svelte/store")}";`;
const stub = async (source) => dataModule(await createModuleLoader({}).resolveImports(compile(source, { generate: "client" }).js.code, "stub.svelte"));
const mocks = {
  "src/lib/i18n": dataModule(storeImport + 'export const language=writable("it"); export const t=(m,l,v=[])=>m.replace(/\\{(\\d+)\\}/g,(_,i)=>String(v[i]??""));'),
  "src/lib/services/invoke": dataModule("export const invoke=(...args)=>globalThis.extraInvoke(...args);"),
  "src/lib/stores/toast": dataModule("export const showToast=(...args)=>globalThis.extraToasts.push(args);"),
  "@tauri-apps/api/event": dataModule("export const listen=async(name,handler)=>{globalThis.extraListeners.set(name,handler);return()=>globalThis.extraListeners.delete(name);};"),
  "@tauri-apps/plugin-dialog": dataModule("export const open=async(...args)=>globalThis.extraDialog.open(...args); export const save=async(...args)=>globalThis.extraDialog.save(...args);"),
  "src/lib/components/ui/Dialog.svelte": await stub('<script>let {open,children,onClose}=$props();</script>{#if open}<div role="dialog">{@render children(onClose)}</div>{/if}'),
};
const { load } = createModuleLoader(mocks);

function reset(invoke) {
  globalThis.extraInvoke = async (command, args) => { globalThis.extraCalls.push([command, args]); return invoke(command, args); };
  globalThis.extraCalls = [];
  globalThis.extraToasts = [];
  globalThis.extraListeners = new Map();
  globalThis.extraDialog = { open: async () => null, save: async () => null };
}

const buttonWith = (target, label) => [...target.querySelectorAll("button")].find((button) => button.textContent.trim() === label);
const typeInto = (input, value) => { input.value = value; input.dispatchEvent(new Event("input", { bubbles: true })); };

async function mountComponent(path, props) {
  const Component = (await import(await load(path))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(Component, { target, props });
  await settle();
  return { target, dispose: async () => { await unmount(instance); target.remove(); } };
}

test("config model validates numbers inline and collects only changed entries", async () => {
  const model = await import(await load("src/lib/features/modding/mod-config-model.ts"));
  const entry = (overrides) => ({ key: "K", value: "", description: null, settingType: null, defaultValue: null, acceptableValues: [], acceptableRange: null, kind: "text", line: 1, ...overrides });
  assert.equal(model.validateEntry(entry({ settingType: "Int32" }), "abc"), null, "only number kinds are checked inline");

  const ranged = entry({ settingType: "Int32", value: "5", acceptableRange: ["1", "10"], kind: "integer" });
  assert.equal(model.validateEntry(ranged, "5"), null);
  assert.equal(model.validateEntry(ranged, "11"), "Il valore massimo è 10");
  assert.equal(model.validateEntry(ranged, "0"), "Il valore minimo è 1");
  assert.equal(model.validateEntry(ranged, "2.5"), "Inserisci un numero intero");
  assert.equal(model.validateEntry(ranged, ""), "Inserisci un numero");

  const config = { sections: [
    { name: "A", entries: [entry({ key: "x", value: "1", line: 1 }), entry({ key: "y", value: "2", line: 2 })] },
    { name: "B", entries: [entry({ key: "x", value: "3", line: 4 })] },
  ] };
  let changes = {};
  changes = model.setChange(changes, "A", config.sections[0].entries[0], "9");
  changes = model.setChange(changes, "A", config.sections[0].entries[1], "2");
  changes = model.setChange(changes, "B", config.sections[1].entries[0], "4");
  changes = model.setChange(changes, "B", config.sections[1].entries[0], "3");
  assert.deepEqual(model.collectEdits(config, changes), [{ section: "A", key: "x", value: "9", line: 1 }]);
  assert.equal(model.currentValue("A", config.sections[0].entries[0], changes), "9");

  // Repeated section and key names stay separate entries.
  const repeated = { sections: [
    { name: "General", entries: [entry({ key: "x", value: "1", line: 1 })] },
    { name: "General", entries: [entry({ key: "x", value: "1", line: 4 })] },
  ] };
  const edited = model.setChange({}, "General", repeated.sections[1].entries[0], "2");
  assert.equal(model.currentValue("General", repeated.sections[0].entries[0], edited), "1");
  assert.deepEqual(model.collectEdits(repeated, edited), [{ section: "General", key: "x", value: "2", line: 4 }]);
});

test("exchange model validates codes and file names", async () => {
  const model = await import(await load("src/lib/features/modding/mod-profile-exchange-model.ts"));
  assert.equal(model.normalizeProfileCode("  123E4567-E89B-12D3-A456-426614174000 "), "123e4567-e89b-12d3-a456-426614174000");
  assert.equal(model.normalizeProfileCode("not-a-code"), null);
  assert.equal(model.exportFileName('My: "Profile"?'), "My- -Profile--.r2z");
  assert.equal(model.exportFileName("..."), "profile.r2z");
});

const cfgText = "[General]\nEnabled = true\nMode = Easy\nSpeed = 1.5\nGreeting = Hi\n";
const cfgFile = {
  relativePath: "BepInEx.cfg",
  text: cfgText,
  bepinex: {
    sections: [{
      name: "General",
      entries: [
        { key: "Enabled", value: "true", description: "Turns it on", settingType: "Boolean", defaultValue: "true", acceptableValues: [], acceptableRange: null, kind: "boolean", line: 2 },
        { key: "Mode", value: "Easy", description: null, settingType: "Mode", defaultValue: "Easy", acceptableValues: ["Easy", "Hard"], acceptableRange: null, kind: "choice", line: 3 },
        { key: "Speed", value: "1.5", description: null, settingType: "Single", defaultValue: "1", acceptableValues: [], acceptableRange: ["0", "10"], kind: "decimal", line: 4 },
        { key: "Greeting", value: "Hi", description: null, settingType: "String", defaultValue: "Hello", acceptableValues: [], acceptableRange: null, kind: "text", line: 5 },
      ],
    }],
  },
};
const noteFile = { relativePath: "notes.txt", text: "plain", bepinex: null };
const listing = [
  { relativePath: "BepInEx.cfg", size: 2048, modified: 1700000000 },
  { relativePath: "notes.txt", size: 5, modified: 1700000000 },
];

function configInvoke(files = listing) {
  return async (command, args) => {
    if (command === "list_mod_config_files") return files;
    if (command === "read_mod_config_file") return args.relativePath === "notes.txt" ? noteFile : cfgFile;
    return undefined;
  };
}

test("config editor saves only changed entries and resets values to their default", async () => {
  reset(configInvoke());
  const dirtyStates = [];
  const { target, dispose } = await mountComponent("src/lib/features/modding/ModConfigEditor.svelte", { gameId: "g", profileId: "p", onDirtyChange: (dirty) => dirtyStates.push(dirty) });
  try {
    assert.deepEqual(globalThis.extraCalls.slice(0, 2), [["list_mod_config_files", { gameId: "g", profileId: "p" }], ["read_mod_config_file", { gameId: "g", profileId: "p", relativePath: "BepInEx.cfg" }]]);
    assert.ok(target.textContent.includes("Turns it on"));
    assert.equal(buttonWith(target, "Salva").disabled, true);

    typeInto(target.querySelector("#mod-config-line-5"), "Hey");
    await settle();
    assert.equal(buttonWith(target, "Salva").disabled, false);
    assert.equal(dirtyStates.at(-1), true);
    target.querySelector('input[type="checkbox"]').click();
    await settle();

    const resetButtons = [...target.querySelectorAll('button[aria-label="Ripristina il valore predefinito"]')];
    assert.equal(resetButtons.filter((button) => !button.disabled).length, 3, "Greeting, Speed and the toggled Enabled differ from their defaults");
    typeInto(target.querySelector("#mod-config-line-4"), "99");
    await settle();
    assert.equal(buttonWith(target, "Salva").disabled, true, "an out of range number blocks saving");
    const speed = target.querySelector("#mod-config-line-4");
    assert.equal(speed.getAttribute("aria-invalid"), "true");
    assert.equal(globalThis.extraToasts.length, 0);
    speed.dispatchEvent(new Event("blur"));
    assert.equal(globalThis.extraToasts.length, 0, "leaving a field shows no toast");
    assert.ok(target.textContent.includes("Il valore massimo è 10"), "the hint line shows the error");
    typeInto(target.querySelector("#mod-config-line-4"), "1.5");
    await settle();
    assert.equal(buttonWith(target, "Salva").disabled, false);

    buttonWith(target, "Salva").click();
    await settle();
    const save = globalThis.extraCalls.find(([command]) => command === "save_mod_config_entries");
    assert.deepEqual(save[1], {
      gameId: "g", profileId: "p", relativePath: "BepInEx.cfg",
      edits: [{ section: "General", key: "Enabled", value: "false", line: 2 }, { section: "General", key: "Greeting", value: "Hey", line: 5 }],
    });
    assert.equal(globalThis.extraToasts.at(-1)[1], "success");
    assert.equal(dirtyStates.at(-1), false, "the file is re-read after saving");
  } finally { await dispose(); }
});

test("config editor guards unsaved edits and shows plain files as raw text only", async () => {
  reset(configInvoke());
  const { target, dispose } = await mountComponent("src/lib/features/modding/ModConfigEditor.svelte", { gameId: "g", profileId: "p" });
  try {
    typeInto(target.querySelector("#mod-config-line-5"), "Changed");
    await settle();
    assert.equal([...target.querySelectorAll("button")].find((button) => button.getAttribute("aria-label")?.startsWith("Apri con")).disabled, true, "the system editor waits for the unsaved edits");
    const fileButton = [...target.querySelectorAll("aside button")].find((button) => button.textContent.includes("notes.txt"));
    fileButton.click();
    await settle();
    assert.ok(target.querySelector('[role="dialog"]'), "switching with unsaved edits asks first");
    assert.equal(globalThis.extraCalls.filter(([command]) => command === "read_mod_config_file").length, 1);
    buttonWith(target, "Continua a modificare").click();
    await settle();
    assert.equal(target.querySelector('[role="dialog"]'), null);
    assert.equal(target.querySelector("#mod-config-line-5").value, "Changed");

    fileButton.click();
    await settle();
    buttonWith(target, "Scarta modifiche").click();
    await settle();
    assert.equal(globalThis.extraCalls.at(-1)[1].relativePath, "notes.txt");
    assert.equal(target.querySelector("textarea").value, "plain");
    assert.equal(target.querySelector('input[name="mod-config-mode"]'), null, "no form mode for plain files");

  } finally { await dispose(); }
});

const code = "123e4567-e89b-12d3-a456-426614174000";
const outcome = {
  profile: { id: "new", gameId: "g", name: "Shared", createdAt: 1 },
  installed: ["A-B-1.0.0", "C-D-2.0.0"],
  skippedFiles: ["x.exe"],
  missingPackages: ["Gone-Mod-1.0.0"],
  warnings: [],
};

test("import dialog imports a code with progress, a summary and the new profile", async () => {
  let finish;
  reset((command) => (command === "cancel_mod_install" ? undefined : new Promise((resolve) => { finish = resolve; })));
  const imported = [];
  const { target, dispose } = await mountComponent("src/lib/features/modding/ProfileImportDialog.svelte", { open: true, gameId: "g", activeProfileId: null, onClose() {}, onImported: (profile) => imported.push(profile) });
  try {
    target.querySelector('input[name="mod-profile-import-source"][value="code"]').click();
    await settle();
    typeInto(target.querySelector("#mod-profile-import-code"), "bad");
    await settle();
    assert.deepEqual(globalThis.extraToasts, []);
    target.querySelector("#mod-profile-import-code").dispatchEvent(new Event("blur"));
    await settle();
    assert.deepEqual(globalThis.extraToasts, [], "leaving the field does not validate");
    buttonWith(target, "Importa").click();
    await settle();
    assert.equal(target.querySelector("#mod-profile-import-code").getAttribute("aria-invalid"), "true");
    assert.match(globalThis.extraToasts[0][0], /Il codice deve avere il formato/);
    assert.ok(!target.textContent.includes("Il codice deve avere il formato"));
    typeInto(target.querySelector("#mod-profile-import-code"), ` ${code.toUpperCase()} `);
    typeInto(target.querySelector("#mod-profile-import-name"), " Shared ");
    await settle();
    buttonWith(target, "Importa").click();
    await settle();
    const [command, args] = globalThis.extraCalls.at(-1);
    assert.equal(command, "import_mod_profile_code");
    assert.deepEqual({ ...args, operationId: undefined }, { gameId: "g", code, profileName: "Shared", operationId: undefined, targetProfileId: undefined });
    assert.match(args.operationId, /^[0-9a-f-]{36}$/);
    assert.equal(buttonWith(target, "Annulla"), undefined, "nothing to cancel before the first event");

    const emit = (payload) => globalThis.extraListeners.get("modding-install-progress")({ payload });
    // An install started elsewhere into another new profile, without this import's operation id.
    emit({ profileId: "other", operationId: null, cancellable: true, package: "Z-Z-1.0.0", stage: "downloading", current: 1, total: 1, downloadedBytes: 1, totalBytes: 2 });
    await settle();
    assert.ok(!target.textContent.includes("Z Z"), "events of other operations are ignored");
    emit({ profileId: "new", operationId: args.operationId, cancellable: false, package: "A-B-1.0.0", stage: "extracting", current: 1, total: 2, downloadedBytes: null, totalBytes: null });
    await settle();
    assert.ok(target.textContent.includes("Estrazione"));
    assert.equal(buttonWith(target, "Annulla"), undefined, "extraction cannot be cancelled");
    emit({ profileId: "new", operationId: args.operationId, cancellable: true, package: "A-B-1.0.0", stage: "downloading", current: 2, total: 2, downloadedBytes: 10, totalBytes: 100 });
    await settle();
    assert.ok(target.textContent.includes("Pacchetto 2 di 2"));
    assert.equal(target.querySelector('[role="progressbar"]').getAttribute("aria-valuenow"), "10");

    buttonWith(target, "Annulla").click();
    await settle();
    assert.deepEqual(globalThis.extraCalls.at(-1), ["cancel_mod_install", { profileId: "new" }]);

    finish(outcome);
    await settle();
    assert.deepEqual(imported, [outcome.profile]);
    assert.ok(globalThis.extraToasts.some(([message, tone]) => message === 'Profilo "Shared" importato: 2 mod installate.' && tone === "success"));
    assert.ok(globalThis.extraToasts.some(([, tone, options]) => tone === "warning" && options.detail.includes("Gone-Mod-1.0.0")));
    assert.ok(globalThis.extraToasts.some(([, tone, options]) => tone === "warning" && options.detail.includes("x.exe")));
    assert.ok(target.textContent.includes('Profilo "Shared" importato: 2 mod installate.'), "the dialog keeps the outcome");
    assert.equal(globalThis.extraListeners.size, 0, "the progress listener is released");
  } finally { await dispose(); }
});


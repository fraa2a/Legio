import assert from "node:assert/strict";
import { test } from "node:test";
import { get } from "svelte/store";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const { load } = createModuleLoader({
  "src/lib/i18n": dataModule("export const t = value => value;"),
  "src/lib/services/data-transfer": dataModule(`
    const backend = globalThis.dataTransferBackend;
    export const exportUserData = async path => backend.exportTo(path);
    export const stageUserDataImport = async path => backend.stage(path);
  `),
  "src/lib/services/database-recovery": dataModule(`
    export const restartApp = async () => { globalThis.dataTransferBackend.restarts++; };
  `),
  "src/lib/services/dialog": dataModule(`
    const backend = globalThis.dataTransferBackend;
    export const pickDataExportPath = async name => backend.savePath(name);
    export const pickDataImportFile = async () => backend.openPath();
  `),
});
const backend = globalThis.dataTransferBackend = {};
const transfer = await import(await load("src/lib/stores/data-transfer.ts"));

function resetBackend() {
  Object.assign(backend, {
    restarts: 0,
    exported: [],
    staged: [],
    savePath: async name => `/exports/${name}`,
    openPath: async () => "/exports/legio-dati.zip",
    exportTo: async path => { backend.exported.push(path); },
    stage: async path => { backend.staged.push(path); },
  });
  transfer.dataTransfer.set({ pending: null, importPath: null, error: null });
}

test("a rejected import shows the error without restarting", async () => {
  resetBackend();
  backend.stage = async () => { throw "This export uses a newer database version; update Legio first"; };
  await transfer.chooseImportFile();
  await transfer.confirmImport();
  assert.equal(backend.restarts, 0);
  assert.equal(get(transfer.dataTransfer).pending, null);
  assert.equal(get(transfer.dataTransfer).error, "This export uses a newer database version; update Legio first");
  transfer.cancelImport();
  assert.deepEqual(get(transfer.dataTransfer), { pending: null, importPath: null, error: null });
});

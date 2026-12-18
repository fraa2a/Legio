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
    export const discardUserDataImport = async () => backend.discard();
  `),
  "src/lib/services/database-recovery": dataModule(`
    export const restartApp = async () => { const backend = globalThis.dataTransferBackend; backend.restarts++; await backend.restart(); };
  `),
  "src/lib/services/dialog": dataModule(`
    const backend = globalThis.dataTransferBackend;
    export const pickDataExportPath = async name => backend.savePath(name);
    export const pickDataImportFile = async () => backend.openPath();
  `),
});
const backend = globalThis.dataTransferBackend = {};
const transfer = await import(await load("src/lib/stores/data-transfer.ts"));
const history = await import(await load("src/lib/stores/notifications.ts"));
const toast = await import(await load("src/lib/stores/toast.ts"));
const latestNotice = () => get(history.notifications)[0];

function resetBackend() {
  for (const notice of get(toast.toast)) toast.dismissToast(notice.id);
  history.clearNotifications();
  Object.assign(backend, {
    restarts: 0,
    exported: [],
    staged: [],
    pendingOnDisk: null,
    restart: async () => {},
    discard: async () => { backend.pendingOnDisk = null; },
    savePath: async name => `/exports/${name}`,
    openPath: async () => "/exports/legio-dati.zip",
    exportTo: async path => { backend.exported.push(path); },
    stage: async path => { backend.staged.push(path); backend.pendingOnDisk = path; },
  });
  transfer.dataTransfer.set({ pending: null, importPath: null, discardRequired: false });
}

test("a rejected import shows the error without restarting", async () => {
  resetBackend();
  backend.stage = async () => { throw "This export uses a newer database version; update Legio first"; };
  await transfer.chooseImportFile();
  await transfer.confirmImport();
  assert.equal(backend.restarts, 0);
  assert.equal(get(transfer.dataTransfer).pending, null);
  assert.equal(latestNotice().detail, "This export uses a newer database version; update Legio first");
  await transfer.cancelImport();
  assert.deepEqual(get(transfer.dataTransfer), { pending: null, importPath: null, discardRequired: false });
});

test("restart failure disarms the selected backup even when the dialog is dismissed", async () => {
  resetBackend();
  backend.restart = async () => { throw "restart failed"; };
  await transfer.chooseImportFile();
  await transfer.confirmImport();
  assert.equal(backend.pendingOnDisk, null);
  assert.equal(latestNotice().detail, "restart failed");
  await transfer.cancelImport();
  assert.equal(get(transfer.dataTransfer).importPath, null);
});

test("cleanup failure is explicit; retry cancellation before accepting another backup", async () => {
  resetBackend();
  backend.restart = async () => { throw "restart failed"; };
  backend.discard = async () => { throw "disk denied"; };
  await transfer.chooseImportFile();
  await transfer.confirmImport();
  assert.equal(get(transfer.dataTransfer).discardRequired, true);
  assert.match(latestNotice().detail, /disk denied/);
  await transfer.cancelImport();
  assert.equal(get(transfer.dataTransfer).importPath, "/exports/legio-dati.zip");
  await transfer.confirmImport();
  assert.equal(backend.restarts, 1);
  backend.discard = async () => { backend.pendingOnDisk = null; };
  await transfer.cancelImport();
  assert.equal(backend.pendingOnDisk, null);
  assert.equal(get(transfer.dataTransfer).importPath, null);
});

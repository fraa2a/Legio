import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { test } from 'node:test';
import { createRequire } from 'node:module';
import { compile } from 'svelte/compiler';
import { createModuleLoader, dataModule } from './test_module_loader.mjs';
const require = createRequire(new URL('../package.json', import.meta.url));
const { JSDOM } = require('jsdom');
const dom = new JSDOM('<!doctype html><html><body></body></html>', { pretendToBeVisual: true });
for (const key of ['window','document','navigator','HTMLElement','HTMLDialogElement','HTMLMediaElement','HTMLInputElement','Element','customElements','Node','Text','Comment','Event','KeyboardEvent','MouseEvent','CustomEvent','MutationObserver','getComputedStyle']) Object.defineProperty(globalThis,key,{ configurable:true,value:dom.window[key] });
globalThis.requestAnimationFrame = cb => setTimeout(cb, 0);
globalThis.cancelAnimationFrame = clearTimeout;
const modalOwners = new WeakMap();
HTMLDialogElement.prototype.showModal = function() {
  modalOwners.set(this, document.activeElement);
  this.setAttribute('open','');
  this.modal = true;
};
HTMLDialogElement.prototype.close = function() {
  this.removeAttribute('open');
  this.modal = false;
  modalOwners.get(this)?.focus();
};
const svelteUrl = 'file://' + require.resolve('svelte');
const storeUrl = 'file://' + require.resolve('svelte/store');
const { mount, unmount, flushSync } = await import(svelteUrl);
const { get } = await import(storeUrl);
const storeImport = `import { writable } from ${JSON.stringify(storeUrl)};`;
const empty = dataModule('export default () => {};');
const d = dataModule;
const mocks = {
 'src/lib/services/theme-presets.json': d('export default ' + JSON.stringify(require('./src/lib/services/theme-presets.json')) + ';'),
 'src/lib/i18n': d(storeImport + 'export const language=writable("it");export const t=(value,_language,args=[])=>value.replace(/\\{(\\d+)\\}/g,(_,i)=>args[i]);'),
 'src/lib/utils/motion': d('export const reducedMotion=true; export const popoverDuration = 0; export const popoverEasing = "linear";export const fadeDuration=0;export const pageTransitionDuration=0;'),
 'src/lib/stores/window-activity': d(storeImport + 'export const windowActive=writable(true); export const windowVisible=writable(true);'),
 'src/lib/services/local-state': d('export const getSettings=async()=>globalThis.frontendRepro.current;export const saveSettings=value=>globalThis.frontendRepro.saveSettings(value);'),
 'src/lib/services/dialog': d('export const pickGameDirectory=async()=>globalThis.frontendRepro.pickedDirectory??null;export const pickExecutableFile=async()=>null;'),
 'src/lib/features/settings/SourceSettings.svelte': empty,
 'src/lib/features/settings/LibrarySettings.svelte': empty,
 'src/lib/components/ui/ErrorBanner.svelte': empty,
 'src/lib/stores/bootstrap': d('export const configureSteamScanInterval=()=>{};'),
 'src/lib/services/app-updater': d(storeImport + 'export const updateState=writable({});export const checkForAppUpdate=()=>{};export const installAppUpdate=()=>{};'),
 'src/lib/services/downloads': d(`
 export const listDownloads=async()=>({jobs:[],hasUnfinishedWork:false});export const getDownloadBandwidthLimit=async()=>globalThis.frontendRepro.bandwidth;
 export const getInstalledFolderInfo=async()=>({directory:(globalThis.frontendRepro.current.downloadPath??'/old')+'/installed',freeBytes:300,totalBytes:500});export const openInstalledFolder=async()=>{};
 export const setDownloadBandwidthLimit=async value=>{globalThis.frontendRepro.bandwidth=value;globalThis.frontendRepro.bandwidthCalls.push(value);};
 export const isActiveDownloadStatus=()=>false;export const isFinishedDownloadStatus=()=>false;
 export const cancelDownload=()=>{};export const pauseDownload=()=>{};export const queueDownload=()=>{};export const removeDownload=()=>{};
 export const removeFinishedDownloads=()=>{};export const reorderDownloads=()=>{};export const resumeDownload=()=>{};export const retryDownload=()=>{};`),
 'src/lib/stores/games': d(storeImport + 'export const games=writable({data:[],error:null});games.load=async()=>{};export const hiddenSteamGames=writable({data:[],error:null});hiddenSteamGames.load=async()=>{};hiddenSteamGames.reload=async()=>{};export const restoreSteamGame=async()=>{};export const reconcileGame=()=>{};export const saveGame=async()=>{};'),
 'src/lib/stores/steam-library': d('export const importSteamLibrary=async()=>{};'),
 'src/lib/services/manual-import': d(`export const scanGameExecutables=(directory)=>globalThis.frontendRepro.scans.get(directory).promise;
 export const importManualGame=()=>{};export const setGameExecutable=()=>{};`),
 'src/lib/stores/app-info': d(storeImport+'export const appInfo=writable({data:{platform:"linux",trayAvailable:true}});'),
 'src/lib/services/steam-accounts': d(`export const inspectSteamGameLaunch=async()=>({status:'unknown',steamRunning:true,steamGameRunning:globalThis.frontendRepro.steamGameRunning,requiresConfirmation:globalThis.frontendRepro.steamGameRunning,targetAccountName:'saved'});
 export const listGameLaunchStates=async()=>[];export const cancelGameLaunch=()=>{};export const onGameLaunchStates=()=>{};export const onShortcutLaunchFailure=()=>{};export const stopGame=()=>{};`),
 'src/lib/services/launch': d(`export const launchGame=async(id,profile,confirmed)=>{globalThis.frontendRepro.launchCalls.push({id,confirmed});if(!confirmed&&globalThis.frontendRepro.steamGameRunning)throw new Error("Confirm closing Steam and its running game before switching to this game's saved account.");};`),
 'src/lib/services/game-settings': d('export const getCompatibilityLogsDirectory=async()=>"/logs";export const usesCompatibilityRunner=(game,platform)=>platform==="linux"&&(game.executablePath===null||game.executablePath.toLowerCase().endsWith(".exe"));'),
 'src/lib/services/window': d('export const hideWindow=async()=>{};export const showWindow=async()=>{};'),
 'src/lib/stores/toast': d('export const showToast=()=>{};'),
};
globalThis.frontendRepro={current:{},bandwidth:1049,bandwidthCalls:[],scans:new Map(),launchCalls:[],steamGameRunning:true,saveSettings:async value=>{globalThis.frontendRepro.current=value;return value;}};
const loader=createModuleLoader(mocks);
const settle=async()=>{for(let i=0;i<6;i++){await new Promise(resolve=>setImmediate(resolve));flushSync();}};
const defer=()=>{let resolve,reject;const promise=new Promise((r,j)=>{resolve=r;reject=j;});return {promise,resolve,reject};};
const settingsModule=await import(await loader.load('src/lib/stores/settings.ts'));
const {settings,defaultSettings}=settingsModule;
settings.set(structuredClone(defaultSettings));

const downloads=await import(await loader.load('src/lib/stores/downloads.ts'));
const DownloadSettings=(await import(await loader.load('src/lib/features/settings/DownloadSettings.svelte'))).default;
const LibrarySourcesSettings=(await import(await loader.load('src/lib/features/settings/LibrarySourcesSettings.svelte'))).default;
const manual=await import(await loader.load('src/lib/stores/manual-import.ts'));

test("display rounding does not save a bandwidth limit", async () => {
let target, instance;
// Actual DownloadSettings mounts from a persisted precise byte count, without any user input.
downloads.bandwidthLimit.set(1049);

target=document.createElement('div');document.body.append(target);instance=mount(DownloadSettings,{target});await settle();
assert.equal(target.querySelector('#download-bandwidth-limit').value,'0');await new Promise(resolve=>setTimeout(resolve,550));await settle();
assert.deepEqual(frontendRepro.bandwidthCalls,[]);assert.equal(get(downloads.bandwidthLimit).data,1049);
await unmount(instance);target.remove();
});

test("bandwidth stops map saved limits to the nearest stop", async () => {
const stops=await import(await loader.load('src/lib/features/settings/bandwidth-stops.ts'));
assert.equal(stops.nearestStop(0),stops.unlimitedStop);assert.equal(stops.stopBytes(stops.unlimitedStop),0);
assert.equal(stops.nearestStop(1049),0);assert.equal(stops.stopBytes(stops.nearestStop(9*1024*1024)),10*1024*1024);
const mb=1024*1024;assert.equal(stops.parseMegabytes('15'),15*mb);assert.equal(stops.parseMegabytes('999'),200*mb);assert.equal(stops.parseMegabytes('0.2'),mb);
assert.equal(stops.parseMegabytes(''),0);assert.equal(stops.parseMegabytes('-3'),0);assert.equal(stops.parseMegabytes('abc'),null);
});

test("obsolete scans cannot overwrite a newer directory or reset", async () => {
// Actual manual import store, delayed scan responses from two folders.

frontendRepro.scans.set('/A',defer());frontendRepro.scans.set('/B',defer());
const a=manual.rescanDirectory('/A');const b=manual.rescanDirectory('/B');
frontendRepro.scans.get('/B').resolve({candidates:[{path:'/B/game.exe'}],selectedPath:'/B/game.exe'});await b;
frontendRepro.scans.get('/A').resolve({candidates:[{path:'/A/game.exe'}],selectedPath:'/A/game.exe'});await a;
assert.equal(get(manual.manualImport).directory,'/B');assert.equal(get(manual.manualImport).selectedPath,'/B/game.exe');
frontendRepro.scans.set('/A',defer());const closing=manual.rescanDirectory('/A');manual.resetManualImport();
frontendRepro.scans.get('/A').resolve({candidates:[{path:'/A/game.exe'}],selectedPath:'/A/game.exe'});await closing;
assert.equal(get(manual.manualImport).directory,null);assert.equal(get(manual.manualImport).selectedPath,null);
});

test("concurrent preference edits merge against the last saved document", async () => {
let target, instance;
// Actual GeneralSettings and nested DiscordPresenceSettings submit stale full snapshots concurrently.
settings.set(structuredClone(defaultSettings));const saves=[];
frontendRepro.saveSettings=value=>{const pending=defer();saves.push({value,pending});return pending.promise;};
const GeneralSettings=(await import(await loader.load('src/lib/features/settings/GeneralSettings.svelte'))).default;
target=document.createElement('div');document.body.append(target);instance=mount(GeneralSettings,{target});await settle();
const checkboxFor=label=>[...target.querySelectorAll('label')].find(element=>element.textContent.includes(label)).querySelector('input');
checkboxFor('Nascondi Legio').click();await settle();const discord=checkboxFor('Mostra la tua attività su Discord');assert.equal(discord.disabled,false);discord.click();await settle();
assert.equal(saves.length,1);assert.equal(saves[0].value.hideOnGameStart,false);
saves[0].pending.resolve(saves[0].value);await settle();assert.equal(saves.length,2);assert.equal(saves[1].value.hideOnGameStart,false);assert.equal(saves[1].value.discordPresence.enabled,false);saves[1].pending.resolve(saves[1].value);await settle();
assert.equal(get(settings).data.hideOnGameStart,false);assert.equal(get(settings).data.discordPresence.enabled,false);
await unmount(instance);target.remove();
});

test("unknown Steam account opens the confirmation dialog while Steam runs a game", async () => {
// Actual launch store receives an inspection produced by native unknown-active-account path.
const launch=await import(await loader.load('src/lib/stores/launch.ts'));
await launch.playGame({id:'steam-game',steamInstallPath:'/steam/game',executablePath:null});
assert.equal(get(launch.accountSwitchGame).id,'steam-game');assert.deepEqual(frontendRepro.launchCalls,[]);assert.equal(get(launch.launchError),null);launch.dismissAccountSwitch();
});

test("changing download root reloads installed folder and disk information", async () => {
let target, instance;
// Changing the download root updates settings but never invalidates installed-folder metadata.
settings.set({...structuredClone(defaultSettings), downloadPath:null});
downloads.bandwidthLimit.set(0);
downloads.installedFolder.set({directory:'/old/installed',freeBytes:100,totalBytes:200});
frontendRepro.pickedDirectory='/new';frontendRepro.saveSettings=async value=>{frontendRepro.current=value;return value;};
target=document.createElement('div');document.body.append(target);instance=mount(LibrarySourcesSettings,{target});await settle();
[...target.querySelectorAll('button')].find(button=>button.textContent.includes('Imposta cartella...')).click();await settle();
assert.equal(get(settings).data.downloadPath,'/new');assert.equal(get(downloads.installedFolder).data.directory,'/new/installed');assert.equal(get(downloads.installedFolder).data.freeBytes,300);
assert.ok(target.textContent.includes('/new'));assert.ok(target.textContent.includes('/new/installed'));
await unmount(instance);target.remove();
});

test("closing game settings flushes the final draft after an in-flight save", async () => {
let target, instance;
// Actual per-game panel snapshots across category destruction while a previous save is awaiting its reply.
const nativeSaves=[];frontendRepro.nativeConfig={arguments:[],workingDirectory:null,environment:{}};
frontendRepro.saveNative=value=>{frontendRepro.nativeConfig=structuredClone(value);const pending=defer();nativeSaves.push({value,pending});return pending.promise;};
const nativeMocks={...mocks,
 'src/lib/stores/app-info':d(storeImport+'export const appInfo=writable({status:"ready",data:{platform:"windows"}});'),
 'src/lib/services/game-settings':d(`
 export const emptyGameCompatibilityOverrides={};export const getCompatibilityDefaults=async()=>({});export const getGameCompatibilityOverrides=async()=>({});
 export const getGameOnlineFixDetected=async()=>false;export const listCompatibilityRunners=async()=>({});export const saveGameCompatibilityOverrides=async()=>({});
 export const isGraphicsRenderer=()=>false;export const isWaylandMode=()=>false;export const usesCompatibilityRunner=(game,platform)=>platform==="linux"&&(game.executablePath===null||game.executablePath.toLowerCase().endsWith(".exe"));
 export const getNativeLaunchConfig=async()=>structuredClone(globalThis.frontendRepro.nativeConfig);
 export const saveNativeLaunchConfig=async(id,value)=>globalThis.frontendRepro.saveNative(value);`),
};
const nativeLoader=createModuleLoader(nativeMocks);
const GameSettingsPanel=(await import(await nativeLoader.load('src/lib/features/library/GameSettingsPanel.svelte'))).default;
const manualGame={id:'native-game',name:'Native Game',steamAppId:null,steamInstallPath:null,executablePath:'C:/game.exe'};
target=document.createElement('div');document.body.append(target);instance=mount(GameSettingsPanel,{target,props:{game:manualGame,section:'launch',cache:{}}});await settle();
const edit=(input,value)=>{input.value=value;input.dispatchEvent(new Event('input',{bubbles:true}));};
edit(target.querySelector('#native-arguments'),'-a');await settle();await new Promise(resolve=>setTimeout(resolve,600));await settle();assert.equal(nativeSaves.length,1);
edit(target.querySelector('#native-arguments'),'-b');await settle();
assert.equal(target.querySelector('#native-arguments').value,'-b');
await unmount(instance);target.remove();
nativeSaves[0].pending.resolve(nativeSaves[0].value);await settle();
assert.equal(nativeSaves.length,2);assert.deepEqual(frontendRepro.nativeConfig.arguments,['-b']);nativeSaves[1].pending.resolve(nativeSaves[1].value);await settle();
});

test("fullscreen artwork uses a native modal and restores its opener", async () => {
  const viewerLoader = createModuleLoader({ ...mocks, "src/lib/features/library/SteamArtwork.svelte": empty });
  const ArtworkViewer = (await import(await viewerLoader.load("src/lib/features/library/ArtworkViewer.svelte"))).default;
  const opener = document.createElement("button");
  const target = document.createElement("div");
  document.body.append(opener, target);
  opener.focus();
  let closed = 0;
  const instance = mount(ArtworkViewer, { target, props: { steamAppId: 1, asset: "hero", onClose: () => closed++ } });
  try {
    await settle();
    const dialog = target.querySelector("dialog");
    assert.ok(dialog, "fullscreen artwork must participate in the browser modal lifecycle");
    assert.equal(dialog.open, true);
    dialog.dispatchEvent(new Event("cancel", { cancelable: true }));
    assert.equal(closed, 1);
    let parentEscapes = 0;
    target.addEventListener("keydown", () => parentEscapes++);
    dialog.dispatchEvent(new dom.window.KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    assert.equal(closed, 2);
    assert.equal(parentEscapes, 0, "closing artwork must not close its parent dialog");
  } finally {
    await unmount(instance);
    assert.equal(document.activeElement, opener);
    opener.remove(); target.remove();
  }
});

async function compileStubModule(source, name = 'stub.svelte') {
  const compiled = compile(source, { generate: 'client' }).js.code;
  return dataModule(await createModuleLoader({}).resolveImports(compiled, name));
}

async function createPanelStub(name, body = '') {
  const source = `<script>globalThis.settingsLazyFixture.mounted.push(${JSON.stringify(name)});</script><section data-panel=${JSON.stringify(name)}>${body || name}</section>`;
  return (await import(await compileStubModule(source, `stub-${name}.svelte`))).default;
}

async function mountSettingsDialog(loadImpl, initialCategory = 'general', accent = '#3b82f6') {
  const calls = [];
  globalThis.settingsLazyFixture = {
    mounted: [],
    load: (category) => {
      calls.push(category);
      return loadImpl(category);
    },
  };
  const dialogLoader = createModuleLoader({
    ...mocks,
    'src/assets/logo.png': d('export default "";'),
    'src/lib/components/ui/Icon.svelte': await compileStubModule('<span></span>', 'stub-icon.svelte'),
    'src/lib/stores/app-info': d(storeImport + 'export const appInfo=writable({data:{platform:"linux",version:"1.0.0",trayAvailable:true}});'),
    'src/lib/features/settings/GeneralSettings.svelte': await compileStubModule(
      '<script>globalThis.settingsLazyFixture.mounted.push("general");</script><section data-panel="general">General</section>',
      'stub-general.svelte',
    ),
    'src/lib/features/settings/settings-panels': d('export const loadSettingsPanel = (category) => globalThis.settingsLazyFixture.load(category);'),
  });
  const navigation = await import(await dialogLoader.load('src/lib/stores/navigation.ts'));
  navigation.settingsCategory.set(initialCategory);
  const SettingsDialog = (await import(await dialogLoader.load('src/lib/features/settings/SettingsDialog.svelte'))).default;
  const opener = document.createElement('button');
  opener.textContent = 'Open settings';
  const target = document.createElement('div');
  document.body.append(opener, target);
  opener.focus();
  let closed = 0;
  let instance = mount(SettingsDialog, {
    target,
    props: { accent, onClose: () => { closed += 1; } },
  });
  flushSync();
  const cleanup = async () => {
    if (instance) {
      await unmount(instance);
      instance = null;
    }
    opener.remove();
    target.remove();
  };
  return {
    opener,
    target,
    navigation,
    calls,
    mounted: globalThis.settingsLazyFixture.mounted,
    get closed() { return closed; },
    unmountDialog: async () => {
      if (instance) {
        await unmount(instance);
        instance = null;
      }
    },
    cleanup,
  };
}

test("settings dialog mounts synchronously and closes on Escape while a panel loads", async () => {
  const pendingDownloads = defer();
  const downloadsPanel = await createPanelStub('downloads');
  let backgroundNavigations = 0;
  // Mirrors TitleBar.svelte's window Escape guard.
  const onWindowKeydown = (event) => {
    if (event.key !== 'Escape' || event.defaultPrevented) return;
    if (document.querySelector("dialog[open], [aria-modal='true']") !== null) return;
    backgroundNavigations += 1;
  };
  window.addEventListener('keydown', onWindowKeydown);
  const fixture = await mountSettingsDialog(() => pendingDownloads.promise, 'downloads');
  try {
    const modal = document.querySelector("dialog[open], [aria-modal='true']");
    assert.ok(modal, "dialog[open] must exist synchronously before the secondary panel resolves");
    assert.equal(modal.tagName, 'DIALOG');
    assert.equal(modal.open, true);
    assert.equal(document.activeElement, modal, "focus moves into the dialog synchronously");
    assert.ok(fixture.target.querySelector('nav[aria-label="Categorie delle impostazioni"]'), "navigation mounts synchronously");
    const status = fixture.target.querySelector('[role="status"]');
    assert.ok(status, "loading status indicator renders while panel chunk is pending");
    assert.equal(status.textContent.trim(), 'Caricamento...');
    assert.deepEqual(fixture.calls, ['downloads']);

    // A synthetic Escape on window while the dialog is open must not trigger background navigation.
    window.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    assert.equal(backgroundNavigations, 0);

    // Pressing Escape inside the dialog while the chunk is still pending closes immediately and restores focus.
    modal.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    flushSync();
    assert.equal(fixture.closed, 1);
    assert.equal(backgroundNavigations, 0, "Escape closing settings must not leak to background navigation");
    assert.equal(modal.open, false);
    assert.equal(document.activeElement, fixture.opener, "focus must return to the opener on close");

    await fixture.unmountDialog();
    pendingDownloads.resolve({ kind: 'single', component: downloadsPanel });
    await settle();
    assert.deepEqual(fixture.mounted, [], "a panel resolving after dialog close must be discarded");
  } finally {
    window.removeEventListener('keydown', onWindowKeydown);
    await fixture.cleanup();
  }
});

test("settings dialog keeps general settings eager", async () => {
  const fixture = await mountSettingsDialog(() => {
    throw new Error('should not load secondary panel for general');
  }, 'general');
  try {
    assert.ok(document.querySelector("dialog[open]"));
    assert.ok(fixture.target.querySelector('[data-panel="general"]'));
    assert.equal(fixture.target.querySelector('[role="status"]'), null);
    assert.deepEqual(fixture.calls, []);
    assert.deepEqual(fixture.mounted, ['general']);
  } finally {
    await fixture.cleanup();
  }
});

test("rapid settings category switches discard stale panel loads", async () => {
  const pending = new Map();
  const fixture = await mountSettingsDialog((category) => {
    const deferred = defer();
    pending.set(`${category}:${fixture.calls.length}`, deferred);
    return deferred.promise;
  }, 'general');
  const downloadsPanel = await createPanelStub('downloads');
  const appearanceSource = `<script>let { accent } = $props(); globalThis.settingsLazyFixture.mounted.push("appearance");</script><section data-panel="appearance" data-accent={accent}>Appearance</section>`;
  const appearancePanel = (await import(await compileStubModule(appearanceSource, 'stub-appearance.svelte'))).default;
  const clickCategory = (label) => {
    const button = [...fixture.target.querySelectorAll('nav button')].find(item => item.textContent.trim() === label);
    assert.ok(button, `missing category button ${label}`);
    button.click();
    flushSync();
  };
  try {
    clickCategory('Download');
    assert.ok(fixture.target.querySelector('[role="status"]'));
    clickCategory('Privacy e rete');
    clickCategory('Aspetto');
    assert.deepEqual(fixture.calls, ['downloads', 'privacy', 'appearance']);

    // Resolve and reject stale earlier requests while appearance is active.
    pending.get('downloads:1').resolve({ kind: 'single', component: downloadsPanel });
    pending.get('privacy:2').reject(new Error('stale privacy failure'));
    await settle();
    assert.equal(fixture.target.querySelector('[data-panel="downloads"]'), null, "stale resolution must be discarded");
    assert.equal(fixture.target.querySelector('[role="alert"]'), null, "stale rejection must not show an alert");
    assert.ok(fixture.target.querySelector('[role="status"]'), "active category stays in loading state");
    assert.deepEqual(fixture.mounted, ['general']);

    // Resolve the currently active category.
    pending.get('appearance:3').resolve({ kind: 'appearance', component: appearancePanel });
    await settle();
    const rendered = fixture.target.querySelector('[data-panel="appearance"]');
    assert.ok(rendered, "active appearance panel renders on resolution");
    assert.equal(rendered.getAttribute('data-accent'), '#3b82f6');
    assert.deepEqual(fixture.mounted, ['general', 'appearance']);

    // Switch to downloads and immediately back to general before downloads resolves.
    clickCategory('Download');
    clickCategory('Generali');
    pending.get('downloads:4').resolve({ kind: 'single', component: downloadsPanel });
    await settle();
    assert.ok(fixture.target.querySelector('[data-panel="general"]'));
    assert.equal(fixture.target.querySelector('[data-panel="downloads"]'), null);
    assert.equal(fixture.mounted.includes('downloads'), false);
  } finally {
    await fixture.cleanup();
  }
});

test("settings panel chunk error shows an alert and recovers on retry", async () => {
  const attempts = [];
  const downloadsPanel = await createPanelStub('downloads');
  const fixture = await mountSettingsDialog((category) => {
    const deferred = defer();
    attempts.push({ category, deferred });
    return deferred.promise;
  }, 'downloads');
  try {
    assert.equal(attempts.length, 1);
    attempts[0].deferred.reject(new Error('Chunk fetch failed'));
    await settle();

    const alert = fixture.target.querySelector('[role="alert"]');
    assert.ok(alert, "chunk error must render an alert region");
    assert.ok(alert.textContent.includes('Chunk fetch failed'));
    assert.ok(document.querySelector("dialog[open]"), "dialog shell stays open on panel load error");

    const retry = [...alert.querySelectorAll('button')].find(item => item.textContent.trim() === 'Riprova');
    assert.ok(retry, "error state must expose a retry button");
    retry.click();
    flushSync();

    assert.equal(attempts.length, 2);
    assert.equal(fixture.target.querySelector('[role="alert"]'), null);
    assert.ok(fixture.target.querySelector('[role="status"]'));

    attempts[1].deferred.resolve({ kind: 'single', component: downloadsPanel });
    await settle();
    assert.ok(fixture.target.querySelector('[data-panel="downloads"]'));
    assert.equal(fixture.target.querySelector('[role="alert"]'), null);

    // Focus returns to opener on close after recovery too.
    const modal = document.querySelector("dialog[open]");
    modal.dispatchEvent(new dom.window.KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }));
    flushSync();
    assert.equal(fixture.closed, 1);
    assert.equal(document.activeElement, fixture.opener);
  } finally {
    await fixture.cleanup();
  }
});

test("settings panel loader dynamically imports every secondary category", async () => {
  const source = await readFile(new URL('../src/lib/features/settings/SettingsDialog.svelte', import.meta.url), 'utf8');
  for (const secondary of ['ThemeSettings', 'CompatibilitySettings', 'LibrarySourcesSettings', 'DownloadSettings', 'AdvancedSettings', 'PrivacySettings', 'ModCacheSettings']) {
    assert.equal(source.includes(secondary), false, `SettingsDialog.svelte must not statically import ${secondary}`);
  }
  assert.ok(source.includes('GeneralSettings'), "GeneralSettings must remain eager");

  const realLoader = createModuleLoader({
    ...mocks,
    'src/assets/logo.png': d('export default "";'),
    'src/lib/components/ui/Icon.svelte': await compileStubModule('<span></span>', 'stub-icon-real.svelte'),
    'src/lib/stores/app-info': d(storeImport + 'export const appInfo=writable({data:{platform:"linux",version:"1.0.0",trayAvailable:true}});'),
    'src/lib/features/settings/GeneralSettings.svelte': await compileStubModule('<section data-real-panel="general"></section>', 'real-general.svelte'),
    'src/lib/features/settings/ThemeSettings.svelte': await compileStubModule('<script>let { accent } = $props();</script><section data-real-panel="appearance" data-accent={accent}></section>', 'real-theme.svelte'),
    'src/lib/features/settings/DownloadSettings.svelte': await compileStubModule('<section data-real-panel="downloads"></section>', 'real-downloads.svelte'),
    'src/lib/features/settings/LibrarySourcesSettings.svelte': await compileStubModule('<section data-real-panel="libraries"></section>', 'real-libraries.svelte'),
    'src/lib/features/settings/CompatibilitySettings.svelte': await compileStubModule('<section data-real-panel="compatibility"></section>', 'real-compatibility.svelte'),
    'src/lib/features/settings/PrivacySettings.svelte': await compileStubModule('<section data-real-panel="privacy"></section>', 'real-privacy.svelte'),
    'src/lib/features/settings/AdvancedSettings.svelte': await compileStubModule('<section data-real-panel="advanced"></section>', 'real-advanced.svelte'),
    'src/lib/features/modding/ModCacheSettings.svelte': await compileStubModule('<section data-real-panel="mod-cache"></section>', 'real-mod-cache.svelte'),
  });
  const navigation = await import(await realLoader.load('src/lib/stores/navigation.ts'));
  const SettingsDialog = (await import(await realLoader.load('src/lib/features/settings/SettingsDialog.svelte'))).default;
  navigation.settingsCategory.set('sources');
  const target = document.createElement('div');
  document.body.append(target);
  const instance = mount(SettingsDialog, { target, props: { accent: '#10b981', onClose: () => {} } });
  try {
    await settle();
    assert.ok(target.querySelector('[data-real-panel="libraries"]'), "legacy sources alias loads LibrarySourcesSettings lazily");
    for (const [category, expected] of [
      ['appearance', ['appearance']],
      ['downloads', ['downloads']],
      ['compatibility', ['compatibility']],
      ['privacy', ['privacy']],
      ['advanced', ['advanced', 'mod-cache']],
    ]) {
      navigation.settingsCategory.set(category);
      await settle();
      for (const panel of expected) {
        assert.ok(target.querySelector(`[data-real-panel="${panel}"]`), `${category} must render ${panel}`);
      }
      if (category === 'appearance') {
        assert.equal(target.querySelector('[data-real-panel="appearance"]').getAttribute('data-accent'), '#10b981');
      }
    }
  } finally {
    await unmount(instance);
    target.remove();
  }
});

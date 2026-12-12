import assert from "node:assert/strict";
import { test } from "node:test";
import { readFile } from "node:fs/promises";
import { JSDOM } from "jsdom";
import { compile } from "svelte/compiler";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";

const dom = new JSDOM("<!doctype html><html><body></body></html>", { url: "http://localhost" });
for (const key of ["window", "document", "navigator", "HTMLElement", "HTMLInputElement", "HTMLButtonElement", "HTMLImageElement", "HTMLMediaElement", "Element", "customElements", "Node", "Text", "Comment", "Event", "MouseEvent", "CustomEvent", "MutationObserver", "getComputedStyle"]) {
  Object.defineProperty(globalThis, key, { configurable: true, value: dom.window[key] });
}
globalThis.matchMedia = window.matchMedia = () => ({ matches: true, addEventListener() {}, removeEventListener() {} });
const { mount, unmount, flushSync } = await import("svelte");
const { get, writable } = await import("svelte/store");
const presetData = JSON.parse(await readFile(new URL("../src/lib/services/theme-presets.json", import.meta.url), "utf8"));
const locale = dataModule('import { writable } from "' + import.meta.resolve("svelte/store") + '"; export const language = writable("it"); export const t = message => message;');
const invoke = dataModule("export const invoke = (...args) => globalThis.themeInvoke(...args);");
const dialog = dataModule("export const open = () => Promise.resolve(null); export const save = () => Promise.resolve(null);");
const errors = dataModule("export const toMessage = error => String(error);");
const settingsStore = writable({ data: {} });
const previewStore = writable(null);
globalThis.themeSettings = settingsStore;
globalThis.themePreview = previewStore;
const mocks = {
  "src/lib/stores/ambient-game": dataModule(`import { writable } from "${import.meta.resolve("svelte/store")}"; export const ambientSteamAppId = writable(null);`),
  "src/lib/services/steam-details": dataModule("export const acquireSteamImage = () => ({ promise: new Promise(() => {}), release() {} }); export const setArtworkDisplayWidth = () => {};"),
  "src/lib/stores/window-activity": dataModule(`import { writable } from "${import.meta.resolve("svelte/store")}"; export const windowActive = writable(true); export const windowVisible = writable(true);`),
  "@tauri-apps/api/core": invoke,
  "@tauri-apps/plugin-dialog": dialog,
  "src/lib/i18n": locale,
  "src/lib/utils/errors": errors,
  "src/lib/services/theme-presets.json": dataModule("export default " + JSON.stringify(presetData)),
  "src/lib/stores/settings": dataModule("export const settings = { subscribe: globalThis.themeSettings.subscribe, set: value => globalThis.themeSettings.set({data: value}) }; export const updateSettings = async patch => { let current; settings.subscribe(value => {current = value.data;})(); const saved = await globalThis.themeSave({...current,...patch}); settings.set(saved); return saved; };"),
  "src/lib/stores/appearance": dataModule("export const appearancePreview = globalThis.themePreview;"),
  "src/lib/stores/app-info": dataModule('import { writable } from "' + import.meta.resolve("svelte/store") + '"; export const appInfo = writable({data:{platform:"linux",desktopEnvironment:"hyprland"}});'),
  "src/lib/services/local-state": dataModule("export const saveSettings = value => globalThis.themeSave(value);"),
  // The launcher import step is not under test; its store would otherwise pull in the game services.
  "src/lib/stores/launcher-import": dataModule('import { writable } from "' + import.meta.resolve("svelte/store") + '"; export const launcherImport = writable({ status: "idle", groups: [], selected: [], error: null }); export const resetLauncherImport = () => {}; export const scanLaunchers = async () => {}; export const isImportable = () => true; export const launcherSelection = () => ({ count: 0, total: 0, all: false }); export const runLauncherImport = async () => {}; export const toggleGame = () => {}; export const toggleLauncher = () => {};'),
};

const { load } = createModuleLoader(mocks);
const appearance = await import(await load("src/lib/services/appearance.ts"));
const settle = async () => {
  for (let index = 0; index < 6; index++) { await new Promise((resolve) => setImmediate(resolve)); flushSync(); }
};

test("onboarding appearance editor reports drafts without saving or clearing the preview on exit", async () => {
  const initial = { theme: "light", appearance: { ...appearance.defaultAppearance(), surfaceOpacity: 27 } };
  settingsStore.set({ data: { theme: "system", appearance: appearance.defaultAppearance() } });
  const writes = [];
  globalThis.themeSave = async value => { writes.push(value); return value; };
  globalThis.themeInvoke = async command => { writes.push(command); };
  const previews = [];
  const component = (await import(await load("src/lib/features/settings/ThemeSettings.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(component, { target, props: { accent: "#ff8800", preview: initial, onPreview: value => { previews.push(value); previewStore.set(value); } } });
  try {
    await settle(); [...target.querySelectorAll("button[aria-expanded]")].find(button => button.textContent.trim() === "Tema").click(); await settle();
    assert.equal(target.querySelector('input[name="theme"]:checked').value, "light");
    const dark = target.querySelector('input[name="theme"][value="dark"]');
    dark.checked = true; dark.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    assert.equal(previews.at(-1).theme, "dark");
    assert.equal(previews.at(-1).appearance.surfaceOpacity, 27);
    await new Promise(resolve => setTimeout(resolve, 650)); await settle();
    assert.deepEqual(writes, []);
    assert.equal(get(settingsStore).data.theme, "system");
  } finally { await unmount(instance); target.remove(); }
  await settle();
  assert.equal(get(previewStore).theme, "dark");
  assert.deepEqual(writes, []);
});

test("onboarding keeps appearance edits across steps and saves them only on completion", async () => {
  let finishPicker;
  const commands = [];
  globalThis.themeChooseBackground = () => new Promise(resolve => { finishPicker = resolve; });
  globalThis.themeInvoke = async command => { commands.push(command); return command === "import_theme_background" ? "chosen-background" : undefined; };
  const { load: loadSetup } = createModuleLoader({
    ...mocks,
    "@tauri-apps/plugin-dialog": dataModule("export const open = () => globalThis.themeChooseBackground(); export const save = () => Promise.resolve(null);"),
    "src/lib/i18n": dataModule(`import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))}; export const language = writable("it"); export const setLanguage = () => {}; export const t = value => value;`),
    "src/lib/stores/app-info": dataModule(`import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))}; export const appInfo = writable({data:{platform:"windows",trayAvailable:true}});`),
    "src/lib/stores/navigation": dataModule(`import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))}; export const activeSection = writable("home");`),
    "src/lib/services/dialog": dataModule("export const pickGameDirectory = async () => null;"),
  });
  settingsStore.set({ data: { theme: "system", appearance: appearance.defaultAppearance(), language: "it", onboardingCompleted: false } });
  const saved = [];
  globalThis.themeSave = async value => { saved.push(value); return value; };
  const component = (await import(await loadSetup("src/lib/features/onboarding/OnboardingView.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(component, { target });
  const click = async label => {
    const button = [...target.querySelectorAll("button")].find(button => button.textContent.trim() === label);
    assert.ok(button, label); button.click(); await settle();
  };
  try {
    await settle(); await click("Continua");
    assert.equal(target.querySelector("h1").textContent, "Personalizzazione / Aspetto");
    const group = [...target.querySelectorAll("button[aria-expanded]")].find(button => button.textContent.includes("Pannelli e dialoghi"));
    group.click(); await settle();
    const opacity = target.querySelector("#theme-surfaceOpacity");
    opacity.value = "35"; opacity.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    assert.equal(get(previewStore).appearance.surfaceOpacity, 35);
    const backgrounds = [...target.querySelectorAll("button[aria-expanded]")].find(button => button.textContent.includes("Sfondo e animazioni"));
    backgrounds.click(); await settle(); await click("Scegli uno sfondo");
    for (const label of ["Continua", "Indietro", "Usa impostazioni attuali"]) {
      assert.equal([...target.querySelectorAll("button")].find(button => button.textContent.trim() === label).disabled, true);
    }
    finishPicker("/background.png"); await settle();
    assert.equal(get(previewStore).appearance.background, "chosen-background");
    await click("Continua");
    assert.equal(get(previewStore).appearance.surfaceOpacity, 35);
    await click("Indietro");
    const reopened = [...target.querySelectorAll("button[aria-expanded]")].find(button => button.textContent.includes("Pannelli e dialoghi"));
    reopened.click(); await settle();
    assert.equal(target.querySelector("#theme-surfaceOpacity").value, "35");
    assert.deepEqual(saved, []);
    await click("Continua"); await click("Continua"); await click("Continua");
    assert.equal(target.querySelector("h1").textContent, "Tutto pronto");
    await click("Inizia a giocare");
    assert.equal(saved.length, 1);
    assert.equal(saved[0].appearance.surfaceOpacity, 35);
    assert.equal(saved[0].appearance.background, "chosen-background");
    assert.equal(saved[0].onboardingCompleted, true);
    assert.equal(get(previewStore), null);
  } finally { await unmount(instance); target.remove(); }
  assert.ok(commands.includes("cleanup_theme_backgrounds"));
});

test("every palette keeps readable text, muted text and accent buttons", () => {
  const luminance = (hex) => {
    const [r, g, b] = [1, 3, 5].map((index) => Number.parseInt(hex.slice(index, index + 2), 16) / 255)
      .map((value) => (value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const contrast = (first, second) => {
    const [high, low] = [luminance(first), luminance(second)].sort((a, b) => b - a);
    return (high + 0.05) / (low + 0.05);
  };
  for (const preset of presetData) {
    const { palette } = preset;
    for (const ground of ["background", "surface"]) {
      assert.ok(contrast(palette.text, palette[ground]) >= (preset.id === "contrast" ? 7 : 4.5), preset.id + " text on " + ground);
      assert.ok(contrast(palette.muted, palette[ground]) >= 4.5, preset.id + " muted on " + ground);
    }
    assert.ok(contrast(palette.text, palette.surface) >= 7, preset.id + " text on surface");
    assert.ok(contrast(palette.accent, appearance.accentText(palette.accent)) >= 4.5, preset.id + " accent button label");
    assert.equal(preset.scheme === "light", luminance(palette.background) > 0.4, preset.id + " scheme matches its background");
  }
  const contrastPreset = presetData.find((preset) => preset.id === "contrast");
  assert.ok(contrast(contrastPreset.palette.muted, contrastPreset.palette.surface) >= 7, "high contrast muted text");
});

test("every palette meets the contrast targets for tokens, status colors, actions and control borders", async () => {
  const css = await readFile(new URL("../src/app.css", import.meta.url), "utf8");
  const channels = (hex) => [1, 3, 5].map((index) => Number.parseInt(hex.slice(index, index + 2), 16));
  const toHex = (values) => "#" + values.map((value) => Math.round(value).toString(16).padStart(2, "0")).join("");
  const luminance = (hex) => {
    const [r, g, b] = channels(hex).map((value) => value / 255).map((value) => (value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const contrast = (first, second) => {
    const [high, low] = [luminance(first), luminance(second)].sort((a, b) => b - a);
    return (high + 0.05) / (low + 0.05);
  };
  const blend = (top, alpha, bottom) => toHex(channels(top).map((value, index) => value * alpha + channels(bottom)[index] * (1 - alpha)));
  const declarations = (block) => Object.fromEntries([...block.matchAll(/(--[\w-]+):\s*([^;]+);/g)].map((match) => [match[1], match[2].trim()]));
  const rootBlock = css.match(/\n:root \{([^}]*)\}/)[1];
  const lightBlock = css.match(/:root\[data-theme="light"\] \{([^}]*)\}/)[1];
  const themeBlock = css.match(/@theme \{([^}]*)\}/)[1];
  const actionColors = Object.entries(declarations(themeBlock)).filter(([name, value]) => /^--color-legio-(download|play|launching|danger)/.test(name) && value.startsWith("#"));
  assert.equal(actionColors.length, 8);

  // Resolves hex, var() and color-mix(in srgb, A n%, B) where B is a color or transparent over the ground.
  const resolve = (expression, variables, ground) => {
    const value = expression.trim();
    if (value.startsWith("#")) return value;
    const reference = value.match(/^var\((--[\w-]+)\)$/);
    if (reference) return resolve(variables[reference[1]], variables, ground);
    const mixture = value.match(/^color-mix\(in srgb, (.+?) (\d+)%, (.+)\)$/);
    assert.ok(mixture, "unsupported token value " + value);
    const top = resolve(mixture[1], variables, ground);
    const bottom = mixture[3] === "transparent" ? ground : resolve(mixture[3], variables, ground);
    return blend(top, Number(mixture[2]) / 100, bottom);
  };

  const failures = [];
  for (const preset of presetData) {
    const { palette } = preset;
    const light = preset.scheme === "light";
    const variables = { ...declarations(rootBlock), ...(light ? declarations(lightBlock) : {}), ...appearance.paletteVariables(preset) };
    const grounds = { background: palette.background, surface: palette.surface };
    const token = (name, ground) => resolve("var(--legio-" + name + ")", variables, ground);
    const atLeast = (first, second, minimum, label) => {
      if (contrast(first, second) < minimum) failures.push(preset.id + " " + label + " " + contrast(first, second).toFixed(2) + " < " + minimum);
    };
    for (const [groundName, ground] of Object.entries(grounds)) {
      atLeast(token("fg-subtle", ground), ground, 4.5, "fg-subtle on " + groundName);
      for (const tone of ["info", "success", "warning", "error"]) {
        const color = token(tone, ground);
        atLeast(color, ground, 4.5, tone + " on " + groundName);
        atLeast(color, blend(color, 0.1, ground), 4.5, tone + " on its tint over " + groundName);
      }
      atLeast(token("focus", ground), ground, 3, "focus ring on " + groundName);
      atLeast(token("line-control", ground), ground, 3, "control border on " + groundName);
    }
    atLeast(token("accent-text", palette.accent), token("accent", palette.accent), 4.5, "accent text on accent");
    const label = variables["--color-white"];
    for (const [name, color] of actionColors) atLeast(label, color, 4.5, name.replace("--color-legio-", "") + " with its label");
  }
  assert.deepEqual(failures, []);
});

test("the theme editor previews before auto save and preserves unrelated settings", async () => {
  const initial = { theme: "system", appearance: appearance.defaultAppearance(), language: "en", steamLibraryPollMinutes: 30 };
  settingsStore.set({ data: initial });
  const saved = [];
  const pendingSaves = [];
  globalThis.themeSave = async (value) => {
    saved.push(value);
    return new Promise((resolve) => pendingSaves.push(() => resolve(value)));
  };
  globalThis.themeInvoke = async (command) => { assert.equal(command, "cleanup_theme_backgrounds"); };
  const component = (await import(await load("src/lib/features/settings/ThemeSettings.svelte"))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(component, { target });
  await settle();
  const openGroup = async (title) => {
    const toggle = [...target.querySelectorAll("button[aria-expanded]")].find((button) => button.textContent.includes(title));
    assert.ok(toggle, title + " group toggle");
    toggle.click();
    await settle();
  };

  assert.equal(target.querySelector('input[name="theme"]'), null, "the theme group starts collapsed");
  await openGroup("Tema");
  assert.equal(target.querySelectorAll('input[name="theme"]').length, presetData.length + 1);
  assert.equal(target.querySelector("#theme-surfaceOpacity"), null, "other groups start collapsed");
  const dark = [...target.querySelectorAll('input[name="theme"]')].find((input) => input.value === "dark");
  dark.checked = true;
  dark.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  assert.equal(get(previewStore).theme, "dark");
  assert.equal(saved.length, 0);
  assert.equal(get(settingsStore).data.theme, "system");

  await openGroup("Pannelli e dialoghi");
  const opacity = target.querySelector("#theme-surfaceOpacity");
  assert.match(target.querySelector(`label[for="${opacity.id}"]`)?.textContent ?? "", /Opacità/);
  opacity.value = "35";
  opacity.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  assert.equal(get(previewStore).appearance.surfaceOpacity, 35);
  const blur = target.querySelector("#theme-surfaceBlur");
  assert.equal(blur.disabled, false);
  blur.value = "14";
  blur.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  assert.equal(get(previewStore).appearance.surfaceBlur, 14);
  const dialogOpacity = target.querySelector("#theme-dialogOpacity");
  const dialogBlur = target.querySelector("#theme-dialogBlur");
  assert.equal(dialogBlur.disabled, false);
  dialogOpacity.value = "70";
  dialogOpacity.dispatchEvent(new Event("input", { bubbles: true }));
  dialogBlur.value = "10";
  dialogBlur.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  assert.equal(get(previewStore).appearance.dialogOpacity, 70);
  assert.equal(get(previewStore).appearance.dialogBlur, 10);

  await openGroup("Trasparenza della finestra");
  const windowToggle = [...target.querySelectorAll("label")].find((label) => label.textContent.includes("su Hyprland"))?.querySelector("input");
  assert.ok(windowToggle, "window transparency toggle");
  windowToggle.checked = true;
  windowToggle.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  assert.equal(blur.disabled, false);
  assert.equal(dialogBlur.disabled, false);
  assert.equal(opacity.disabled, false);
  assert.equal(blur.value, "14");
  assert.equal(dialogBlur.value, "10");
  windowToggle.checked = false;
  windowToggle.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  assert.equal(blur.disabled, false);
  assert.equal(blur.value, "14");
  assert.equal(dialogBlur.value, "10");

  opacity.dispatchEvent(new Event("pointerdown", { bubbles: true }));
  settingsStore.set({ data: { ...initial, language: "it" } });
  await new Promise((resolve) => setTimeout(resolve, 600));
  await settle();
  assert.equal(saved.length, 0);
  window.dispatchEvent(new Event("pointerup"));
  await new Promise((resolve) => setTimeout(resolve, 600));
  await settle();
  assert.equal(saved.length, 1);
  assert.equal(saved[0].theme, "dark");
  assert.equal(saved[0].language, "it");
  assert.equal(opacity.disabled, false);
  opacity.value = "42";
  opacity.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  pendingSaves.shift()();
  await settle();
  assert.equal(opacity.value, "42");
  assert.equal(get(previewStore).appearance.surfaceOpacity, 42);
  await new Promise((resolve) => setTimeout(resolve, 600));
  await settle();
  assert.equal(saved.length, 2);
  assert.equal(saved[1].appearance.surfaceOpacity, 42);
  pendingSaves.shift()();
  await settle();
  assert.equal(get(settingsStore).data.appearance.surfaceOpacity, 42);
  await unmount(instance);
  assert.equal(get(previewStore), null);
  target.remove();
});

function trackBackgroundUrls(t) {
  const created = [];
  const revoked = [];
  t.mock.method(URL, "createObjectURL", () => {
    const url = "blob:theme-" + (created.length + 1);
    created.push(url);
    return url;
  });
  t.mock.method(URL, "revokeObjectURL", (url) => revoked.push(url));
  return { created, revoked };
}

const backgroundBytes = () => new Uint8Array([1, 2, 3]).buffer;

test("background leases share one URL", async (t) => {
  const { created, revoked } = trackBackgroundUrls(t);
  const calls = [];
  globalThis.themeInvoke = async (...args) => { calls.push(args); return backgroundBytes(); };
  const first = appearance.acquireBackground("shared");
  const second = appearance.acquireBackground("shared");
  const [url, otherUrl] = await Promise.all([first.promise, second.promise]);
  assert.deepEqual(calls, [["get_theme_background", { id: "shared" }]]);
  assert.deepEqual(created, [url]);
  assert.equal(otherUrl, url);
  first.release();
  first.release();
  assert.deepEqual(revoked, []);
  second.release();
  assert.deepEqual(revoked, [url]);
});

test("cancelled background is revoked on settlement", async (t) => {
  const { created, revoked } = trackBackgroundUrls(t);
  let finish;
  globalThis.themeInvoke = () => new Promise(resolve => { finish = resolve; });
  const lease = appearance.acquireBackground("cancelled");
  lease.release();
  assert.deepEqual(created, []);
  assert.deepEqual(revoked, []);
  finish(backgroundBytes());
  const url = await lease.promise;
  assert.deepEqual(created, [url]);
  assert.deepEqual(revoked, [url]);

  globalThis.themeInvoke = async () => backgroundBytes();
  const replacement = appearance.acquireBackground("cancelled");
  const nextUrl = await replacement.promise;
  assert.notEqual(nextUrl, url);
  replacement.release();
  assert.deepEqual(revoked, created);
});

test("failed background can be retried", async (t) => {
  const { created, revoked } = trackBackgroundUrls(t);
  globalThis.themeInvoke = async () => { throw new Error("Unavailable"); };
  const failed = appearance.acquireBackground("retry");
  await assert.rejects(failed.promise, /Unavailable/);
  assert.deepEqual(created, []);

  globalThis.themeInvoke = async () => backgroundBytes();
  const retry = appearance.acquireBackground("retry");
  failed.release();
  const url = await retry.promise;
  retry.release();
  assert.deepEqual(created, [url]);
  assert.deepEqual(revoked, [url]);
});

test("direct background loads remain caller-owned", async (t) => {
  const { revoked } = trackBackgroundUrls(t);
  globalThis.themeInvoke = async () => backgroundBytes();
  const lease = appearance.acquireBackground("direct");
  const directUrl = await appearance.loadBackground("direct");
  const sharedUrl = await lease.promise;
  assert.notEqual(directUrl, sharedUrl);
  lease.release();
  assert.deepEqual(revoked, [sharedUrl]);
  URL.revokeObjectURL(directUrl);
});

test("wallpaper failure retires only its lease", async (t) => {
  const { created, revoked } = trackBackgroundUrls(t);
  const id = "broken";
  const preview = { theme: "dark", appearance: { ...appearance.defaultAppearance(), background: id } };
  let requests = 0;
  globalThis.themeInvoke = async (command, args) => {
    assert.equal(command, "get_theme_background");
    assert.deepEqual(args, { id });
    requests++;
    return backgroundBytes();
  };
  const wallpaper = (await import(await load("src/lib/components/layout/AppBackground.svelte"))).default;
  const editor = (await import(await load("src/lib/features/settings/ThemeSettings.svelte"))).default;
  const target = document.createElement("div");
  document.body.append(target);
  const app = mount(wallpaper, { target, props: { id, animation: "none", animationOpacity: 0 } });
  const settings = mount(editor, { target, props: { preview, onPreview() {} } });
  try {
    await settle();
    [...target.querySelectorAll("button[aria-expanded]")].find(button => button.textContent.includes("Sfondo e animazioni")).click();
    await settle();
    const image = target.querySelector(".legio-wallpaper");
    const thumbnail = target.querySelector("img.object-cover");
    const brokenUrl = image.src;
    assert.equal(thumbnail.src, brokenUrl);
    assert.equal(requests, 1);

    image.dispatchEvent(new Event("error"));
    await settle();
    assert.equal(target.querySelector(".legio-wallpaper"), null);
    assert.equal(thumbnail.src, brokenUrl);
    assert.deepEqual(revoked, []);

    const replacement = appearance.acquireBackground(id);
    try {
      assert.notEqual(await replacement.promise, brokenUrl);
      assert.equal(requests, 2);
    } finally {
      replacement.release();
    }
    assert.deepEqual(revoked, [created[1]]);
  } finally {
    await unmount(app);
    await unmount(settings);
    target.remove();
  }
  assert.deepEqual(revoked, [created[1], created[0]]);
});

test("background URL is retained for the same image and revoked when replaced", async (t) => {
  let requests = 0;
  const { revoked } = trackBackgroundUrls(t);
  globalThis.themeInvoke = async (command) => {
    assert.equal(command, "get_theme_background");
    requests++;
    return new Uint8Array([1, 2, 3]).buffer;
  };
  const component = (await import(await load("src/lib/components/layout/AppBackground.svelte"))).default;
  const wrapperSource = '<script>import AppBackground from "./src/lib/components/layout/AppBackground.svelte"; let { state } = $props();</script><AppBackground id={$state.id} animation="none" animationOpacity={65} accent="#ffffff" />';
  let code = compile(wrapperSource, { generate: "client" }).js.code;
  code = code.replace('"./src/lib/components/layout/AppBackground.svelte"', JSON.stringify(await load("src/lib/components/layout/AppBackground.svelte")));
  for (const match of [...code.matchAll(/(?:from|import)\s*["']([^"']+)["']/g)]) {
    if (match[1].startsWith("svelte")) {
      const url = JSON.stringify(import.meta.resolve(match[1]));
      code = code.replaceAll('"' + match[1] + '"', url).replaceAll("'" + match[1] + "'", url);
    }
  }
  const wrapper = (await import(dataModule(code))).default;
  assert.ok(component);
  const state = writable({ id: "first", opacity: 60 });
  const target = document.createElement("div");
  document.body.append(target);
  const instance = mount(wrapper, { target, props: { state } });
  await settle();
  state.set({ id: "first", opacity: 80 });
  await settle();
  assert.equal(requests, 1);
  assert.equal(revoked.length, 0);
  state.set({ id: "second", opacity: 80 });
  await settle();
  assert.equal(requests, 2);
  assert.deepEqual(revoked, ["blob:theme-1"]);
  await unmount(instance);
  assert.deepEqual(revoked, ["blob:theme-1", "blob:theme-2"]);
  target.remove();
});

test("closing appearance settings flushes the final draft after a pending save", async () => {
  settingsStore.set({ data: { theme: "dark", appearance: appearance.defaultAppearance() } });
  const saved = [];
  const pending = [];
  globalThis.themeSave = value => { saved.push(value); return new Promise(resolve => pending.push(() => resolve(value))); };
  globalThis.themeInvoke = async () => {};
  const component = (await import(await load("src/lib/features/settings/ThemeSettings.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(component, { target }); await settle();
  const group = [...target.querySelectorAll("button[aria-expanded]")].find(button => button.textContent.includes("Pannelli e dialoghi"));
  group.click(); await settle();
  const slider = target.querySelector("#theme-surfaceOpacity");
  slider.value = "20"; slider.dispatchEvent(new Event("input", { bubbles: true }));
  await new Promise(resolve => setTimeout(resolve, 650)); await settle();
  assert.equal(saved.length, 1);
  slider.value = "60"; slider.dispatchEvent(new Event("input", { bubbles: true })); await settle();
  await unmount(instance); target.remove();
  pending.shift()(); await settle();
  assert.equal(saved.length, 2, "the final appearance draft must be saved after teardown");
  assert.equal(saved[1].appearance.surfaceOpacity, 60);
  pending.shift()(); await settle();
});

test("unknown or out of range interface values fall back safely", () => {
  const variables = appearance.interfaceVariables({ density: "huge", corners: "blob", textScale: 400 });
  assert.equal(variables["--legio-control-scale"], "1");
  assert.equal(variables["--legio-corner-scale"], "1");
  assert.equal(variables["--legio-text-scale"], "1.2");
  assert.equal(appearance.interfaceVariables({ density: "normal", corners: "soft", textScale: undefined })["--legio-text-scale"], "1");
});

test("the theme group toggles the game accent and shares the look as a code, a link or pasted text", async () => {
  settingsStore.set({ data: { theme: "violet", appearance: appearance.defaultAppearance() } });
  const calls = [];
  globalThis.themeSave = async value => value;
  globalThis.themeInvoke = async (command, args) => {
    calls.push([command, args]);
    if (command === "create_theme_code") return "LT1.abc";
    if (command === "read_theme_code") {
      if (args.code === "bad") throw "The text is not a Legio theme code";
      return { version: 1, theme: "frost", appearance: { ...appearance.defaultAppearance(), gameAccent: true, background: null } };
    }
  };
  globalThis.requestAnimationFrame ??= callback => setTimeout(callback, 0);
  globalThis.cancelAnimationFrame ??= clearTimeout;
  dom.window.HTMLDialogElement.prototype.showModal ??= function () { this.setAttribute("open", ""); };
  dom.window.HTMLDialogElement.prototype.close ??= function () { this.removeAttribute("open"); };
  const copied = [];
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText: async text => { copied.push(text); } } });
  const component = (await import(await load("src/lib/features/settings/ThemeSettings.svelte"))).default;
  const target = document.createElement("div"); document.body.append(target);
  const instance = mount(component, { target }); await settle();
  const button = label => [...document.querySelectorAll("button")].find(candidate => candidate.textContent.trim() === label);
  try {
    [...target.querySelectorAll("button[aria-expanded]")].find(button => button.textContent.trim() === "Tema").click(); await settle();
    const toggle = [...target.querySelectorAll("label")].find(label => label.textContent.includes("Accento dalla copertina del gioco")).querySelector("input");
    toggle.checked = true; toggle.dispatchEvent(new Event("change", { bubbles: true })); await settle();
    assert.equal(get(previewStore).appearance.gameAccent, true);
    button("Copia codice").click(); await settle();
    button("Copia collegamento").click(); await settle();
    assert.deepEqual(copied, ["LT1.abc", "legio://theme?code=LT1.abc"]);
    assert.equal(calls[0][1].profile.theme, "violet");
    assert.equal(calls[0][1].profile.appearance.gameAccent, true);
    button("Incolla codice").click(); await settle();
    const field = document.querySelector("#theme-paste-code");
    field.value = "bad"; field.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    button("Applica").click(); await settle();
    assert.match(document.body.textContent, /not a Legio theme code/);
    assert.equal(get(previewStore).theme, "violet", "a rejected code changes nothing");
    field.value = "LT1.abc"; field.dispatchEvent(new Event("input", { bubbles: true })); await settle();
    button("Applica").click(); await settle();
    assert.equal(get(previewStore).theme, "frost");
    assert.equal(document.querySelector("#theme-paste-code"), null, "the dialog closes after applying");
  } finally { await unmount(instance); target.remove(); }
  await settle();
});

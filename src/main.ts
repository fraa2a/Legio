import { mount } from "svelte";
import { get } from "svelte/store";
import "./app.css";
import { applicationErrorStack, describeApplicationError, installApplicationLogging, logApplicationEvent } from "./lib/services/application-log";
import { markStartup } from "./lib/utils/startup-metrics";

markStartup("entry");
const stopLogging = installApplicationLogging();
if (import.meta.hot) import.meta.hot.dispose(stopLogging);
logApplicationEvent("info", "renderer_start", "Renderer starting");

const target = document.getElementById("app");

if (!target) {
  throw new Error("Missing application mount point");
}

async function start(mountTarget: HTMLElement): Promise<void> {
  const [{ default: App }, { settings }, { appInfo }, { setLanguage, setSystemLanguage }, { selectSection, openGame }] = await Promise.all([
    import("./App.svelte"), import("./lib/stores/settings"), import("./lib/stores/app-info"), import("./lib/i18n"), import("./lib/stores/navigation"),
  ]);
  await Promise.all([settings.load(), appInfo.load()]);
  markStartup("bootstrap-info");

  let initialRouteResolved = false;
  function resolveInitialRoute(): void {
    if (initialRouteResolved) return;
    const config = get(settings);
    const info = get(appInfo);
    if (config.status !== "ready" || info.status !== "ready") return;
    initialRouteResolved = true;
    if (info.data.startupLaunchGameId !== null) openGame(info.data.startupLaunchGameId);
    else if (config.data.launchInLibrary) selectSection("library");
  }

  // Store subscriptions also handle a configuration retry before the main view mounts.
  appInfo.subscribe((state) => {
    setSystemLanguage(state.data.systemLanguage);
    resolveInitialRoute();
  });
  settings.subscribe((state) => {
    setLanguage(state.data.language);
    resolveInitialRoute();
  });
  mount(App, { target: mountTarget });
  markStartup("shell-mounted");
  requestAnimationFrame(() => markStartup("first-frame"));
  logApplicationEvent("info", "renderer_ready", "Application mounted");
}

void start(target).catch(error => {
  logApplicationEvent("error", "bootstrap_error", describeApplicationError(error), applicationErrorStack(error));
  target.textContent = "Legio could not start. Restart the application and check the application log if enabled.";
  target.setAttribute("role", "alert");
});

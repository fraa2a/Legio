import { getAppInfo, type AppInfo } from "../services/app";
import { markStartup } from "../utils/startup-metrics";
import { createResource } from "./resource";

export const appInfo = createResource<AppInfo>(
  { name: "Legio", version: "", platform: "", trayAvailable: false, desktopEnvironment: null, systemLanguage: "en",
    startupLaunchGameId: null, startupLaunchError: null, startupWarnings: [] },
  async () => {
    // The native command waits for startup recovery before returning app info.
    const info = await getAppInfo();
    markStartup("recovery-ready");
    return info;
  },
);

import { invoke } from "./invoke";
import type { Language } from "../i18n";

export interface AppInfo {
  name: string;
  version: string;
  platform: string;
  trayAvailable: boolean;
  desktopEnvironment: string | null;
  systemLanguage: Language;
  startupLaunchGameId: string | null;
  startupLaunchError: string | null;
  startupWarnings: string[];
  recoveryError: string | null;
}

export interface StartupRecoveryStatus {
  startupWarnings: string[];
  recoveryError: string | null;
  startupLaunchError: string | null;
  revision: number;
}

// Hyprland draws no window decorations and composites transparent windows.
export function isHyprland(info: Pick<AppInfo, "platform" | "desktopEnvironment">): boolean {
  return info.platform === "linux" && info.desktopEnvironment === "hyprland";
}

export function getAppInfo(): Promise<AppInfo> {
  return invoke<AppInfo>("get_app_info");
}

export function getStartupRecoveryStatus(): Promise<StartupRecoveryStatus> {
  return invoke<StartupRecoveryStatus>("get_startup_recovery_status");
}

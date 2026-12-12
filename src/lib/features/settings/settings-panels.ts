import type { Component } from "svelte";

export type LoadedSettingsPanel =
  | { kind: "appearance"; component: Component<{ accent: string }> }
  | { kind: "single"; component: Component<Record<string, never>> }
  | { kind: "advanced"; advanced: Component<Record<string, never>>; modCache: Component<Record<string, never>> };

export async function loadSettingsPanel(category: string): Promise<LoadedSettingsPanel> {
  if (category === "appearance") {
    const { default: component } = await import("./ThemeSettings.svelte");
    return { kind: "appearance", component };
  }
  if (category === "downloads") {
    const { default: component } = await import("./DownloadSettings.svelte");
    return { kind: "single", component };
  }
  if (category === "libraries") {
    const { default: component } = await import("./LibrarySourcesSettings.svelte");
    return { kind: "single", component };
  }
  if (category === "compatibility") {
    const { default: component } = await import("./CompatibilitySettings.svelte");
    return { kind: "single", component };
  }
  if (category === "privacy") {
    const { default: component } = await import("./PrivacySettings.svelte");
    return { kind: "single", component };
  }
  const [{ default: advanced }, { default: modCache }] = await Promise.all([
    import("./AdvancedSettings.svelte"),
    import("../modding/ModCacheSettings.svelte"),
  ]);
  return { kind: "advanced", advanced, modCache };
}

import { t, type Language } from "../../i18n";
import { getModProfileSize, openModProfileFolder, type ModProfile } from "../../services/modding";
import {
  bindGame,
  cancelInstall,
  createProfile,
  deleteProfile,
  duplicateProfile,
  ensureCatalog,
  installLoader,
  loadModdableGames,
  loadOnce,
  modLaunchStatus,
  modProfiles,
  modUpdates,
  profileMods,
  renameProfile,
  selectProfile,
} from "../../stores/modding";
import { setLeaveGuard } from "../../stores/navigation";
import { showToast } from "../../stores/toast";
import { toMessage } from "../../utils/errors";
import { describeModdingError } from "../../utils/modding-errors";
import { classifyModdingError, installNotice } from "./modding-model";
import { emptyModTabs, type ModTabs } from "./mod-panel-model";

export type ModTab = "installed" | "browse" | "config";
export type NameDialog = { kind: "create" | "rename" | "duplicate" };

export interface GameModsContext {
  gameId: () => string;
  profile: () => ModProfile | null;
  running: () => boolean;
  isProfileBusy: (profileId: string) => boolean;
  language: () => Language;
}

export class GameModsController {
  tab = $state<ModTab>("installed");
  visitedTabs = $state<ModTab[]>(["installed"]);
  actionError = $state<string | null>(null);
  bindingOpen = $state(false);
  nameDialog = $state<NameDialog | null>(null);
  deleteOpen = $state(false);
  deleting = $state(false);
  cancelling = $state(false);
  importOpen = $state(false);
  shareOpen = $state(false);
  configDirty = $state(false);
  configRevision = $state(0);
  profileSize = $state<number | null>(null);
  discardAction = $state<(() => void) | null>(null);
  // Opened mods stay while switching sections of this game and refer to its Thunderstore community.
  modTabs = $state<ModTabs>(emptyModTabs);
  installedTabs = $state<ModTabs>(emptyModTabs);

  readonly #ctx: GameModsContext;
  #autoBindAttemptedFor: string | null = null;

  constructor(ctx: GameModsContext) {
    this.#ctx = ctx;
  }

  mount = (): (() => void) => {
    void loadModdableGames();
    return setLeaveGuard(this.guardLeave);
  };

  syncGameResources = (hasBinding: boolean): void => {
    if (!hasBinding) return;
    const gameId = this.#ctx.gameId();
    loadOnce(modProfiles(gameId));
    void modLaunchStatus(gameId).load();
  };

  syncCatalog = (ecosystemGameId: string | null): void => {
    if (ecosystemGameId !== null) void ensureCatalog(ecosystemGameId);
  };

  refreshUpdates = (profile: ModProfile | null): void => {
    if (profile !== null) void modUpdates(profile.id).reload();
  };

  openTab = (next: ModTab): void => {
    this.tab = next;
    if (!this.visitedTabs.includes(next)) {
      this.visitedTabs = [...this.visitedTabs, next];
    }
  };

  selectTab = (value: ModTab): void => {
    this.afterDiscard(() => this.openTab(value));
  };

  resetModTabs = (): void => {
    this.modTabs = emptyModTabs;
    this.installedTabs = emptyModTabs;
  };

  tryAutoBind = (gameId: string, ecosystemGameId: string): void => {
    if (this.#autoBindAttemptedFor === gameId) return;
    this.#autoBindAttemptedFor = gameId;
    bindGame(gameId, ecosystemGameId).catch((error: unknown) => {
      this.actionError = toMessage(error);
    });
  };

  guardLeave = (proceed: () => void): boolean => {
    if (!this.configDirty) return false;
    this.discardAction = proceed;
    return true;
  };

  // Unsaved config edits are lost when the editor goes away, so ask first.
  afterDiscard = (action: () => void): boolean => {
    if (!this.configDirty) {
      action();
      return true;
    }
    this.discardAction = action;
    return false;
  };

  discardChanges = (): void => {
    const action = this.discardAction;
    this.discardAction = null;
    this.configDirty = false;
    this.configRevision += 1;
    action?.();
  };

  run = async (action: () => Promise<void>): Promise<void> => {
    this.actionError = null;
    try {
      await action();
    } catch (error) {
      const failure = classifyModdingError(error, this.#ctx.language());
      if (failure.kind === "cancelled") showToast(failure.message, "info");
      else this.actionError = failure.message;
    }
  };

  requestProfile = (value: string): void => {
    this.afterDiscard(() => void this.run(() => selectProfile(this.#ctx.gameId(), value)));
  };

  onImported = (imported: ModProfile): void => {
    const gameId = this.#ctx.gameId();
    void modProfiles(gameId).reload();
    // An update keeps the profile id, so its cached mod list is stale.
    void profileMods(imported.id).reload();
    if (!this.#ctx.running()) {
      this.afterDiscard(() => void this.run(() => selectProfile(gameId, imported.id)));
    }
  };

  submitName = async (name: string): Promise<void> => {
    const gameId = this.#ctx.gameId();
    const profile = this.#ctx.profile();
    const kind = this.nameDialog?.kind;
    if (kind === "rename" && profile !== null) {
      await renameProfile(gameId, profile.id, name);
      return;
    }
    const duplicate = kind === "duplicate" && profile !== null;
    const created = duplicate ? await duplicateProfile(gameId, profile.id, name) : await createProfile(gameId, name);
    if (this.#ctx.running()) return;
    await selectProfile(gameId, created.id);
    // Every modded launch needs BepInEx, so a new empty profile gets it right away; copies keep what they had.
    if (!duplicate) void this.installBepInEx(created.id);
  };

  confirmDelete = async (): Promise<void> => {
    const profile = this.#ctx.profile();
    if (profile === null) return;
    const lang = this.#ctx.language();
    this.deleting = true;
    this.actionError = null;
    try {
      const outcome = await deleteProfile(this.#ctx.gameId(), profile.id);
      this.deleteOpen = false;
      if (outcome.directoryError !== null) {
        showToast(t("Profilo eliminato, ma la sua cartella non è stata rimossa: {0}", lang, [outcome.directoryError]), "warning");
      }
    } catch (error) {
      this.deleteOpen = false;
      this.actionError = describeModdingError(toMessage(error), lang);
    } finally {
      this.deleting = false;
    }
  };

  openFolder = (): Promise<void> => this.run(async () => {
    const profile = this.#ctx.profile();
    if (profile !== null) await openModProfileFolder(profile.id);
  });

  installBepInEx = (profileId: string): Promise<void> => this.run(async () => {
    if (this.#ctx.running() || this.#ctx.isProfileBusy(profileId)) return;
    const result = installNotice(await installLoader(this.#ctx.gameId(), profileId), this.#ctx.language());
    showToast(result.message, result.tone === "warning" ? "warning" : "success");
  });

  cancel = async (): Promise<void> => {
    const profile = this.#ctx.profile();
    if (profile === null) return;
    this.cancelling = true;
    try {
      await cancelInstall(profile.id);
    } catch (error) {
      this.actionError = toMessage(error);
    } finally {
      this.cancelling = false;
    }
  };

  measureProfileSize = (profile: ModProfile | null): (() => void) | undefined => {
    if (profile === null) {
      this.profileSize = null;
      return;
    }
    let cancelled = false;
    getModProfileSize(profile.id).then(
      (bytes) => { if (!cancelled) this.profileSize = bytes; },
      (error: unknown) => {
        console.warn("Could not measure the mod profile", error);
        if (!cancelled) this.profileSize = null;
      },
    );
    return () => { cancelled = true; };
  };
}

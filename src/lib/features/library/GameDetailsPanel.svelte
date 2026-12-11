<script lang="ts">
  import { t, language } from "../../i18n";
  import { createAutosave } from "../../services/autosave.svelte.js";
  import type { Game } from "../../services/local-state";
  import { toMessage } from "../../utils/errors";
  import { deleteGame, hideSteamGame, saveGame } from "../../stores/games";
  import { settings } from "../../stores/settings";
  import SteamGameSearch from "./SteamGameSearch.svelte";
  import UninstallGameDialog from "./UninstallGameDialog.svelte";
  import Button from "../../components/ui/Button.svelte";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import ResetSetting from "../../components/ui/ResetSetting.svelte";
  import Callout from "../../components/ui/Callout.svelte";
  import type { CatalogGame } from "../../services/catalog";

  let { game, onRemoved, section = "general", running = false }: {
    game: Game;
    onRemoved: (removed: Game) => void;
    section?: "general" | "danger";
    running?: boolean;
  } = $props();

  let nameDraft = $state<string | null>(null);
  let pending = $state(false);
  let confirmingRemove = $state(false);
  let confirmingUninstall = $state(false);
  let actionError = $state<string | null>(null);
  let identityPending = $state(false);
  let identityError = $state<string | null>(null);
  let failedName: string | null = null;

  const nameValue = $derived(nameDraft ?? game.nameOverride ?? game.name);
  const trimmedName = $derived(nameValue.trim());
  const nameChanged = $derived(nameDraft !== null && trimmedName !== (game.nameOverride ?? game.name).trim());
  const canResetName = $derived(game.automaticName !== null && (game.nameOverride !== null || nameChanged));
  const removeBlocked = $derived(game.steamInstallPath !== null && $settings.data.syncSteamGames);

  const autosave = createAutosave({
    due: () => nameChanged && trimmedName.length > 0 && !pending && !identityPending && trimmedName !== failedName,
    save: () => saveName(trimmedName),
    finalSave: () => {
      if (!nameChanged || trimmedName.length === 0 || pending || identityPending || trimmedName === failedName) return null;
      const finalName = trimmedName;
      return () => persistName(finalName);
    },
  });

  function handleNameInput(value: string): void {
    nameDraft = value;
  }

  function saveName(override: string | null): Promise<void> {
    return autosave.run(() => persistName(override));
  }

  async function persistName(override: string | null): Promise<void> {
    actionError = null;
    pending = true;
    try {
      await saveGame({
        id: game.id,
        steamAppId: game.steamAppId,
        automaticName: game.automaticName,
        nameOverride: override,
      });
      nameDraft = null;
      failedName = null;
    } catch (error) {
      failedName = override;
      actionError = toMessage(error);
    } finally {
      pending = false;
    }
  }

  async function remove(): Promise<void> {
    actionError = null;
    pending = true;
    try {
      await deleteGame(game.id);
      confirmingRemove = false;
      onRemoved(game);
    } catch (error) {
      actionError = toMessage(error);
    } finally {
      pending = false;
    }
  }

  async function hide(): Promise<void> {
    actionError = null;
    pending = true;
    try {
      await hideSteamGame(game.id);
      onRemoved(game);
    } catch (error) {
      actionError = toMessage(error);
    } finally {
      pending = false;
    }
  }

  async function linkCandidate(candidate: CatalogGame): Promise<boolean> {
    if (pending || identityPending) return false;
    identityError = null;
    identityPending = true;
    try {
      await saveGame({
        id: game.id,
        steamAppId: candidate.steamAppId,
        automaticName: candidate.name,
        nameOverride: nameDraft !== null ? trimmedName : game.nameOverride,
      });
      nameDraft = null;
      failedName = null;
      return true;
    } catch (error) {
      identityError = toMessage(error);
      return false;
    } finally {
      identityPending = false;
    }
  }
</script>

{#if section === "general"}
<Panel title={t("Impostazioni", $language)}>
  <div class="flex items-end gap-2"><div class="min-w-0 flex-1"><TextField
    id="game-name"
    label={t("Nome visualizzato", $language)}
    value={nameValue}
    oninput={handleNameInput}
    disabled={pending || identityPending}
    hint={game.automaticName !== null
      ? t("Nome automatico: {0}", $language, [game.automaticName])
      : t("Nessun nome automatico disponibile per questa voce.", $language)}
  /></div>
    {#if canResetName}<ResetSetting label={t("Ripristina nome automatico", $language)} disabled={pending || identityPending} onClick={() => { nameDraft = null; if (game.nameOverride !== null) void saveName(null); }} />{/if}
  </div>
  {#if actionError !== null}<ErrorBanner message={actionError} />{/if}
  {#if pending}<p class="text-xs text-legio-fg-muted" role="status">{t("Salvataggio...", $language)}</p>{/if}
</Panel>

{#if game.steamInstallPath === null && game.executablePath !== null}
  <Panel title={t("Identità Steam", $language)}>
    {#if game.steamAppId !== null}
      <p class="text-sm text-legio-fg">
        {game.automaticName ?? game.name} <span class="text-legio-fg-subtle">({game.steamAppId})</span>
      </p>
    {/if}
    <SteamGameSearch id="edit-steam-game-search" disabled={pending || identityPending} onSelect={linkCandidate} />
    {#if identityPending}<p class="text-xs text-legio-fg-muted" role="status">{t("Salvataggio...", $language)}</p>{/if}
    {#if identityError !== null}<ErrorBanner message={identityError} />{/if}
  </Panel>
{/if}


{:else}
{#if game.steamInstallPath !== null}
<Panel title={t("Visibilità nella libreria", $language)}>
  <p class="text-sm text-legio-fg-muted">{t("Nascondi questo gioco senza rimuoverlo. Puoi riabilitarlo nelle impostazioni delle librerie.", $language)}</p>
  <div class="mt-3"><Button label={t("Nascondi dalla libreria", $language)} variant="secondary" disabled={pending || identityPending} onClick={() => void hide()} /></div>
</Panel>
{/if}
{#if game.steamInstallPath === null && game.executablePath !== null}
  <Panel title={t("Disinstalla gioco", $language)}>
    <p class="text-sm text-legio-fg-muted">{t("Elimina i file installati del gioco e rimuovi la voce dalla libreria.", $language)}</p>
    {#if running}<Callout tone="warning" variant="inline" message={t("Chiudi il gioco prima di disinstallarlo.", $language)} />{/if}
    <Button label={t("Disinstalla gioco", $language)} variant="danger-soft" disabled={running || pending || identityPending} onClick={() => (confirmingUninstall = true)} />
  </Panel>
  {#if confirmingUninstall}
    <UninstallGameDialog {game} onClose={() => (confirmingUninstall = false)} {onRemoved} />
  {/if}
{/if}
<Panel title={t("Rimuovi dalla libreria", $language)}>
  {#if actionError !== null}
    <ErrorBanner message={actionError} />
  {/if}
  {#if confirmingRemove}
    <p class="text-sm text-legio-fg">
      {t("{0} verrà rimosso dalla libreria. I file installati non vengono eliminati.", $language, [game.name])}
    </p>
    <div class="flex flex-wrap gap-2">
      <Button label={t("Annulla", $language)} variant="secondary" disabled={pending || identityPending} onClick={() => (confirmingRemove = false)} />
      <Button label={t("Rimuovi", $language)} variant="danger" disabled={pending || identityPending || removeBlocked} onClick={() => void remove()} />
    </div>
  {:else}
    <p class="text-sm text-legio-fg-muted">{t("Rimuovi questa voce senza toccare i file del gioco.", $language)}</p>
    {#if removeBlocked}
      <Callout tone="warning" class="mt-2" message={t("Disattiva Sync Steam games nelle impostazioni per rimuoverlo, oppure usa Nascondi dalla libreria per nascondere solo questo gioco.", $language)} />
    {/if}
    <div>
      <Button label={t("Rimuovi gioco", $language)} variant="danger-soft" disabled={removeBlocked || pending || identityPending} onClick={() => (confirmingRemove = true)} />
    </div>
  {/if}
</Panel>
{/if}

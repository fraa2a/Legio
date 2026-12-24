<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { t, language } from "../../i18n";
  import { createDraftAutosave } from "../../services/autosave.svelte.js";
  import { untrack } from "svelte";
  import { get } from "svelte/store";
  import type { Game } from "../../services/local-state";
  import { toMessage } from "../../utils/errors";
  import { deleteGame, games, hideSteamGame, saveGame } from "../../stores/games";
  import { settings } from "../../stores/settings";
  import SteamGameSearch from "./SteamGameSearch.svelte";
  import UninstallGameDialog from "./UninstallGameDialog.svelte";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import Button from "../../components/ui/Button.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import ResetSetting from "../../components/ui/ResetSetting.svelte";
  import type { CatalogGame } from "../../services/catalog";

  let { game, onRemoved, section = "general", running = false }: {
    game: Game;
    onRemoved: (removed: Game) => void;
    section?: "general" | "danger";
    running?: boolean;
  } = $props();

  // The custom name; null means the automatic one is used.
  let name = $state<string | null>(untrack(() => game.nameOverride));
  const cannotUninstall = $derived(t("Chiudi il gioco prima di disinstallarlo.", $language));
  const cannotRemove = $derived(t("Disattiva la sincronizzazione dei giochi Steam nelle impostazioni per rimuoverlo, oppure usa Nascondi dalla libreria per nascondere solo questo gioco.", $language));

  let pending = $state(false);
  let confirmingRemove = $state(false);
  let confirmingUninstall = $state(false);
  let identityPending = $state(false);

  const nameValue = $derived(name ?? game.automaticName ?? game.name);
  const canResetName = $derived(game.automaticName !== null && name !== null);
  const removeBlocked = $derived(game.steamInstallPath !== null && $settings.data.syncSteamGames);

  // Every save sends the whole identity, so it starts from the last saved one. The store is
  // read because a queued save can run after this panel closes, when `game` no longer updates.
  function savedGame(): Game {
    return get(games).data.find((item) => item.id === game.id) ?? game;
  }

  const autosave = createDraftAutosave<string | null>({
    capture: () => name === null ? null : name.trim(),
    invalid: (override) => override === "" ? t("Il nome visualizzato non può essere vuoto.", $language) : null,
    persist: async (override) => {
      const { id, steamAppId, automaticName } = savedGame();
      await saveGame({ id, steamAppId, automaticName, nameOverride: override });
    },
    onError: (error) => showToast(toMessage(error), "error", { persistent: true }),
  });
  autosave.setBaseline(untrack(() => name?.trim() ?? null));

  async function remove(): Promise<void> {
    pending = true;
    try {
      await deleteGame(game.id);
      confirmingRemove = false;
      autosave.clearBaseline();
      onRemoved(game);
    } catch (error) {
      showToast(toMessage(error), "error", { persistent: true });
    } finally {
      pending = false;
    }
  }

  async function hide(): Promise<void> {
    pending = true;
    try {
      await hideSteamGame(game.id);
      autosave.clearBaseline();
      onRemoved(game);
    } catch (error) {
      showToast(toMessage(error), "error", { persistent: true });
    } finally {
      pending = false;
    }
  }

  async function linkCandidate(candidate: CatalogGame): Promise<boolean> {
    if (pending || identityPending) return false;
    identityPending = true;
    try {
      await autosave.enqueue(async () => {
        const saved = savedGame();
        const override = name?.trim() || saved.nameOverride;
        await saveGame({
          id: saved.id,
          steamAppId: candidate.steamAppId,
          automaticName: candidate.name,
          nameOverride: override,
        });
        autosave.setBaseline(override);
      });
      return true;
    } catch (error) {
      showToast(toMessage(error), "error", { persistent: true });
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
    oninput={(value) => (name = value)}
    onblur={autosave.reportInvalid}
    hint={game.automaticName !== null
      ? t("Nome automatico: {0}", $language, [game.automaticName])
      : t("Nessun nome automatico disponibile per questa voce.", $language)}
  /></div>
    {#if canResetName}<ResetSetting label={t("Ripristina nome automatico", $language)} onClick={() => { name = null; void autosave.saveNow(); }} />{/if}
  </div>
</Panel>

{#if game.steamInstallPath === null && game.executablePath !== null}
  <Panel title={t("Identità Steam", $language)}>
    {#if game.steamAppId !== null}
      <p class="text-sm text-legio-fg">
        {game.automaticName ?? game.name} <span class="text-legio-fg-subtle">({game.steamAppId})</span>
      </p>
    {/if}
    <SteamGameSearch id="edit-steam-game-search" disabled={pending || identityPending} onSelect={linkCandidate} />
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
    <div title={running ? cannotUninstall : undefined}>
      <Button label={t("Disinstalla gioco", $language)} variant="danger-soft" disabled={running || pending || identityPending} onClick={() => (confirmingUninstall = true)}>
        {#if running}<span class="sr-only">{cannotUninstall}</span>{/if}
      </Button>
    </div>
  </Panel>
  {#if confirmingUninstall}
    <UninstallGameDialog {game} onClose={() => (confirmingUninstall = false)} {onRemoved} />
  {/if}
{/if}
<Panel title={t("Rimuovi dalla libreria", $language)}>
  <p class="text-sm text-legio-fg-muted">{t("Rimuovi questa voce senza toccare i file del gioco.", $language)}</p>
  <div title={removeBlocked ? cannotRemove : undefined}>
    <Button label={t("Rimuovi gioco", $language)} variant="danger-soft" disabled={removeBlocked || pending || identityPending} onClick={() => (confirmingRemove = true)}>
      {#if removeBlocked}<span class="sr-only">{cannotRemove}</span>{/if}
    </Button>
  </div>
</Panel>
<ConfirmDialog
  open={confirmingRemove}
  title={t("Rimuovi dalla libreria", $language)}
  message={t("{0} verrà rimosso dalla libreria. I file installati non vengono eliminati.", $language, [game.name])}
  confirmLabel={t("Rimuovi", $language)}
  tone="danger"
  pending={pending}
  confirmDisabled={identityPending || removeBlocked}
  onConfirm={() => void remove()}
  onClose={() => (confirmingRemove = false)}
/>
{/if}

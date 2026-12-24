<script lang="ts">
  import { t, language } from "../../i18n";
  import { onDestroy } from "svelte";
  import type { Game } from "../../services/local-state";
  import {
    acquireGameArtwork,
    gameArtworkRevision,
    resetGameBanner,
    resetGameIcon,
    setGameBanner,
    setGameIcon,
  } from "../../services/game-artwork";
  import { pickGameArtworkFile } from "../../services/dialog";
  import { toMessage } from "../../utils/errors";
  import Button from "../../components/ui/Button.svelte";
  import RefreshIcon from "../../components/ui/RefreshIcon.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import SteamGridDbPicker from "./SteamGridDbPicker.svelte";
  import { refreshSteamImages } from "../../services/steam-details";
  import { loadSteamDetails } from "../../stores/steam-details";
  import { showToast } from "../../stores/toast";
  import { dropNotificationRetry } from "../../stores/notifications";

  let { game }: { game: Game } = $props();
  let iconUrl = $state<string | null>(null);
  let bannerUrl = $state<string | null>(null);
  let loading = $state(true);
  let pending = $state(false);
  let refreshingImages = $state(false);
  let pickerOpen = $state(false);

  let destroyed = false;
  let requestId = 0;
  let releaseArtwork = () => {};
  let retryId: number | null = null;
  const artworkGameId = $derived(game.id);
  onDestroy(() => {
    destroyed = true;
    invalidateRetry();
    releaseArtwork();
  });
  $effect(() => {
    const id = artworkGameId;
    void $gameArtworkRevision[`${id}:icon`];
    void $gameArtworkRevision[`${id}:banner`];
    void load(id);
  });

  function invalidateRetry(): void {
    if (retryId !== null) dropNotificationRetry(retryId);
    retryId = null;
  }

  async function load(id = artworkGameId): Promise<void> {
    if (destroyed || id !== artworkGameId) return;
    invalidateRetry();
    const request = ++requestId;
    releaseArtwork();
    const icon = acquireGameArtwork(id, "icon");
    const banner = acquireGameArtwork(id, "banner");
    releaseArtwork = () => { icon.release(); banner.release(); };
    loading = true;
    try {
      const [iconResult, bannerResult] = await Promise.all([icon.ready, banner.ready]);
      if (destroyed || request !== requestId) return;
      iconUrl = iconResult;
      bannerUrl = bannerResult;
    } catch (cause) {
      if (!destroyed && id === artworkGameId && request === requestId) {
        retryId = showToast(toMessage(cause), "error", { persistent: true, onRetry: () => void load(id) });
      }
    } finally {
      if (!destroyed && request === requestId) loading = false;
    }
  }

  async function choose(kind: "icon" | "banner"): Promise<void> {
    try {
      const path = await pickGameArtworkFile();
      if (path === null || destroyed || pending) return;
      await runAction(async () => {
        if (kind === "icon") await setGameIcon(game.id, path);
        else await setGameBanner(game.id, path);
      });
    } catch (cause) {
      if (!destroyed) showToast(toMessage(cause), "error", { persistent: true });
    }
  }

  async function refreshImages(): Promise<void> {
    refreshingImages = true;
    try {
      await runAction(async () => {
        if (game.steamAppId !== null) {
          await loadSteamDetails(game.steamAppId, "force_refresh");
          await refreshSteamImages(game.steamAppId);
        }
      }, t("Immagini aggiornate.", $language));
    } finally {
      refreshingImages = false;
    }
  }

  async function reset(kind: "icon" | "banner"): Promise<void> {
    await runAction(async () => {
      if (kind === "icon") {
        await resetGameIcon(game.id);
      } else {
        await resetGameBanner(game.id);
      }
    }, t("Immagine ripristinata.", $language));
  }

  async function runAction(action: () => Promise<void>, success = t("Immagine salvata.", $language)): Promise<void> {
    if (destroyed || pending) return;
    pending = true;
    try {
      await action();
      if (!destroyed) showToast(success, "success");
    } catch (cause) {
      if (!destroyed) showToast(toMessage(cause), "error", { persistent: true });
    } finally {
      if (!destroyed) pending = false;
    }
  }
</script>

<Panel title={t("Personalizzazione", $language)}>
  <p class="text-sm text-legio-fg-muted">{t("Scegli le immagini usate per questo gioco. I file vengono copiati nei dati di Legio.", $language)}</p>
  <div class="flex flex-wrap items-center gap-3">
    <Button label={t("Aggiorna immagini", $language)} variant="secondary" disabled={pending || game.steamAppId === null} onClick={() => void refreshImages()}><RefreshIcon spinning={refreshingImages} /></Button>
    <p class="text-xs text-legio-fg-muted">{t("Riscarica le immagini Steam senza modificare quelle personalizzate.", $language)}</p>
  </div>
  <div class="flex flex-wrap items-center gap-3">
    <Button label={t("Scegli da SteamGridDB", $language)} variant="secondary" disabled={pending} onClick={() => { pickerOpen = true; }} />
    <p class="text-xs text-legio-fg-muted">{t("Cerca hero, copertine e icone online. Richiede una chiave API nelle impostazioni.", $language)}</p>
  </div>

  {#if loading}
    <p class="text-sm text-legio-fg-muted" role="status">{t("Caricamento delle immagini...", $language)}</p>
  {:else}
    <div class="grid gap-6">
      <section class="flex flex-col gap-3">
        <h3 class="text-sm font-semibold">{t("Icona", $language)}</h3>
        {#if iconUrl !== null}<img src={iconUrl} alt={t("Icona personalizzata di {0}", $language, [game.name])} class="size-20 rounded-card object-cover" />{/if}
        <div class="flex flex-wrap gap-2">
          <Button label={t("Scegli immagine", $language)} variant="secondary" disabled={pending} onClick={() => void choose("icon")} />
          {#if iconUrl !== null}<Button label={t("Ripristina", $language)} variant="secondary" disabled={pending} onClick={() => void reset("icon")} />{/if}
        </div>
      </section>
      <section class="flex flex-col gap-3">
        <h3 class="text-sm font-semibold">Banner</h3>
        {#if bannerUrl !== null}<img src={bannerUrl} alt={t("Banner personalizzato di {0}", $language, [game.name])} class="aspect-[2.2/1] max-h-48 w-full rounded-card object-cover" />{/if}
        <div class="flex flex-wrap gap-2">
          <Button label={t("Scegli immagine", $language)} variant="secondary" disabled={pending} onClick={() => void choose("banner")} />
          {#if bannerUrl !== null}<Button label={t("Ripristina", $language)} variant="secondary" disabled={pending} onClick={() => void reset("banner")} />{/if}
        </div>
      </section>
    </div>
  {/if}
  {#if pickerOpen}<SteamGridDbPicker {game} onClose={() => { pickerOpen = false; }} />{/if}
</Panel>

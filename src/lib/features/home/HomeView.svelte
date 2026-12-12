<script lang="ts">
  import { coverWidth } from "../library/library-model";
  import { t, language } from "../../i18n";
  import { onMount } from "svelte";
  import { startVisibleRefresh } from "../../stores/visible-refresh";
  import Button from "../../components/ui/Button.svelte";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import Skeleton from "../../components/ui/Skeleton.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import { games } from "../../stores/games";
  import { launchStateByGame, launchStates } from "../../stores/launch";
  import { activeSection, openGame, openSettings, playtimeRecapOpen, selectSection } from "../../stores/navigation";
  import { appInfo } from "../../stores/app-info";
  import { addGameDialogOpen, libraryView } from "../../stores/library-ui";
  import { steamLibrary, importSteamLibrary } from "../../stores/steam-library";
  import { settings } from "../../stores/settings";
  import { markStartup } from "../../utils/startup-metrics";
  import { playtime, recentGameIds } from "../../stores/playtime";
  import GameCard from "../library/GameCard.svelte";
  import GameSettingsDialog from "../library/GameSettingsDialog.svelte";
  import ChangelogPanel from "./ChangelogPanel.svelte";
  import ActivityCalendar from "./ActivityCalendar.svelte";
  import LastPlayedHero from "./LastPlayedHero.svelte";
  import { recentGames } from "./home-model";

  function addGame(): void {
    selectSection("library");
    addGameDialogOpen.set(true);
  }

  const recent = $derived(recentGames($games.data, $playtime.data, $recentGameIds.data));
  const lastPlayed = $derived(recent[0] ?? null);
  let settingsGameId = $state<string | null>(null);
  const settingsGame = $derived($games.data.find((game) => game.id === settingsGameId) ?? null);
  const loading = $derived(($steamLibrary.importing || $games.status === 'idle' || $games.status === 'loading' || $playtime.status === 'idle' || $playtime.status === 'loading') && lastPlayed === null);

  onMount(() => startVisibleRefresh(() => void playtime.load(), 30000));

  $effect(() => {
    if ($activeSection === "home" && !$playtimeRecapOpen && !$settings.data.launchInLibrary
      && $appInfo.data.startupLaunchGameId === null && !loading
      && ($games.status === "ready" || $games.status === "empty")) markStartup("route-usable");
  });
</script>

<div class="@container flex h-full min-h-0 flex-col gap-2.5">
  {#if $games.status === "error" && $games.data.length > 0}
    <StateBlock status={$games.status} hasData={$games.data.length > 0} error={$games.error} onRetry={() => void games.load()} />
  {/if}
  {#if $playtime.error !== null}<ErrorBanner message={t("Tempo di gioco: {0}", $language, [$playtime.error])} onRetry={() => void playtime.load()} />{/if}
  {#if $launchStates.error !== null}<ErrorBanner message={t("Stato dei giochi: {0}", $language, [$launchStates.error])} onRetry={() => void launchStates.load()} />{/if}

  <div class="grid min-h-max gap-2.5 @min-[42rem]:min-h-0 @min-[42rem]:flex-1 @min-[42rem]:grid-cols-[minmax(0,1fr)_minmax(0,18rem)]">
    <div class="flex min-h-0 min-w-0 flex-col @max-[42rem]:min-h-max">
      {#if lastPlayed !== null}
        {#key lastPlayed.game.id}
          <LastPlayedHero game={lastPlayed.game} summary={lastPlayed.summary} onSettings={() => settingsGameId = lastPlayed?.game.id ?? null} />
        {/key}
      {:else if $games.status === "error" && !$games.data.length}
        <StateBlock status="error" error={$games.error} onRetry={() => void games.load()} />
      {:else if loading}
        <div class="legio-glass flex min-h-0 flex-1 flex-col justify-end gap-3 overflow-hidden rounded-panel p-inset-wide" role="status" aria-busy="true">
          <span class="sr-only">{t("Caricamento dell'ultima partita...", $language)}</span>
          <Skeleton class="h-4 w-32 max-w-full" />
          <Skeleton class="h-16 w-56 max-w-full" />
          <Skeleton class="h-4 w-48 max-w-full" />
          <Skeleton class="mt-1 h-control-hero w-60 max-w-full" />
        </div>
      {:else if $games.data.length === 0}
        <section class="legio-glass flex min-h-0 flex-1 flex-col items-start justify-center-safe gap-4 overflow-y-auto rounded-panel p-6">
          <h1 class="legio-page-title">{t("Inizia la tua libreria", $language)}</h1>
          {#if $steamLibrary.error && $settings.data.syncSteamGames}
            <ErrorBanner message={$steamLibrary.error} />
          {:else if $steamLibrary.importResult && $settings.data.syncSteamGames}
            <p class="text-sm text-legio-fg-muted" role="status">{t("Nessun gioco Steam visibile. Controlla le librerie o aggiungi un gioco manualmente.", $language)}</p>
          {/if}
          <div class="flex flex-wrap gap-3">
            {#if $settings.data.syncSteamGames}
              <Button label={t("Importa da Steam", $language)} onClick={() => void importSteamLibrary()} />
            {/if}
            <Button label={t("Aggiungi gioco", $language)} variant={$settings.data.syncSteamGames ? "secondary" : "primary"} onClick={addGame} />
            <Button label={t("Librerie e sorgenti", $language)} variant="ghost" onClick={() => openSettings("libraries")} />
          </div>
        </section>
      {:else}
        <section class="legio-glass flex min-h-0 flex-1 flex-col items-start justify-center-safe gap-4 overflow-y-auto rounded-panel p-6">
          <Icon name="play" size="xl" class="text-legio-activity" />
          <h1 class="legio-page-title">{t("La tua prossima partita ti aspetta", $language)}</h1>
          <p class="max-w-xl text-sm text-legio-fg-muted">{t("Avvia un gioco dalla libreria. Qui troverai l'ultima partita e la tua attività di gioco.", $language)}</p>
          <Button label={t("Apri la libreria", $language)} variant="secondary" onClick={() => selectSection('library')} />
        </section>
      {/if}
    </div>

    <div class="grid min-h-0 min-w-0 grid-cols-[minmax(0,1fr)] grid-rows-[auto_minmax(0,1fr)] gap-2.5 @min-[42rem]:[container-type:size]">
      <ActivityCalendar />
      <div class="changelog grid min-h-0"><ChangelogPanel /></div>
    </div>
  </div>

  {#if recent.length > 1}
    <Panel title={t("Giocati di recente", $language)} class="home-recent shrink-0">
      {#snippet actions()}
        <Button label={t("Libreria", $language)} variant="secondary" size="sm" onClick={() => selectSection('library')} />
      {/snippet}
      <ul class="grid max-w-[84rem] grid-cols-[repeat(3,minmax(min(100%,var(--library-tile-width)),1fr))] gap-2.5 overflow-x-auto overscroll-x-contain"
        style:--library-tile-width={coverWidth($libraryView.coverScale)}>
        {#each recent.slice(1, 4) as item (item.game.id)}
          <GameCard
            game={item.game}
            playtimeMilliseconds={item.summary.totalMilliseconds}
            lastPlayedAt={item.summary.lastPlayedAt}
            artworkAsset="library_header"
            showLogo={false}
            launch={$launchStateByGame.get(item.game.id)}
            onOpen={() => openGame(item.game.id)}
          />
        {/each}
      </ul>
    </Panel>
    <nav class="compact-recent hidden shrink-0 items-center gap-2 overflow-x-auto overscroll-x-contain" aria-label={t("Giocati di recente", $language)}>
      <span class="shrink-0 text-xs font-medium text-legio-fg-muted">{t("Recenti", $language)}</span>
      {#each recent.slice(1, 4) as item (item.game.id)}
        <button type="button" class="min-h-control-md min-w-0 flex-1 truncate rounded-control bg-legio-fill px-3 text-sm text-legio-fg hover:bg-legio-fill-hover focus-visible:-outline-offset-2"
          title={item.game.name} onclick={() => openGame(item.game.id)}>{item.game.name}</button>
      {/each}
    </nav>
  {/if}
</div>

{#if settingsGame !== null}
  <GameSettingsDialog game={settingsGame} onClose={() => settingsGameId = null} onRemoved={() => settingsGameId = null} />
{/if}

<style>
  /* The home fits the window: secondary panels give way on short windows instead of scrolling. */
  @container (max-height: 36rem) {
    .changelog { display: none; }
  }
  @media (max-height: 700px) {
    :global(.home-recent) { display: none; }
    .compact-recent { display: flex; }
  }
</style>

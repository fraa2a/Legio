<script lang="ts">
  import { t, language } from "../../i18n";
  import { onMount } from "svelte";
  import { startVisibleRefresh } from "../../stores/visible-refresh";
  import Button from "../../components/ui/Button.svelte";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import { games } from "../../stores/games";
  import { launchStateByGame, launchStates } from "../../stores/launch";
  import { activeSection, openGame, playtimeRecapOpen, selectSection } from "../../stores/navigation";
  import { appInfo } from "../../stores/app-info";
  import { settings } from "../../stores/settings";
  import { markStartup } from "../../utils/startup-metrics";
  import { playtime, recentGameIds } from "../../stores/playtime";
  import GameCard from "../library/GameCard.svelte";
  import GameSettingsDialog from "../library/GameSettingsDialog.svelte";
  import ChangelogPanel from "./ChangelogPanel.svelte";
  import ActivityCalendar from "./ActivityCalendar.svelte";
  import LastPlayedHero from "./LastPlayedHero.svelte";
  import { recentGames } from "./home-model";

  const recent = $derived(recentGames($games.data, $playtime.data, $recentGameIds.data));
  const lastPlayed = $derived(recent[0] ?? null);
  let settingsGameId = $state<string | null>(null);
  const settingsGame = $derived($games.data.find((game) => game.id === settingsGameId) ?? null);
  const loading = $derived(($games.status === 'idle' || $games.status === 'loading' || $playtime.status === 'idle' || $playtime.status === 'loading') && lastPlayed === null);

  onMount(() => startVisibleRefresh(() => void playtime.load(), 30000));

  $effect(() => {
    if ($activeSection === "home" && !$playtimeRecapOpen && !$settings.data.launchInLibrary
      && $appInfo.data.startupLaunchGameId === null && !loading
      && ($games.status === "ready" || $games.status === "empty")) markStartup("route-usable");
  });
</script>

<div class="@container flex h-full min-h-0 flex-col gap-2.5">
  <StateBlock status={$games.status} hasData={$games.data.length > 0} error={$games.error} onRetry={() => void games.load()} />
  {#if $playtime.error !== null}<ErrorBanner message={t("Tempo di gioco: {0}", $language, [$playtime.error])} onRetry={() => void playtime.load()} />{/if}
  {#if $launchStates.error !== null}<ErrorBanner message={t("Stato dei giochi: {0}", $language, [$launchStates.error])} onRetry={() => void launchStates.load()} />{/if}

  <div class="grid min-h-0 flex-1 gap-2.5 @min-[42rem]:grid-cols-[minmax(0,1fr)_minmax(0,18rem)]">
    <div class="flex min-h-0 min-w-0 flex-col">
      {#if lastPlayed !== null}
        {#key lastPlayed.game.id}
          <LastPlayedHero game={lastPlayed.game} summary={lastPlayed.summary} onSettings={() => settingsGameId = lastPlayed?.game.id ?? null} />
        {/key}
      {:else if loading}
        <StateBlock status="loading" error={null} loadingMessage={t("Caricamento dell'ultima partita...", $language)} />
      {:else}
        <section class="legio-glass flex min-h-0 flex-1 flex-col items-start justify-center gap-4 overflow-hidden rounded-panel p-6">
          <Icon name="play" size="xl" class="text-legio-activity" />
          <h1 class="text-2xl font-semibold text-legio-fg">{t("La tua prossima partita ti aspetta", $language)}</h1>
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

  <Panel title={t("Giocati di recente", $language)} class="home-recent shrink-0">
    {#snippet actions()}
      <Button label={t("Libreria", $language)} variant="secondary" size="sm" onClick={() => selectSection('library')} />
    {/snippet}
    {#if recent.length > 1}
      <ul class="grid auto-rows-max grid-cols-2 gap-2.5 sm:grid-cols-3">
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
    {:else}
      <p class="py-4 text-sm text-legio-fg-muted">{t("Gli altri giochi avviati di recente compariranno qui.", $language)}</p>
    {/if}
  </Panel>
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
  }
</style>

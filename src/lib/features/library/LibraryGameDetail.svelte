<script lang="ts">
  import { t, language } from "../../i18n";
  import { onMount } from "svelte";
  import { startVisibleRefresh } from "../../stores/visible-refresh";
  import { formatDateTime } from "../../utils/format";
  import { games } from "../../stores/games";
  import {
    abortGameLaunch,
    cancelPendingGameId,
    launchStateByGame,
    pendingGameId,
    playGame,
    stopGameProcess,
  } from "../../stores/launch";
  import { activeSection, closeGame, openGame, selectedGameId } from "../../stores/navigation";
  import { playtime } from "../../stores/playtime";
  import { steamDetails } from "../../stores/steam-details";
  import Button from "../../components/ui/Button.svelte";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import GameDetailShell from "./GameDetailShell.svelte";
  import GameSettingsDialog from "./GameSettingsDialog.svelte";
  import GameUpdateButton from "./GameUpdateButton.svelte";
  import GameLaunchControls from "./GameLaunchControls.svelte";
  import ReleasePicker from "./ReleasePicker.svelte";
  import AddGameDialog from "./AddGameDialog.svelte";
  import OrganizeGameDialog from "./OrganizeGameDialog.svelte";
  import GameModsPanel from "../modding/GameModsPanel.svelte";
  import { acquireGameArtwork, gameArtworkRevision } from "../../services/game-artwork";
  import { toMessage } from "../../utils/errors";
  import { nextVersionAfterRemoval } from "./library-model";
  import { changesProfile, hasModProfiles, instanceModStates, instanceReleaseOptions, parseInstanceOptionId, selectedInstanceId } from "./instance-options";
  import { busyProfiles, loadModdableGames, loadOnce, modProfiles, moddableGameById, profilesOfGames, selectProfile } from "../../stores/modding";
  import { describeModdingError } from "../../utils/modding-errors";
  import { showToast } from "../../stores/toast";
  import { libraryOrganization, organizationByGame, setFavorite } from "../../stores/library-organization";
  import { collectionMembership, libraryEntries } from "./library-organize";
  import { markStartup } from "../../utils/startup-metrics";

  let { gameId }: { gameId: string } = $props();

  const game = $derived($games.data.find((entry) => entry.id === gameId) ?? null);
  const steamAppId = $derived(game?.steamAppId ?? null);
  const launch = $derived(game === null ? undefined : $launchStateByGame.get(game.id));
  const details = $derived(steamAppId === null ? null : ($steamDetails[steamAppId]?.details ?? null));
  const moddable = $derived(game === null ? undefined : $moddableGameById.get(game.id));
  const name = $derived(game?.name ?? "");
  const libraryVersions = $derived(game === null ? [] : $games.data.filter((candidate) => candidate.steamAppId === null ? candidate.id === game.id : candidate.steamAppId === game.steamAppId));
  const moddableVersionIds = $derived(libraryVersions.filter((candidate) => hasModProfiles($moddableGameById.get(candidate.id))).map((candidate) => candidate.id));
  const versionProfiles = $derived(profilesOfGames(moddableVersionIds));
  const modStates = $derived(instanceModStates(moddableVersionIds, $moddableGameById, $versionProfiles, (id, activeProfileId) =>
    ($launchStateByGame.get(id)?.status ?? "idle") !== "idle" || (activeProfileId !== null && $busyProfiles.has(activeProfileId))));
  let switchingVersion = $state(false);
  const versionOptions = $derived(instanceReleaseOptions(libraryVersions.map((candidate) => {
    const lastPlayed = $playtime.data.find((summary) => summary.gameId === candidate.id)?.lastPlayedAt ?? null;
    return { id: candidate.id, name: candidate.name, subtitle: lastPlayed === null ? t("Mai giocato", $language) : t("Ultima partita: {0}", $language, [formatDateTime(lastPlayed / 1000, $language)]), isSteam: candidate.steamInstallPath !== null };
  }), modStates));
  const selectedVersionId = $derived(game === null ? "" : selectedInstanceId(game.id, modStates.get(game.id)));

  const organization = $derived(game === null ? null : libraryEntries(
    [{ game, group: libraryVersions, totalMilliseconds: 0 }],
    new Map(),
    $organizationByGame,
    collectionMembership($libraryOrganization.data.collections),
  )[0]);
  let organizeOpen = $state(false);
  let addVersionOpen = $state(false);
  let gameSettingsOpen = $state(false);
  let customBannerUrl = $state<string | null>(null);
  let customIconUrl = $state<string | null>(null);
  let artworkError = $state<string | null>(null);

  onMount(() => {
    void loadModdableGames();
    void libraryOrganization.load();
    return startVisibleRefresh(() => void playtime.load(), 30000);
  });

  $effect(() => {
    for (const id of moddableVersionIds) loadOnce(modProfiles(id));
  });

  $effect(() => {
    if ($selectedGameId !== gameId) return;
    if (game !== null) markStartup("route-usable");
    else if (($games.status === "ready" || $games.status === "empty") && !gameSettingsOpen) closeGame();
  });

  $effect(() => {
    const id = game?.id ?? null;
    if (id === null) { customBannerUrl = null; customIconUrl = null; return; }
    void $gameArtworkRevision[`${id}:banner`];
    void $gameArtworkRevision[`${id}:icon`];
    const banner = acquireGameArtwork(id, "banner");
    const icon = acquireGameArtwork(id, "icon");
    let cancelled = false;
    customBannerUrl = banner.url;
    customIconUrl = icon.url;
    artworkError = null;
    void Promise.all([banner.ready, icon.ready]).then(([bannerUrl, iconUrl]) => {
      if (cancelled) return;
      customBannerUrl = bannerUrl;
      customIconUrl = iconUrl;
    }, (cause: unknown) => { if (!cancelled) artworkError = toMessage(cause); });
    return () => { cancelled = true; banner.release(); icon.release(); };
  });

  async function selectVersion(id: string): Promise<void> {
    const originGameId = gameId;
    const target = parseInstanceOptionId(id);
    if (changesProfile(target, modStates.get(target.gameId))) {
      switchingVersion = true;
      try {
        await selectProfile(target.gameId, target.profileId);
      } catch (cause) {
        showToast(describeModdingError(toMessage(cause), $language), "error");
        return;
      } finally {
        switchingVersion = false;
      }
    }
    if ($activeSection === "library" && $selectedGameId === originGameId) {
      openGame(target.gameId);
    }
  }
</script>

{#if game === null}
  {#if $games.status === "idle" || $games.status === "loading"}
    <StateBlock status="loading" skeletonRows={1} skeletonClass="h-32" error={null} />
  {:else if $games.status === "error"}
    <StateBlock status="error" error={$games.error} onRetry={() => void games.load()} />
  {:else}
    <p class="legio-glass rounded-card p-6 text-legio-fg-muted">{t("Il gioco non è più disponibile.", $language)}</p>
  {/if}
{:else}
  <GameDetailShell
    {steamAppId}
    {name}
    launching={launch?.status === "launching"}
    artworkGameId={game.id}
    {customBannerUrl}
    {customIconUrl}
    thunderstoreCommunity={moddable?.ecosystemGameId ?? moddable?.steamMatchId ?? null}
  >
    {#snippet actions()}
      <GameLaunchControls
        {game}
        {launch}
        variant="primary"
        size="hero"
        class="w-60"
        actionPending={$pendingGameId === game.id}
        cancelPending={$cancelPendingGameId === game.id}
        onPlay={playGame}
        onCancel={abortGameLaunch}
        onStop={stopGameProcess}
      />
      {#if versionOptions.length > 0}
        <ReleasePicker
          class="min-w-88 max-w-md flex-1"
          {steamAppId}
          options={versionOptions}
          selectedId={selectedVersionId}
          onSelect={(id) => void selectVersion(id)}
          disabled={switchingVersion}
          onAdd={libraryVersions.length === 1 && steamAppId !== null ? () => { addVersionOpen = true; } : undefined}
        />
      {/if}
      {#if organization !== null}
        <Button
          label={organization.favorite ? t("Rimuovi dai preferiti", $language) : t("Aggiungi ai preferiti", $language)}
          iconOnly
          variant="overlay"
          size="hero"
          pressed={organization.favorite}
          onClick={() => setFavorite(organization.gameIds, !organization.favorite).catch((error: unknown) => showToast(toMessage(error), "error"))}
        >
          <Icon name="star" size="xl" class={organization.favorite ? "fill-current text-legio-warning light:text-white" : ""} />
        </Button>
        <Button label={t("Organizza {0}", $language, [name])} iconOnly variant="overlay" size="hero" onClick={() => (organizeOpen = true)}>
          <Icon name="collection" size="xl" />
        </Button>
      {/if}
      <Button label={t("Impostazioni del gioco", $language)} iconOnly variant="overlay" size="hero" onClick={() => (gameSettingsOpen = true)}>
        <Icon name="settings" size="xl" />
      </Button>
    {/snippet}

    {#snippet notices()}
      {#if artworkError !== null}
        <ErrorBanner message={artworkError} />
      {/if}
      <GameUpdateButton gameId={game.id} />
    {/snippet}

    {#snippet sidebar()}
      <GameModsPanel gameId={game.id} />
    {/snippet}
  </GameDetailShell>
{/if}

{#if gameSettingsOpen && game !== null}
  <GameSettingsDialog
    {game}
    onClose={() => (gameSettingsOpen = false)}
    onRemoved={(removed) => {
      const nextId = nextVersionAfterRemoval(removed, $games.data, $playtime.data);
      gameSettingsOpen = false;
      if (nextId === null) closeGame();
      else openGame(nextId);
    }}
  />
{/if}

{#if organizeOpen && organization !== null}
  <OrganizeGameDialog
    {name}
    gameIds={organization.gameIds}
    playStatus={organization.playStatus}
    onClose={() => (organizeOpen = false)}
  />
{/if}

{#if addVersionOpen && game !== null && steamAppId !== null}
  <AddGameDialog prefill={{ steamAppId, name: details?.name ?? game.name, suggestedName: `${game.name} (2)` }} onClose={() => (addVersionOpen = false)} />
{/if}

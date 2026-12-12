<script lang="ts">
  import { t, language } from "../../i18n";
  import { onMount } from "svelte";
  import { startVisibleRefresh } from "../../stores/visible-refresh";
  import Button from "../../components/ui/Button.svelte";
  import { playStatusLabel } from "./library-labels";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import Skeleton from "../../components/ui/Skeleton.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import Callout from "../../components/ui/Callout.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import IconButton from "../../components/ui/IconButton.svelte";
  import type { LibraryViewPreferences } from "../../services/local-state";
  import { games } from "../../stores/games";
  import { markStartup } from "../../utils/startup-metrics";
  import { addGameDialogOpen, libraryCollection, libraryPortrait, libraryQuery, libraryView, updateLibraryView } from "../../stores/library-ui";
  import { libraryOrganization, organizationByGame, setFavorite } from "../../stores/library-organization";
  import { launchStateByGame } from "../../stores/launch";
  import { activeSection, openGame, selectedGameId } from "../../stores/navigation";
  import { showTitleBarContent } from "../../stores/title-bar";
  import { playtime } from "../../stores/playtime";
  import { importSteamLibrary, steamLibrary } from "../../stores/steam-library";
  import { settings } from "../../stores/settings";
  import { showToast } from "../../stores/toast";
  import { toMessage } from "../../utils/errors";
  import AddGameDialog from "./AddGameDialog.svelte";
  import CollectionsDialog from "./CollectionsDialog.svelte";
  import GameCard from "./GameCard.svelte";
  import LibraryFilterMenu from "./LibraryFilterMenu.svelte";
  import OrganizeGameDialog from "./OrganizeGameDialog.svelte";
  import { reflowOnResize } from "./grid-reflow";
  import { coverWidth, filterLibraryGroups, groupLibraryGames, libraryItemsUnsorted } from "./library-model";
  import { collectionMembership, filterEntries, hasActiveFilters, libraryEntries, sortEntries, type LibraryEntry } from "./library-organize";

  onMount(() => startVisibleRefresh(() => void playtime.load(), 30000));

  // Membership and insertion times follow games that were added or removed.
  $effect(() => {
    void $games.data;
    void libraryOrganization.load();
  });

  let organizingId = $state<string | null>(null);
  let collectionsOpen = $state(false);

  const allGroups = $derived(groupLibraryGames($games.data));
  const groups = $derived(filterLibraryGroups(allGroups, $libraryQuery));
  const summaries = $derived(new Map($playtime.data.map((summary) => [summary.gameId, summary])));
  const collections = $derived($libraryOrganization.data.collections);
  const entries = $derived(libraryEntries(
    libraryItemsUnsorted(groups, $libraryQuery, summaries, $launchStateByGame),
    summaries,
    $organizationByGame,
    collectionMembership(collections),
  ));
  const collectionFilter = $derived(collections.some((collection) => collection.id === $libraryCollection) ? $libraryCollection : null);
  const visible = $derived(sortEntries(filterEntries(entries, $libraryView, collectionFilter), $libraryView.sort, $libraryView.descending));
  const onPage = $derived($activeSection === "library" && $selectedGameId === null && $games.data.length > 0);
  const organizing = $derived(organizingId === null ? null : (entries.find((entry) => entry.game.id === organizingId) ?? null));
  const tileWidth = $derived(coverWidth($libraryView.coverScale, $libraryPortrait));
  const listStatus = $derived(
    $games.status === "idle" || ($steamLibrary.importing && $games.data.length === 0) ? "loading" : $games.status,
  );

  $effect(() => {
    if ($activeSection === "library" && $selectedGameId === null
      && (listStatus === "ready" || listStatus === "empty")) markStartup("route-usable");
  });

  function reportError(error: unknown): void {
    showToast(toMessage(error), "error");
  }

  function changeView(changes: Partial<LibraryViewPreferences>): void {
    updateLibraryView(changes).catch(reportError);
  }

  $effect(() => {
    if (!onPage) return;
    return showTitleBarContent({ start: viewControls });
  });

  function toggleFavorite(entry: LibraryEntry): void {
    setFavorite(entry.gameIds, !entry.favorite).catch(reportError);
  }
</script>

<div class="flex min-h-full flex-col gap-4">

  {#if $settings.data.syncSteamGames && $steamLibrary.error !== null}
    <ErrorBanner message={$steamLibrary.error} onRetry={() => void importSteamLibrary()} retryLabel={t("Riprova", $language)} />
  {/if}

  {#if $steamLibrary.importResult?.diagnostics.length}
    <Callout tone="warning" title={t("Diagnostica Steam", $language)} items={$steamLibrary.importResult.diagnostics} />
  {/if}

  {#if $libraryOrganization.error !== null}
    <ErrorBanner message={$libraryOrganization.error} onRetry={() => void libraryOrganization.reload()} retryLabel={t("Riprova", $language)} />
  {/if}

  <StateBlock
    status={listStatus}
    hasData={$games.data.length > 0}
    loadingContent={libraryPlaceholder}
    emptyIcon="library"
    emptyMessage={$settings.data.syncSteamGames
      ? t("Nessun gioco visibile. Puoi ripristinare i giochi Steam nascosti nelle impostazioni delle librerie.", $language)
      : t("La libreria è vuota. La sincronizzazione con Steam è disattivata.", $language)}
    error={$games.error}
    onRetry={() => void games.load()}
  />

  {#if listStatus === "empty"}
    <div class="flex justify-center">
      <Button label={t("Aggiungi gioco", $language)} onClick={() => addGameDialogOpen.set(true)} />
    </div>
  {:else if listStatus === "loading" && $games.data.length > 0}
    <p class="text-sm text-legio-fg-muted" role="status">{t("Aggiornamento in corso...", $language)}</p>
  {/if}

  {#snippet libraryPlaceholder()}
    <div
      style:--library-tile-width={tileWidth}
      class="grid grid-cols-[repeat(auto-fill,minmax(min(100%,var(--library-tile-width)),1fr))] gap-4"
    >
      {#each Array.from({ length: 8 }, (_, index) => index) as index (index)}
        <Skeleton class="w-full {$libraryPortrait ? 'aspect-[2/3]' : 'aspect-[2.14/1]'}" />
      {/each}
    </div>
  {/snippet}

  {#snippet card(entry: LibraryEntry, className = "")}
    <GameCard
      game={entry.game}
      portrait={$libraryPortrait}
      playtimeMilliseconds={entry.totalMilliseconds}
      launch={$launchStateByGame.get(entry.game.id)}
      favorite={entry.favorite}
      onToggleFavorite={() => toggleFavorite(entry)}
      onOrganize={() => (organizingId = entry.game.id)}
      onOpen={() => openGame(entry.game.id)}
      class={className}
    />
  {/snippet}

  {#if onPage && listStatus === "ready" && ($libraryQuery.trim() || hasActiveFilters($libraryView) || collectionFilter !== null)}
    <div class="flex flex-wrap items-center gap-2 text-sm text-legio-fg-muted">
      <span class="tabular-nums" role="status">{t("Risultati", $language)} ({visible.length})</span>
      {#if collectionFilter !== null}<span>{collections.find((collection) => collection.id === collectionFilter)?.name}</span>{/if}
      {#if $libraryView.favoritesOnly}<span>{t("Solo preferiti", $language)}</span>{/if}
      {#if $libraryView.playStatus !== null}<span>{playStatusLabel($libraryView.playStatus, $language)}</span>{/if}
      {#if $libraryQuery.trim()}
        <Button size="sm" variant="secondary" label={t("Cancella ricerca", $language)} onClick={() => libraryQuery.set("")} />
      {/if}
      {#if hasActiveFilters($libraryView) || collectionFilter !== null}
        <Button size="sm" variant="secondary" label={t("Azzera i filtri", $language)} onClick={() => { libraryCollection.set(null); changeView({ favoritesOnly: false, playStatus: null }); }} />
      {/if}
    </div>
  {/if}

  {#if visible.length > 0}
    <ul
      use:reflowOnResize={libraryPortrait}
      style:--library-tile-width={tileWidth}
      class="relative grid auto-rows-max grid-cols-[repeat(auto-fill,minmax(min(100%,var(--library-tile-width)),1fr))] gap-4"
    >
      {#each visible as entry (entry.game.id)}
        {@render card(entry)}
      {/each}
    </ul>
  {:else if $games.data.length > 0 && listStatus === "ready"}
    <div class="rounded-card legio-glass p-6 text-legio-fg-muted">
      <p>{groups.length === 0 && $libraryQuery.trim() ? t("Nessun gioco corrisponde alla ricerca.", $language) : t("Nessun gioco corrisponde ai filtri.", $language)}</p>
    </div>
  {/if}

</div>

{#if $addGameDialogOpen}
  <AddGameDialog onClose={() => addGameDialogOpen.set(false)} />
{/if}

{#if organizing !== null}
  <OrganizeGameDialog
    name={organizing.game.name}
    gameIds={organizing.gameIds}
    playStatus={organizing.playStatus}
    onClose={() => (organizingId = null)}
  />
{/if}

{#if collectionsOpen}
  <CollectionsDialog onClose={() => (collectionsOpen = false)} />
{/if}

{#snippet viewControls()}
  <div class="legio-glass flex h-control-md items-center gap-0.5 rounded-card p-1" role="toolbar" aria-label={t("Raccolte", $language)}>
    <IconButton label={t("Raccolte", $language)} title={t("Gestisci raccolte", $language)} onClick={() => (collectionsOpen = true)}>
      <Icon name="collection" />
    </IconButton>
  </div>
  <LibraryFilterMenu filters={$libraryView} onChange={changeView} {collections} collectionId={collectionFilter} onCollectionChange={(id) => libraryCollection.set(id)} />
{/snippet}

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
  import Icon, { type IconName } from "../../components/ui/Icon.svelte";
  import IconButton from "../../components/ui/IconButton.svelte";
  import type { LibrarySortKey, LibraryViewMode, LibraryViewPreferences } from "../../services/local-state";
  import { games } from "../../stores/games";
  import { markStartup } from "../../utils/startup-metrics";
  import { addGameDialogOpen, libraryPortrait, libraryQuery, libraryView, updateLibraryView } from "../../stores/library-ui";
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
  import LibraryList from "./LibraryList.svelte";
  import LibraryFilterMenu from "./LibraryFilterMenu.svelte";
  import OrganizeGameDialog from "./OrganizeGameDialog.svelte";
  import { reflowOnResize } from "./grid-reflow";
  import { coverWidth, filterLibraryGroups, groupLibraryGames, libraryItemsUnsorted } from "./library-model";
  import { collectionMembership, filterEntries, hasActiveFilters, libraryEntries, libraryShelves, nextSort, sortEntries, type LibraryEntry } from "./library-organize";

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
  const visible = $derived(sortEntries(filterEntries(entries, $libraryView), $libraryView.sort, $libraryView.descending));
  const onPage = $derived($activeSection === "library" && $selectedGameId === null && $games.data.length > 0);
  const viewModes = $derived<{ mode: LibraryViewMode; icon: IconName; label: string }[]>([
    { mode: "grid", icon: "grid", label: t("Griglia", $language) },
    { mode: "list", icon: "list", label: t("Elenco", $language) },
    { mode: "shelves", icon: "shelves", label: t("Scaffali", $language) },
  ]);
  const shelves = $derived($libraryView.mode === "shelves" ? libraryShelves(visible, collections, t("Senza raccolta", $language)) : []);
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

  function sortBy(key: LibrarySortKey): void {
    changeView(nextSort($libraryView, key));
  }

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
    {#if $libraryView.mode === "list"}
      {#each Array.from({ length: 7 }, (_, index) => index) as index (index)}
        <Skeleton class="h-control-md" />
      {/each}
    {:else}
      {@const shelvesMode = $libraryView.mode === "shelves"}
      {#if shelvesMode}<Skeleton class="h-6 w-40" />{/if}
      <div
        style:--library-tile-width={tileWidth}
        class={shelvesMode
          ? "flex gap-4 overflow-hidden"
          : "grid grid-cols-[repeat(auto-fill,minmax(min(100%,var(--library-tile-width)),1fr))] gap-4"}
      >
        {#each Array.from({ length: 8 }, (_, index) => index) as index (index)}
          <Skeleton class="{shelvesMode ? 'w-(--library-tile-width) shrink-0' : 'w-full'} {$libraryPortrait ? 'aspect-[2/3]' : 'aspect-[2.14/1]'}" />
        {/each}
      </div>
    {/if}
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

  {#if onPage && listStatus === "ready" && ($libraryQuery.trim() || hasActiveFilters($libraryView))}
    <div class="flex flex-wrap items-center gap-2 text-sm text-legio-fg-muted">
      <span class="tabular-nums" role="status">{t("Risultati", $language)} ({visible.length})</span>
      {#if $libraryView.favoritesOnly}<span>{t("Solo preferiti", $language)}</span>{/if}
      {#if $libraryView.playStatus !== null}<span>{playStatusLabel($libraryView.playStatus, $language)}</span>{/if}
      {#if $libraryQuery.trim()}
        <Button size="sm" variant="secondary" label={t("Cancella ricerca", $language)} onClick={() => libraryQuery.set("")} />
      {/if}
      {#if hasActiveFilters($libraryView)}
        <Button size="sm" variant="secondary" label={t("Azzera i filtri", $language)} onClick={() => changeView({ favoritesOnly: false, playStatus: null })} />
      {/if}
    </div>
  {/if}

  {#if visible.length > 0}
    {#if $libraryView.mode === "list"}
      <LibraryList
        entries={visible}
        sort={$libraryView.sort}
        descending={$libraryView.descending}
        onSort={sortBy}
        onOpen={(entry) => openGame(entry.game.id)}
        onToggleFavorite={toggleFavorite}
        onOrganize={(entry) => (organizingId = entry.game.id)}
      />
    {:else if $libraryView.mode === "shelves"}
      <div class="flex flex-col gap-6" style:--library-tile-width={tileWidth}>
        {#each shelves as shelf (shelf.id ?? "")}
          <section class="flex min-w-0 flex-col gap-2" aria-label={shelf.name}>
            <h2 class="legio-section-title">
              {shelf.name} <span class="text-sm font-normal text-legio-fg-muted tabular-nums">{shelf.entries.length}</span>
            </h2>
            <ul data-shelf={shelf.id ?? ""} use:reflowOnResize={libraryPortrait} class="relative flex gap-4 overflow-x-auto overscroll-x-contain pb-2">
              {#each shelf.entries as entry (entry.game.id)}
                {@render card(entry, "w-(--library-tile-width) shrink-0")}
              {/each}
            </ul>
          </section>
        {/each}
      </div>
    {:else}
      <ul
        use:reflowOnResize={libraryPortrait}
        style:--library-tile-width={tileWidth}
        class="relative grid auto-rows-max grid-cols-[repeat(auto-fill,minmax(min(100%,var(--library-tile-width)),1fr))] gap-4"
      >
        {#each visible as entry (entry.game.id)}
          {@render card(entry)}
        {/each}
      </ul>
    {/if}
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
  <div class="legio-glass flex h-control-md items-center gap-0.5 rounded-card p-1" role="toolbar" aria-label={t("Vista", $language)}>
    {#each viewModes as option (option.mode)}
      <IconButton label={option.label} title={option.label} pressed={$libraryView.mode === option.mode} onClick={() => changeView({ mode: option.mode })}>
        <Icon name={option.icon} />
      </IconButton>
    {/each}
    <span class="mx-0.5 h-4 w-px bg-legio-line-subtle" aria-hidden="true"></span>
    <IconButton label={t("Raccolte", $language)} title={t("Gestisci raccolte", $language)} onClick={() => (collectionsOpen = true)}>
      <Icon name="collection" />
    </IconButton>
  </div>
  <LibraryFilterMenu filters={$libraryView} onChange={changeView} />
{/snippet}

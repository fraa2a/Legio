<script lang="ts">
  import { tick } from "svelte";
  import { t, language } from "../../i18n";
  import Button from "../../components/ui/Button.svelte";
  import Badge from "../../components/ui/Badge.svelte";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import Pagination from "../../components/ui/Pagination.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import Callout from "../../components/ui/Callout.svelte";
  import type { Settings } from "../../services/local-state";
  import { cancelCatalogSearch, catalog, loadCatalogPage, retryCatalogSearch, runCatalogSearch } from "../../stores/catalog";
  import { settings, updateSettings } from "../../stores/settings";
  import { toMessage } from "../../utils/errors";
  import { pageCountFor, pageSize } from "../../utils/pagination";
  import { storeQuery } from "../../stores/library-ui";
  import { activeSection, openStoreGame, selectedStoreGame } from "../../stores/navigation";
  import { showTitleBarContent } from "../../stores/title-bar";
  import { refreshSource, sourceRefreshError, source } from "../../stores/source";
  import StoreGameDetail from "./StoreGameDetail.svelte";
  import StoreFilterMenu from "./StoreFilterMenu.svelte";
  import StoreGameCard from "./StoreGameCard.svelte";
  import { sourceReleasesFor, type SourceStatus } from "./source-status";

  interface StoreEntry {
    steamAppId: number;
    name: string;
    status: SourceStatus;
  }

  const manifest = $derived($source.data.manifest);
  const availabilityRevision = $derived($source.data.availabilityRevision ?? (manifest === null ? "none" : manifest));
  const contentRevision = $derived($source.data.contentRevision ?? (manifest === null ? "none" : manifest));
  const trimmed = $derived($storeQuery.trim());
  const options = $derived({ sort: $settings.data.storeSort, availability: $settings.data.storeAvailability });
  const onPage = $derived($activeSection === "store" && $selectedStoreGame === null);
  let savingFilter = $state(false);
  let filterError = $state<string | null>(null);
  let listElement: HTMLDivElement | undefined = $state();
  let scrollPage: HTMLElement | null = null;
  let listScrollTop = 0;
  let lastOpenedAppId: number | null = null;
  let restoreScroll = false;

  function openEntry(entry: StoreEntry): void {
    scrollPage = listElement?.closest<HTMLElement>("[data-page]") ?? null;
    listScrollTop = scrollPage?.scrollTop ?? 0;
    lastOpenedAppId = entry.steamAppId;
    restoreScroll = true;
    openStoreGame(entry);
    void tick().then(() => {
      if ($selectedStoreGame?.steamAppId === entry.steamAppId && scrollPage !== null) scrollPage.scrollTop = 0;
    });
  }

  $effect(() => {
    if ($selectedStoreGame !== null || !restoreScroll) return;
    const appId = lastOpenedAppId;
    restoreScroll = false;
    void tick().then(() => {
      if ($selectedStoreGame !== null) return;
      if (scrollPage?.isConnected) scrollPage.scrollTop = listScrollTop;
      if (appId !== null) {
        listElement?.querySelector<HTMLElement>(`[data-store-game-id="${appId}"]`)?.focus({ preventScroll: true });
      }
    });
  });

  async function saveFilter(changes: Partial<Settings>): Promise<void> {
    savingFilter = true;
    filterError = null;
    try {
      await updateSettings(changes);
    } catch (error) {
      filterError = toMessage(error);
    } finally {
      savingFilter = false;
    }
  }

  $effect(() => {
    if (!onPage) return;
    return showTitleBarContent({ start: filterControls });
  });

  const pageCount = $derived(pageCountFor($catalog.total));
  const currentPage = $derived($catalog.offset / pageSize + 1);
  const hasMore = $derived($catalog.nextRemoteOffset !== null);
  // Each title appears once; its releases are selected on the detail page.
  const visibleEntries: StoreEntry[] = $derived($catalog.results.map((result) => ({
    steamAppId: result.steamAppId,
    name: result.name,
    status: { availability: result.availability, entry: sourceReleasesFor(manifest, result.steamAppId)[0]?.entry ?? null },
  })));

  const emptyMessage = $derived.by(() => {
    if (options.availability !== "all") return t("Nessun gioco corrisponde ai filtri selezionati.", $language);
    if (trimmed.length === 0) {
      return t("Nessun gioco nella cache locale. Cerca un titolo o aggiungi una sorgente nelle impostazioni.", $language);
    }
    return t("Nessun risultato per questa ricerca.", $language);
  });

  $effect(() => {
    const value = $storeQuery;
    const selection = options;
    void availabilityRevision;
    void contentRevision;
    const timer = setTimeout(() => void runCatalogSearch(value, selection), 300);
    return () => {
      clearTimeout(timer);
      cancelCatalogSearch();
    };
  });
</script>

{#if $selectedStoreGame !== null}
  <StoreGameDetail storeGame={$selectedStoreGame} />
{:else}
  <div bind:this={listElement} class="flex min-h-full flex-col gap-4">
    {#if $sourceRefreshError}
      <ErrorBanner
        message={t("Impossibile aggiornare le sorgenti.", $language)}
        detail={$sourceRefreshError}
        onRetry={() => void refreshSource()}
        retryLabel={t("Riprova", $language)}
      />
    {/if}
    {#if filterError !== null}<ErrorBanner message={filterError} />{/if}

    {#if $source.data.warning}<Callout tone="warning" message={$source.data.warning} />{/if}

    {#if $catalog.error && $catalog.status !== "error"}
      <ErrorBanner message={$catalog.error}
        onRetry={retryCatalogSearch}
        retryLabel={t("Riprova", $language)} />
    {/if}

    {#if $catalog.results.length > 0 && ($catalog.refreshing || $source.data.stale)}
      <div class="flex flex-wrap items-center gap-3 text-xs text-legio-fg-subtle">
        {#if $catalog.refreshing}
          <span role="status">{t("Aggiornamento in corso...", $language)}</span>
        {/if}
        {#if $source.data.stale}
          <Badge tone="warning" title={t("Sorgente non aggiornata", $language)} />
        {/if}
      </div>
    {/if}

    <StateBlock
      status={$catalog.status}
      hasData={$catalog.results.length > 0}
      loadingMessage={t("Ricerca in corso...", $language)}
      skeletonRows={4}
      skeletonClass="h-28 sm:h-32"
      emptyIcon="search"
      {emptyMessage}
      error={$catalog.error}
      onRetry={retryCatalogSearch}
    />

    {#if $catalog.status === "empty" && (trimmed || options.availability !== "all")}
      <div class="flex flex-wrap justify-center gap-3">
        {#if trimmed}<Button variant="secondary" label={t("Cancella ricerca", $language)} onClick={() => storeQuery.set("")} />{/if}
        {#if options.availability !== "all"}
          <Button variant="secondary" disabled={savingFilter} label={t("Azzera i filtri", $language)} onClick={() => void saveFilter({ storeAvailability: "all" })} />
        {/if}
      </div>
    {/if}

    {#if visibleEntries.length > 0}
      <ul class="flex flex-col gap-2">
        {#each visibleEntries as entry (entry.steamAppId)}
          <StoreGameCard
            steamAppId={entry.steamAppId}
            name={entry.name}
            status={entry.status}
            onOpen={() => openEntry(entry)}
          />
        {/each}
      </ul>
    {/if}
    {#if pageCount > 1 || hasMore}
      <Pagination page={currentPage} {pageCount} {hasMore} disabled={$catalog.refreshing} onChange={(page) => void loadCatalogPage(page)} />
    {/if}
  </div>
{/if}

{#snippet filterControls()}
  <StoreFilterMenu sort={options.sort} availability={options.availability} disabled={savingFilter} onChange={(changes) => void saveFilter(changes)} />
{/snippet}

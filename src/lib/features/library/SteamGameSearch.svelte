<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { onDestroy, untrack } from "svelte";
  import { t, language } from "../../i18n";
  import { toMessage } from "../../utils/errors";
  import { cachedCatalogSearch, refreshCatalogCached, searchCatalog, type CatalogGame } from "../../services/catalog";
  import Button from "../../components/ui/Button.svelte";
  import { ExpandingSurface, openSurface } from "../../components/ui/expanding-surface.svelte.js";
  import TextField from "../../components/ui/TextField.svelte";
  import { placePopover } from "../../utils/popover-placement";

  let { id, value = $bindable(""), disabled = false, onSelect, onQueryChange }: {
    id: string;
    value?: string;
    disabled?: boolean;
    onSelect: (game: CatalogGame) => boolean | Promise<boolean>;
    onQueryChange?: () => void;
  } = $props();

  let searchResults = $state<CatalogGame[]>([]);
  let searchStatus = $state<"idle" | "loading" | "ready" | "empty" | "stale">("idle");
  let selecting = $state(false);
  let searchRequest = 0;
  let retry = $state(0);
  onDestroy(() => { searchRequest++; });

  const panelHeight = 192;
  let root: HTMLDivElement;
  let field = $state<HTMLInputElement | HTMLTextAreaElement>();
  let above = $state(false);
  let edge = $state(0);
  let left = $state(0);
  let width = $state(0);
  let maxHeight = $state(panelHeight);
  const surface = new ExpandingSurface({ root: () => root, trigger: () => field, collapsed: { height: "0px" } });

  function place(): void {
    if (field === undefined) return;
    const anchor = field.getBoundingClientRect();
    const placement = placePopover(anchor, panelHeight, window.innerHeight);
    above = placement.above;
    edge = above ? window.innerHeight - anchor.top : anchor.bottom;
    left = anchor.left;
    width = anchor.width;
    maxHeight = Math.min(panelHeight, placement.maxHeight);
  }

  function showResults(): void {
    if (searchStatus !== "idle") void surface.show({ place });
  }

  $effect(() => {
    // Only a new status opens or closes the panel, not the state of the panel itself.
    const idle = searchStatus === "idle";
    untrack(() => idle ? surface.close(false) : showResults());
  });

  async function choose(game: CatalogGame): Promise<void> {
    if (disabled || selecting) return;
    selecting = true;
    try {
      if (await onSelect(game)) value = "";
    } finally {
      selecting = false;
    }
  }

  $effect(() => {
    void retry;
    const query = value.trim();
    const request = ++searchRequest;
    searchResults = [];
    if (query.length < 2) {
      searchStatus = "idle";
      return;
    }
    const known = cachedCatalogSearch(query);
    if (known !== null) {
      searchResults = known.games;
      searchStatus = known.games.length > 0 ? "ready" : "empty";
      return;
    }
    searchStatus = "loading";
    const timer = setTimeout(() => {
      void (async () => {
        try {
          for (let attempt = 0; attempt < 2; attempt++) {
            const cached = await searchCatalog(query);
            if (request !== searchRequest) return;
            if (cached !== null) {
              searchResults = cached.games;
              searchStatus = cached.games.length > 0 ? "ready" : "empty";
            }
            const fresh = await refreshCatalogCached(query);
            if (request !== searchRequest) return;
            if (fresh !== null) {
              searchResults = fresh.games;
              searchStatus = fresh.games.length > 0 ? "ready" : "empty";
              return;
            }
            if (cached !== null) {
              // The refresh was invalidated; the previous result is not authoritative.
              searchResults = [];
              searchStatus = "loading";
            }
          }
          searchStatus = "stale";
        } catch (error) {
          if (request !== searchRequest) return;
          showToast(t("Ricerca Steam non disponibile.", $language), "warning", { detail: toMessage(error) });
          if (searchResults.length === 0) searchStatus = "stale";
        }
      })();
    }, 300);
    return () => clearTimeout(timer);
  });
</script>

<svelte:window onclick={surface.closeOutside} onfocusin={surface.closeOutside} onscrollcapture={() => { if (surface.open) place(); }} />

<!-- The field and its results form one surface over the page, so nothing around the field moves. -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div bind:this={root} onkeydown={surface.closeOnEscape}>
  <TextField {id} bind:element={field} label={t("Cerca gioco su Steam", $language)} type="search" value={value} placeholder={t("Cerca per nome", $language)} disabled={disabled || selecting}
    class={surface.open ? (above ? "[&_input]:rounded-t-none" : "[&_input]:rounded-b-none") : ""}
    onclick={showResults} oninput={(next) => { value = next; onQueryChange?.(); showResults(); }} />
  {#if surface.open}
    <div
      bind:this={surface.panel}
      popover="manual"
      style:top={above ? "auto" : `${edge}px`}
      style:bottom={above ? `${edge}px` : "auto"}
      style:left="{left}px"
      style:right="auto"
      style:width="{width}px"
      style:max-height="{maxHeight}px"
      class="fixed m-0 overflow-y-auto overscroll-contain border-legio-line-control text-legio-fg {above ? 'rounded-t-control border-x border-t' : 'rounded-b-control border-x border-b'} {openSurface}"
    >
      {#if searchResults.length > 0}
        <ul aria-label={t("Risultati Steam", $language)}>
          {#each searchResults as result (result.steamAppId)}
            <li>
              <button type="button" class="flex h-control-lg w-full items-center px-3 text-start text-sm text-legio-fg hover:bg-legio-fill-hover focus-visible:-outline-offset-2"
                disabled={disabled || selecting} onclick={() => void choose(result)}>
                <span class="truncate">{result.name}</span>
              </button>
            </li>
          {/each}
        </ul>
      {:else if searchStatus === "stale"}
        <div class="flex items-center justify-between gap-3 p-3">
          <p class="text-sm text-legio-fg-muted">{t("La ricerca su Steam non è riuscita.", $language)}</p>
          <Button label={t("Riprova", $language)} variant="secondary" size="sm" onClick={() => { retry++; }} />
        </div>
      {:else}
        <p class="p-3 text-sm text-legio-fg-muted" role="status">{searchStatus === "empty" ? t("Nessun risultato per questa ricerca.", $language) : t("Ricerca in corso...", $language)}</p>
      {/if}
    </div>
  {/if}
</div>

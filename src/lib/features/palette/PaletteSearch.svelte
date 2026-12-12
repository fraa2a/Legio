<script lang="ts">
  import { tick } from "svelte";
  import { t, language } from "../../i18n";
  import Icon from "../../components/ui/Icon.svelte";
  import { openSurface } from "../../components/ui/expanding-surface.svelte.js";
  import { popoverDuration, popoverEasing } from "../../utils/motion";
  import { appInfo } from "../../stores/app-info";
  import { diskUsageDialogOpen } from "../../stores/disk-usage";
  import { shortcutsOpen } from "../../stores/shortcuts";
  import { games } from "../../stores/games";
  import { addGameDialogOpen, storeQuery } from "../../stores/library-ui";
  import { openGame, openPlaytimeRecap, openSettings, sectionLabels, sections, selectSection } from "../../stores/navigation";
  import { settingsCategories } from "../settings/settings-categories";
  import { createPaletteIndex, indexedPaletteResults, paletteEntries, type PaletteActions, type PaletteEntry } from "./palette-model";

  let { id }: { id: string } = $props();

  const listId = $props.id();
  const collapsed = { height: "0px", paddingTop: "0px", paddingBottom: "0px" };

  let root: HTMLDivElement;
  let list = $state<HTMLDivElement>();
  let input = $state<HTMLInputElement>();
  let animation: Animation | undefined;
  let query = $state("");
  let active = $state(0);
  let open = $state(false);
  let closing = $state(false);
  const expanded = $derived(open && !closing);

  const actions: PaletteActions = {
    selectSection,
    openGame,
    addGame: () => {
      selectSection("library");
      addGameDialogOpen.set(true);
    },
    openDiskUsage: () => diskUsageDialogOpen.set(true),
    openPlaytimeRecap,
    openShortcuts: () => shortcutsOpen.set(true),
    openSettings,
    searchStore: (search) => {
      storeQuery.set(search);
      selectSection("store");
    },
  };
  const translate = (message: string, values: unknown[] = []) => t(message, $language, values);
  const entries = $derived(paletteEntries({ sections, sectionLabels, games: $games.data, settings: settingsCategories($appInfo.data.platform), translate }, actions));
  const index = $derived(createPaletteIndex(entries));
  const results = $derived(indexedPaletteResults(index, query, translate, actions));
  const selected = $derived(results[Math.min(active, results.length - 1)]);

  $effect(() => {
    if (selected === undefined || !expanded) return;
    void tick().then(() => document.getElementById(`${listId}-${selected.id}`)?.scrollIntoView?.({ block: "nearest" }));
  });

  // The list grows out of the input as one surface and collapses back into it.
  async function show(): Promise<void> {
    if (expanded) return;
    animation?.cancel();
    animation = undefined;
    closing = false;
    if (open) return;
    open = true;
    await tick();
    if (popoverDuration > 0 && list) animation = list.animate([collapsed, { height: `${list.offsetHeight}px` }], { duration: popoverDuration, easing: popoverEasing });
  }

  function hide(): void {
    if (!open || closing) return;
    if (popoverDuration === 0 || !list) {
      open = false;
      return;
    }
    closing = true;
    animation = list.animate([{ height: `${list.offsetHeight}px` }, collapsed], { duration: popoverDuration * 0.75, easing: popoverEasing, fill: "forwards" });
    animation.onfinish = () => {
      open = false;
      closing = false;
    };
  }

  function choose(entry: PaletteEntry): void {
    // The store search entry reads the query, so it runs before the field is cleared.
    entry.run();
    query = "";
    active = 0;
    hide();
    input?.blur();
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key === "Escape" && expanded) {
      event.preventDefault();
      hide();
    } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      if (!expanded) void show();
      else if (results.length > 0) active = (active + (event.key === "ArrowDown" ? 1 : results.length - 1)) % results.length;
    } else if (event.key === "Enter" && expanded && selected !== undefined) {
      event.preventDefault();
      choose(selected);
    }
  }

  function hideOutside(event: Event): void {
    if (!root.contains(event.target as Node)) hide();
  }
</script>

<svelte:window onclick={hideOutside} onfocusin={hideOutside} />

<div bind:this={root} class="@container relative w-full min-w-0">
  <label for={id} class="sr-only">{t("Cerca giochi, pagine e impostazioni", $language)}</label>
  <div class="flex h-control-md items-center gap-2.5 px-3 text-legio-fg-subtle {expanded ? `rounded-t-card ${openSurface}` : 'legio-glass rounded-card'}">
    <span class="shrink-0"><Icon name="search" /></span>
    <input
      {id}
      bind:this={input}
      bind:value={query}
      type="text"
      role="combobox"
      aria-expanded={expanded}
      aria-autocomplete="list"
      aria-controls={listId}
      aria-activedescendant={expanded && selected !== undefined ? `${listId}-${selected.id}` : undefined}
      aria-keyshortcuts="Control+K"
      placeholder={t("Cerca ovunque", $language)}
      autocomplete="off"
      spellcheck="false"
      onfocus={() => void show()}
      onclick={() => void show()}
      oninput={() => { active = 0; void show(); }}
      onkeydown={handleKeydown}
      class="h-full min-w-0 flex-1 bg-transparent text-sm text-legio-fg placeholder:text-legio-fg-subtle"
    />
    {#if query === ""}<kbd class="hidden shrink-0 text-xs font-medium @min-[18rem]:inline">Ctrl K</kbd>{/if}
  </div>
  {#if open}
    <!-- Keeping focus in the input lets a click choose an entry without blurring it first. -->
    <div
      bind:this={list}
      id={listId}
      role="listbox"
      tabindex="-1"
      aria-label={t("Risultati", $language)}
      onpointerdown={(event) => event.preventDefault()}
      class="absolute inset-x-0 top-full z-50 flex max-h-80 flex-col gap-0.5 overflow-y-auto overscroll-contain rounded-b-card border-t border-legio-line-subtle p-1 {openSurface}"
    >
      {#each results as entry, index (entry.id)}
        <button
          id="{listId}-{entry.id}"
          type="button"
          role="option"
          tabindex="-1"
          aria-selected={index === Math.min(active, results.length - 1)}
          onpointermove={() => { active = index; }}
          onclick={() => choose(entry)}
          class="flex h-control-md w-full shrink-0 items-center gap-3 rounded-control px-3 text-left text-sm text-legio-fg aria-selected:bg-legio-fill-hover aria-selected:text-legio-fg"
        >
          <span class="shrink-0 text-legio-fg-muted"><Icon name={entry.icon} /></span>
          <span class="min-w-0 flex-1 truncate">{entry.label}</span>
          {#if entry.hint}<span class="shrink-0 text-xs text-legio-fg-subtle">{entry.hint}</span>{/if}
        </button>
      {:else}
        <p class="px-3 py-6 text-center text-sm text-legio-fg-subtle" role="status">{t("Nessun risultato", $language)}</p>
      {/each}
    </div>
  {/if}
</div>

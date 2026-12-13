<script lang="ts">
  import { t, language } from "../../i18n";
  import FilterMenu from "../../components/ui/FilterMenu.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import Toggle from "../../components/ui/Toggle.svelte";
  import type { Collection, PlayStatus } from "../../services/library-organization";
  import { playStatusOptions } from "./library-labels";
  import { hasActiveFilters, type LibraryFilters } from "./library-organize";

  let { filters, onChange, collections, collectionId, onCollectionChange }: {
    filters: LibraryFilters;
    onChange: (changes: Partial<LibraryFilters>) => void;
    collections: Collection[];
    collectionId: string | null;
    onCollectionChange: (id: string | null) => void;
  } = $props();

  const statuses: { value: PlayStatus | null; label: string }[] = $derived([{ value: null, label: t("Tutti gli stati", $language) }, ...playStatusOptions($language)]);
  const collectionOptions: { value: string | null; label: string }[] = $derived([
    { value: null, label: t("Tutte le raccolte", $language) },
    ...collections.map((collection) => ({ value: collection.id, label: collection.name })),
  ]);

  function moveRadio(event: KeyboardEvent): void {
    const target = event.currentTarget as HTMLButtonElement;
    const buttons = Array.from(target.closest('[role="radiogroup"]')
      ?.querySelectorAll<HTMLButtonElement>('button[role="radio"]') ?? []);
    const index = buttons.indexOf(target);
    if (index < 0) return;

    const direction = event.key === "ArrowRight" || event.key === "ArrowDown" ? 1
      : event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 0;
    const next = event.key === "Home" ? 0
      : event.key === "End" ? buttons.length - 1
      : direction ? (index + direction + buttons.length) % buttons.length : -1;
    if (next < 0) return;
    event.preventDefault();
    buttons[next].click();
    buttons[next].focus();
  }
</script>

{#snippet radioOption(label: string, selected: boolean, onSelect: () => void)}
  <button
    type="button"
    role="radio"
    aria-checked={selected}
    tabindex={selected ? 0 : -1}
    onkeydown={moveRadio}
    onclick={onSelect}
    class="flex w-full items-center justify-between gap-2 rounded-control px-2 py-1.5 text-start text-sm text-legio-fg hover:bg-legio-fill-hover focus-visible:-outline-offset-2 focus-visible:bg-legio-fill-hover"
  >
    <span class="min-w-0 break-words">{label}</span>
    {#if selected}<Icon name="check" class="shrink-0 text-legio-success" />{/if}
  </button>
{/snippet}

<FilterMenu active={hasActiveFilters(filters) || collectionId !== null}>
  <div class="px-1 py-1.5">
    <Toggle label={t("Solo preferiti", $language)} checked={filters.favoritesOnly} onChange={(favoritesOnly) => onChange({ favoritesOnly })} />
  </div>
  {#if collections.length > 0}
    <div role="radiogroup" aria-label={t("Raccolta", $language)} class="flex flex-col border-t border-legio-line-subtle pt-1">
      {#each collectionOptions as option (option.value ?? "all")}
        {@render radioOption(option.label, collectionId === option.value, () => onCollectionChange(option.value))}
      {/each}
    </div>
  {/if}
  <div role="radiogroup" aria-label={t("Stato", $language)} class="flex flex-col border-t border-legio-line-subtle pt-1">
    {#each statuses as status (status.value ?? "all")}
      {@render radioOption(status.label, filters.playStatus === status.value, () => onChange({ playStatus: status.value }))}
    {/each}
  </div>
</FilterMenu>

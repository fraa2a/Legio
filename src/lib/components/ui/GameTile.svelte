<script lang="ts">
  import type { ComponentProps, Snippet } from "svelte";
  import ArtworkTile from "./ArtworkTile.svelte";

  let { gameId, label, description, onOpen, disabled = false, children: content, actions, ...artwork }: ComponentProps<typeof ArtworkTile> & {
    gameId?: string;
    label: string;
    description?: string;
    onOpen: () => void;
    disabled?: boolean;
    actions?: Snippet;
  } = $props();
  const descriptionId = $props.id();
</script>

<ArtworkTile {...artwork}>
  {#snippet children(visible)}
    <button
      type="button"
      class="relative flex min-w-0 flex-1 flex-col text-start focus-visible:-outline-offset-2 focus-visible:outline-white focus-visible:inset-ring-4 focus-visible:inset-ring-black disabled:cursor-default disabled:bg-black/40"
      data-game-id={gameId}
      aria-label={label}
      aria-describedby={description ? descriptionId : undefined}
      {disabled}
      onclick={onOpen}
    >
      {@render content(visible)}
    </button>
    {#if description}<span id={descriptionId} hidden>{description}</span>{/if}
    {#if actions && !disabled}
      <div class="absolute end-2 bottom-2 flex items-center gap-1.5">
        {@render actions()}
      </div>
    {/if}
  {/snippet}
</ArtworkTile>

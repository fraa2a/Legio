<script lang="ts">
  import type { Snippet } from "svelte";

  let {
    label,
    description,
    children,
  }: {
    label: string;
    description?: string;
    children: Snippet;
  } = $props();
  const id = $props.id();
</script>

<div class="flex flex-wrap items-center justify-between gap-x-6 gap-y-2" role="group"
  aria-labelledby="{id}-label" aria-describedby={description ? id + "-description" : undefined}>
  <div class="min-w-0 flex-1 basis-52 [overflow-wrap:anywhere]">
    <p id="{id}-label" class="text-sm font-medium text-legio-fg">{label}</p>
    {#if description}
      <p id="{id}-description" class="mt-0.5 break-words text-xs text-legio-fg-muted">{description}</p>
    {/if}
  </div>
  <div class="min-w-0 max-w-full">{@render children()}</div>
</div>
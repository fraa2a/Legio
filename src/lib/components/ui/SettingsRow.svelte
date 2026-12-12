<script lang="ts">
  import type { Snippet } from "svelte";

  let {
    label,
    description,
    children,
  }: {
    label: string | Snippet;
    description?: string;
    children: Snippet;
  } = $props();
  const id = $props.id();
</script>

<div class="flex items-center justify-between gap-y-2 {typeof label === 'string' ? 'flex-wrap gap-x-6' : 'gap-x-2'}"
  role={typeof label === "string" ? "group" : undefined}
  aria-labelledby={typeof label === "string" ? id + "-label" : undefined} aria-describedby={description ? id + "-description" : undefined}>
  <div class="min-w-0 flex-1 [overflow-wrap:anywhere] {typeof label === 'string' ? 'basis-52' : ''}">
    {#if typeof label === "string"}
      <p id="{id}-label" class="text-sm font-medium text-legio-fg">{label}</p>
    {:else}
      {@render label()}
    {/if}
    {#if description}
      <p id="{id}-description" class="mt-1 text-xs leading-relaxed text-legio-fg-muted">{description}</p>
    {/if}
  </div>
  <div class="min-w-0 max-w-full">{@render children()}</div>
</div>
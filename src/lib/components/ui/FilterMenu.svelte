<script lang="ts">
  import type { Snippet } from "svelte";
  import { t, language } from "../../i18n";
  import { ExpandingSurface, openSurface } from "./expanding-surface.svelte.js";
  import Icon from "./Icon.svelte";
  import Tooltip from "./Tooltip.svelte";

  let { active, children }: { active: boolean; children: Snippet } = $props();

  const panelId = $props.id();

  let root: HTMLDivElement;
  let trigger: HTMLButtonElement;
  const surface = new ExpandingSurface({ root: () => root, trigger: () => trigger, collapsed: { height: "0px" } });
  let panelTop = $state(0);
  let panelLeft = $state(0);

  const expanded = $derived(surface.expanded);

  async function show(): Promise<void> {
    const panel = await surface.show({
      place: () => {
        const anchor = root.getBoundingClientRect();
        panelTop = anchor.bottom;
        panelLeft = anchor.left;
      },
    });
    const selected = panel?.querySelector<HTMLElement>('[aria-checked="true"]');
    selected?.focus({ preventScroll: true });
    selected?.scrollIntoView?.({ block: "nearest" });
  }
</script>

<svelte:window onclick={surface.closeOutside} onfocusin={surface.closeOutside} />

<!-- The funnel box and the panel form one surface: the box becomes the tab the panel hangs from. -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  bind:this={root}
  onkeydown={surface.closeOnEscape}
  class="relative flex h-control-md shrink-0 items-center p-1 {surface.open ? `rounded-t-card ${openSurface}` : 'legio-glass rounded-card'}"
>
  <Tooltip text={t("Filtri", $language)}><button
    bind:this={trigger}
    type="button"
    aria-label={active ? t("Filtri, attivi", $language) : t("Filtri", $language)}
    aria-haspopup="dialog"
    aria-expanded={expanded}
    aria-controls={panelId}
    onclick={() => expanded ? surface.close(true) : void show()}
    class="relative inline-flex size-control-sm items-center justify-center rounded-control text-legio-fg-muted transition-colors hover:bg-legio-fill-hover hover:text-legio-fg {expanded ? 'bg-legio-fill-hover text-legio-fg' : ''}"
  >
    <Icon name="funnel" />
    {#if active}
      <span aria-hidden="true" class="absolute top-1 right-1 size-1.5 rounded-full bg-legio-accent"></span>
    {/if}
  </button></Tooltip>
  {#if surface.open}
    <div
      bind:this={surface.panel}
      id={panelId}
      popover="manual"
      role="dialog"
      tabindex="-1"
      aria-label={t("Filtri", $language)}
      style:top="{panelTop}px"
      style:left="clamp(0.5rem, {panelLeft}px, calc(100vw - min(15rem, 100vw - 1rem) - 0.5rem))"
      style:right="auto"
      class="fixed m-0 w-60 max-w-[calc(100vw-1rem)] overflow-hidden rounded-b-card rounded-tr-card text-legio-fg focus:outline-none {openSurface}"
    >
      <div
        class="flex flex-col gap-1 overflow-y-auto overscroll-contain p-2"
        style:max-height="max(0px, calc(100dvh - {panelTop}px - 0.5rem))"
      >
        {@render children()}
      </div>
    </div>
  {/if}
</div>

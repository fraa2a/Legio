<script lang="ts">
  import { t, language } from "../../i18n";
  import Icon from "../../components/ui/Icon.svelte";
  import type { IconName } from "../../components/ui/Icon.svelte";
  import Tooltip from "../../components/ui/Tooltip.svelte";
  import { ExpandingSurface, openSurface } from "../../components/ui/expanding-surface.svelte.js";
  import { focusRovingItem, isRovingKey } from "../../components/ui/roving-focus";

  export interface ProfileAction {
    label: string;
    icon: IconName;
    disabled?: boolean;
    danger?: boolean;
    run: () => void;
  }

  // The last action is the destructive one and sits apart from the others.
  let { actions }: { actions: ProfileAction[] } = $props();

  const menuId = $props.id();
  const width = 240;

  let root: HTMLDivElement;
  let trigger: HTMLButtonElement;
  const surface = new ExpandingSurface({ root: () => root, trigger: () => trigger, collapsed: { height: "0px" } });
  let panelTop = $state(0);
  let panelRight = $state(0);

  const expanded = $derived(surface.expanded);

  async function show(): Promise<void> {
    const panel = await surface.show({
      place: () => {
        const anchor = root.getBoundingClientRect();
        panelTop = anchor.bottom;
        panelRight = window.innerWidth - anchor.right;
      },
    });
    panel?.querySelector<HTMLElement>('[role="menuitem"]:not(:disabled)')?.focus({ preventScroll: true });
  }

  function choose(action: ProfileAction): void {
    surface.close(true);
    action.run();
  }

  function moveFocus(event: KeyboardEvent): void {
    if (!isRovingKey(event.key) || surface.panel === undefined) return;
    event.preventDefault();
    focusRovingItem([...surface.panel.querySelectorAll<HTMLElement>('[role="menuitem"]:not(:disabled)')], event.key);
  }
</script>

<svelte:window onclick={surface.closeOutside} onfocusin={surface.closeOutside} />

<!-- The button box and the menu form one surface: the box becomes the tab the menu hangs from. -->
<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  bind:this={root}
  onkeydown={surface.closeOnEscape}
  class="relative flex h-control-md shrink-0 items-center p-1 {surface.open ? `rounded-t-card ${openSurface}` : 'legio-glass rounded-card'}"
>
  <Tooltip text={t("Azioni del profilo", $language)}><button
    bind:this={trigger}
    type="button"
    aria-label={t("Azioni del profilo", $language)}
    aria-haspopup="menu"
    aria-expanded={expanded}
    aria-controls={menuId}
    onclick={() => expanded ? surface.close(true) : void show()}
    class="inline-flex size-control-sm items-center justify-center rounded-control text-legio-fg-muted transition-colors hover:bg-legio-fill-hover hover:text-legio-fg {expanded ? 'bg-legio-fill-hover text-legio-fg' : ''}"
  >
    <Icon name="chevron-down" class="transition-transform motion-reduce:transition-none {expanded ? 'rotate-180' : ''}" />
  </button></Tooltip>
  {#if surface.open}
    <div
      bind:this={surface.panel}
      id={menuId}
      popover="manual"
      role="menu"
      tabindex="-1"
      aria-label={t("Azioni del profilo", $language)}
      onkeydown={moveFocus}
      style:top="{panelTop}px"
      style:right="max(0.5rem, {panelRight}px)"
      style:left="auto"
      style:width="{width}px"
      class="fixed m-0 max-w-[calc(100vw-1rem)] overflow-hidden rounded-b-card rounded-tl-card text-legio-fg focus:outline-none {openSurface}"
    >
      <div class="flex flex-col gap-0.5 overflow-y-auto overscroll-contain p-1" style:max-height="max(0px, calc(100dvh - {panelTop}px - 0.5rem))">
        {#each actions as action, index (action.label)}
          {#if index === actions.length - 1 && index > 0}
            <div class="my-1 border-t border-legio-line-subtle" role="separator"></div>
          {/if}
          <button
            type="button"
            role="menuitem"
            disabled={action.disabled}
            onclick={() => choose(action)}
            class="flex min-h-control-md w-full items-center gap-2.5 rounded-control px-3 py-2 text-start text-sm outline-none transition-colors hover:bg-legio-fill-hover focus-visible:bg-legio-fill-hover disabled:cursor-not-allowed disabled:opacity-50 {action.danger ? 'text-legio-error' : ''}"
          >
            <Icon name={action.icon} class="shrink-0 {action.danger ? '' : 'text-legio-fg-muted'}" />
            <span class="min-w-0 break-words">{action.label}</span>
          </button>
        {/each}
      </div>
    </div>
  {/if}
</div>

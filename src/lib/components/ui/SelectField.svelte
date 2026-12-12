<script lang="ts" generics="T extends string">
  import { tick } from "svelte";
  import { placePopover } from "../../utils/popover-placement";
  import { ExpandingSurface, openSurface } from "./expanding-surface.svelte.js";
  import { focusRovingItem, isRovingKey } from "./roving-focus";
  import Icon from "./Icon.svelte";

  let {
    id,
    label,
    labelHidden = false,
    value = $bindable(),
    options,
    disabled = false,
    borderless = false,
    variant = "default",
    onChange,
    class: className = "",
  }: {
    id: string;
    label: string;
    labelHidden?: boolean;
    value: T;
    options: { value: T; label: string }[];
    disabled?: boolean;
    borderless?: boolean;
    variant?: "default" | "hero" | "toolbar";
    onChange?: (value: T) => void;
    class?: string;
  } = $props();

  let root: HTMLDivElement;
  let trigger: HTMLButtonElement;
  const surface = new ExpandingSurface({
    root: () => root,
    trigger: () => trigger,
    collapsed: { height: "0px", paddingTop: "0px", paddingBottom: "0px" },
  });
  let above = $state(false);
  let optionsEdge = $state(0);
  let optionsLeft = $state(0);
  let optionsWidth = $state(0);
  let optionsMaxHeight = $state(256);
  const selectedLabel = $derived(options.find((option) => option.value === value)?.label ?? value);
  const open = $derived(surface.open);
  const expanded = $derived(surface.expanded);

  // The list continues the visible box: the hero container, otherwise the trigger.
  const large = $derived(variant !== "default");
  const boxShape = $derived(!open
    ? (large ? "rounded-card" : "rounded-control")
    : above ? (large ? "rounded-b-card" : "rounded-b-control") : (large ? "rounded-t-card" : "rounded-t-control"));
  const listShape = $derived(above ? (large ? "rounded-t-card" : "rounded-t-control") : (large ? "rounded-b-card" : "rounded-b-control"));
  const bordered = $derived(variant === "hero" || (variant === "default" && !borderless));
  // A bordered box already draws the seam; otherwise the list draws it.
  const listBorder = $derived(bordered ? (above ? "border-x border-t" : "border-x border-b") : (above ? "border-b" : "border-t"));

  // Closes at once when disabled or scrolled, where the list would no longer line up.
  $effect(() => {
    if (disabled) surface.dismiss();
  });

  $effect(() => {
    if (!open) return;
    const closeOnScroll = (event: Event) => {
      if (!(event.target instanceof Node && root.contains(event.target))) surface.dismiss();
    };
    window.addEventListener("scroll", closeOnScroll, true);
    return () => window.removeEventListener("scroll", closeOnScroll, true);
  });

  async function showOptions(): Promise<void> {
    if (disabled) return;
    let anchorRect: DOMRect;
    const listbox = await surface.show({
      place: async () => {
        anchorRect = (variant === "hero" ? root : trigger).getBoundingClientRect();
        optionsLeft = anchorRect.left;
        optionsWidth = anchorRect.width;
        optionsMaxHeight = 256;
        await tick();
      },
      settle: (panel) => {
        const placement = placePopover(anchorRect, panel.scrollHeight, window.innerHeight);
        above = placement.above;
        optionsEdge = above ? window.innerHeight - anchorRect.top : anchorRect.bottom;
        optionsMaxHeight = placement.maxHeight;
      },
    });
    if (listbox === null) return;
    const selected = listbox.querySelector<HTMLButtonElement>('[role="option"][aria-selected="true"]');
    const option = selected ?? listbox.querySelector<HTMLButtonElement>('[role="option"]');
    if (!option) return;
    option.focus({ preventScroll: true });
    const offset = option.getBoundingClientRect().top - listbox.getBoundingClientRect().top;
    if (offset < 0 || offset + option.offsetHeight > listbox.clientHeight) {
      listbox.scrollTop += offset - (listbox.clientHeight - option.offsetHeight) / 2;
    }
  }

  function choose(next: T): void {
    if (onChange) onChange(next);
    else value = next;
    surface.close(true);
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key === "Escape" && expanded) {
      event.preventDefault();
      surface.close(true);
      return;
    }
    if (!isRovingKey(event.key)) return;
    event.preventDefault();
    if (!open) {
      void showOptions();
      return;
    }
    focusRovingItem([...root.querySelectorAll<HTMLButtonElement>('[role="option"]')], event.key);
  }
</script>

<svelte:window onclick={surface.closeOutside} onfocusin={surface.closeOutside} />

<div bind:this={root} class="relative flex flex-col {variant === 'hero' ? `h-control-hero justify-center border border-legio-line-subtle ${boxShape} ${open ? openSurface : 'legio-glass'}` : 'gap-1.5'} {className}">
  <span id={`${id}-label`} class={labelHidden ? "sr-only" : variant === "hero" ? "px-3 pt-1 text-xs text-legio-fg-muted" : "text-sm font-medium text-legio-fg"}>{label}</span>
  <button
    bind:this={trigger}
    {id}
    type="button"
    {disabled}
    aria-labelledby={`${id}-label`}
    aria-haspopup="listbox"
    aria-expanded={expanded}
    aria-controls={`${id}-options`}
    onkeydown={handleKeydown}
    onclick={() => expanded ? surface.close(true) : void showOptions()}
    class="flex w-full items-center justify-between gap-3 px-3 text-start text-sm text-legio-fg transition-colors disabled:cursor-not-allowed disabled:opacity-50 {variant === 'hero'
      ? 'h-control-md rounded-control bg-transparent'
      : variant === 'toolbar'
        ? `h-control-md ${boxShape} ${open ? openSurface : 'legio-glass'}`
        : `h-control-md ${boxShape} ${borderless ? '' : 'border border-legio-line-control hover:border-legio-fg-muted'} ${open ? openSurface : 'legio-glass'}`}"
  >
    <span class="truncate">{selectedLabel}</span>
    <span class="shrink-0 text-legio-fg-muted transition-transform motion-reduce:transition-none {expanded ? 'rotate-180' : ''}"><Icon name="chevron-down" /></span>
  </button>
  {#if open}
    <div
      bind:this={surface.panel}
      id={`${id}-options`}
      popover="manual"
      role="listbox"
      tabindex="-1"
      aria-labelledby={`${id}-label`}
      onkeydown={handleKeydown}
      style:top={above ? "auto" : `${optionsEdge}px`}
      style:bottom={above ? `${optionsEdge}px` : "auto"}
      style:left="{optionsLeft}px"
      style:right="auto"
      style:width="{optionsWidth}px"
      style:max-height="{optionsMaxHeight}px"
      class="fixed z-50 m-0 overflow-auto overscroll-contain border-legio-line-subtle p-1 {listShape} {listBorder} {openSurface}"
    >
      {#each options as option (option.value)}
        <button
          type="button"
          role="option"
          aria-selected={option.value === value}
          tabindex={option.value === value ? 0 : -1}
          onclick={() => choose(option.value)}
          class="flex w-full items-center justify-between gap-2 rounded-control px-3 py-2 text-start text-sm text-legio-fg hover:bg-legio-fill-hover focus-visible:-outline-offset-2 focus-visible:bg-legio-fill-hover aria-selected:bg-legio-fill-hover aria-selected:text-legio-fg"
        >
          <span class="min-w-0 [overflow-wrap:anywhere]">{option.label}</span>
          {#if option.value === value}<Icon name="check" class="shrink-0 text-legio-success" />{/if}
        </button>
      {/each}
    </div>
  {/if}
</div>

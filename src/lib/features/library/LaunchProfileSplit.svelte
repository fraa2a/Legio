<script lang="ts">
  import { tick, type Snippet } from "svelte";
  import { slide } from "svelte/transition";
  import { t, language } from "../../i18n";
  import { popoverDuration, reducedMotion } from "../../utils/motion";
  import Icon from "../../components/ui/Icon.svelte";
  import { focusRovingItem, isRovingKey } from "../../components/ui/roving-focus";
  import type { ProfileMenuOption } from "./launch-profiles";

  let {
    label,
    options,
    selectedId,
    variant = "secondary",
    shape = "rect",
    size = "md",
    menuAbove = false,
    disabled = false,
    class: className = "",
    onPlay,
    trailing,
  }: {
    label: string;
    options: ProfileMenuOption[];
    selectedId: string | null;
    variant?: "primary" | "secondary";
    shape?: "rect" | "pill";
    size?: "md" | "hero";
    // Opens the menu over the control instead of under it, for controls at the bottom of a clipped area.
    menuAbove?: boolean;
    disabled?: boolean;
    class?: string;
    onPlay: (profileId: string | null) => void;
    // A segment after the chevron, such as the game update.
    trailing?: Snippet;
  } = $props();

  const menuId = $props.id();

  let root: HTMLDivElement;
  let trigger: HTMLButtonElement;
  let menu = $state<HTMLDivElement>();
  let open = $state(false);
  // Keeps the rounded box shape until the menu has finished collapsing.
  let collapsing = $state(false);

  const hero = $derived(size === "hero");
  const surface = $derived(open || collapsing);
  const iconSize = $derived(hero ? "xl" : "md");
  const selected = $derived(options.find((option) => option.id === selectedId) ?? options[0]);
  const rowHeight = $derived(hero ? "h-control-hero" : "h-control-md");
  const boxShape = $derived(surface ? (hero ? "rounded-card" : "rounded-control") : shape === "pill" ? "rounded-full" : hero ? "rounded-card" : "rounded-control");
  const colors = $derived(variant === "primary"
    ? "bg-legio-play text-white hover:bg-legio-play-hover disabled:hover:bg-legio-play"
    : "bg-legio-fill-hover text-legio-fg hover:bg-legio-fill-active disabled:hover:bg-legio-fill-hover");

  $effect(() => {
    if (disabled) open = false;
  });

  async function expand(): Promise<void> {
    if (disabled) return;
    open = true;
    collapsing = false;
    await tick();
    menu?.querySelector<HTMLElement>('[aria-checked="true"]')?.focus();
  }

  function close(restoreFocus: boolean): void {
    if (!open) return;
    open = false;
    collapsing = !reducedMotion;
    if (restoreFocus) trigger.focus();
  }

  function choose(id: string | null): void {
    close(true);
    onPlay(id);
  }

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key === "Escape" && open) {
      event.preventDefault();
      close(true);
      return;
    }
    if (!isRovingKey(event.key)) return;
    event.preventDefault();
    if (!open) {
      void expand();
      return;
    }
    focusRovingItem([...(menu?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]') ?? [])], event.key);
  }
</script>

<svelte:window
  onfocusin={(event) => { if (open && !root.contains(event.target as Node)) close(false); }}
  onpointerdown={(event) => { if (open && !root.contains(event.target as Node)) close(false); }}
/>

<div bind:this={root} class="relative flex w-full min-w-0 shrink-0 flex-col {menuAbove ? 'justify-end' : 'justify-start'} {rowHeight}">
  <!-- No overflow clipping here: it would cut the focus outline of the segments. -->
  <div class="relative z-20 flex shrink-0 {menuAbove ? 'flex-col-reverse' : 'flex-col'} {boxShape} {surface ? 'legio-popover shadow-xl shadow-black/30 light:shadow-zinc-900/15' : ''}">
    <div class="flex shrink-0 rounded-[inherit] [&>:first-child]:rounded-s-[inherit] [&>:last-child]:rounded-e-[inherit] {surface ? (menuAbove ? 'rounded-t-none' : 'rounded-b-none') : ''} {rowHeight}">
      <button
        type="button"
        {disabled}
        title={t("Avvia con il profilo: {0}", $language, [selected.name])}
        onclick={() => onPlay(selectedId)}
        class="relative inline-flex min-w-0 flex-1 items-center justify-center gap-2 transition-colors focus-visible:z-10 disabled:cursor-not-allowed disabled:opacity-50 {hero ? `${trailing ? 'px-2' : 'px-4'} text-xl font-bold` : 'px-4 text-sm font-medium'} {colors} {className}"
      >
        <Icon name="play" size={iconSize} />
        {label}
      </button>
      <button
        bind:this={trigger}
        type="button"
        {disabled}
        aria-label={t("Scegli il profilo di avvio: {0}", $language, [selected.name])}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={open ? menuId : undefined}
        onkeydown={handleKeydown}
        onclick={() => (open ? close(true) : void expand())}
        class="relative flex shrink-0 items-center justify-center border-l focus-visible:z-10 {variant === 'primary' ? 'border-white/25' : 'border-legio-line-subtle'} transition-colors disabled:cursor-not-allowed disabled:opacity-50 {hero ? 'w-control-lg' : 'w-control-md'} {colors}"
      >
        <span class="transition-transform motion-reduce:transition-none {open ? (menuAbove ? '' : 'rotate-180') : (menuAbove ? 'rotate-180' : '')}"><Icon name="chevron-down" size={iconSize} /></span>
      </button>
      {@render trailing?.()}
    </div>
    {#if open}
      <div
        bind:this={menu}
        id={menuId}
        role="menu"
        tabindex="-1"
        aria-label={t("Profili di avvio", $language)}
        transition:slide={{ duration: popoverDuration }}
        onoutroend={() => (collapsing = false)}
        onkeydown={handleKeydown}
        class="flex flex-col gap-0.5 p-1 text-legio-fg {menuAbove ? 'border-t-0 border-b' : 'border-t'} border-legio-line-subtle"
      >
        {#each options as option (option.id ?? "base")}
          <button
            type="button"
            role="menuitemradio"
            aria-checked={option.id === selectedId}
            tabindex={option.id === selectedId ? 0 : -1}
            onclick={() => choose(option.id)}
            class="flex min-h-control-md w-full items-center justify-between gap-2 rounded-control px-3 py-2 text-start text-sm outline-none hover:bg-legio-fill-hover focus-visible:bg-legio-fill-hover aria-checked:bg-legio-fill-hover"
          >
            <span class="min-w-0 break-words">{option.name}</span>
            {#if option.id === selectedId}<Icon name="check" class="shrink-0 text-legio-success" />{/if}
          </button>
        {/each}
      </div>
    {/if}
  </div>
</div>

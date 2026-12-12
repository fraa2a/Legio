<script lang="ts">
  import { onDestroy, type Snippet } from "svelte";
  import { popoverDuration, reducedMotion } from "../../utils/motion";

  let {
    open = false,
    title,
    size = "default",
    flush = false,
    dismissible = true,
    onClose,
    actions,
    children,
  }: {
    open?: boolean;
    title: string;
    size?: "default" | "wide" | "large";
    flush?: boolean;
    dismissible?: boolean;
    onClose: () => void;
    actions?: Snippet<[close: () => void]>;
    children: Snippet<[close: () => void]>;
  } = $props();

  const titleId = $props.id();

  let dialog: HTMLDialogElement | undefined = $state();

  const widthClass = $derived(size === "large" ? "w-[72rem]" : size === "wide" ? "w-[52rem]" : "w-[26rem]");
  let openFrame = 0;
  let closeTimer: ReturnType<typeof setTimeout> | undefined;
  let notifyOnClose = false;

  $effect(() => {
    if (!dialog) return;
    cancelAnimationFrame(openFrame);
    if (open) {
      const wasClosing = closeTimer !== undefined;
      if (closeTimer !== undefined) {
        clearTimeout(closeTimer);
        closeTimer = undefined;
      }
      if (dialog.open) {
        if (wasClosing) dialog.dataset.visible = "true";
        return;
      }
      dialog.dataset.visible = "false";
      dialog.style.removeProperty("visibility");
      dialog.showModal();
      dialog.focus({ preventScroll: true });
      openFrame = requestAnimationFrame(() => {
        openFrame = requestAnimationFrame(() => {
          if (!open || !dialog?.open) return;
          dialog.dataset.visible = "true";
        });
      });
    } else if (dialog.open) close(false);
    return () => cancelAnimationFrame(openFrame);
  });

  function close(notifyParent = true): void {
    if (notifyParent && !dismissible) return;
    if (!dialog?.open || closeTimer !== undefined) return;
    cancelAnimationFrame(openFrame);
    dialog.dataset.visible = "false";
    notifyOnClose = notifyParent;
    if (reducedMotion) {
      finishClose();
      return;
    }
    closeTimer = setTimeout(finishClose, popoverDuration + 50);
  }

  function finishClose(): void {
    if (closeTimer !== undefined) clearTimeout(closeTimer);
    closeTimer = undefined;
    if (!dialog?.open) return;
    dialog.style.visibility = "hidden";
    dialog.close();
    if (notifyOnClose) onClose();
  }

  onDestroy(() => {
    cancelAnimationFrame(openFrame);
    if (closeTimer !== undefined) clearTimeout(closeTimer);
    if (dialog?.open) dialog.close();
  });

  function handleKeydown(event: KeyboardEvent): void {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    event.preventDefault();
    close();
  }
</script>

<dialog
  bind:this={dialog}
  aria-labelledby={titleId}
  tabindex="-1"
  data-visible="false"
  class="legio-dialog m-auto {widthClass} max-w-[calc(100vw-2rem)] rounded-panel bg-zinc-900 text-legio-fg shadow-2xl shadow-black/40 backdrop:bg-black/70 light:bg-zinc-50 {flush
    ? size === 'large' ? 'h-[min(48rem,calc(100dvh-3rem))] overflow-hidden' : 'h-[min(40rem,calc(100dvh-3rem))] overflow-hidden'
    : 'max-h-[calc(100dvh-3rem)] overflow-y-auto overscroll-contain'}"
  oncancel={(event) => {
    event.preventDefault();
    close();
  }}
  onkeydown={handleKeydown}
  ontransitionend={(event) => {
    if (closeTimer !== undefined && event.target === dialog?.querySelector(".legio-dialog-content") && event.propertyName === "opacity") {
      finishClose();
    }
  }}
  onclick={(event) => {
    if (event.target === dialog) close();
  }}
>
  <div class="legio-dialog-surface" aria-hidden="true"></div>
  <div
    class={flush ? 'legio-dialog-content @container/dialog relative z-10 flex h-full min-h-0 flex-col' : 'legio-dialog-content relative z-10 flex flex-col gap-rhythm-row p-inset-wide'}
  >
    <div
      class="flex items-center justify-between gap-rhythm-row {flush
        ? 'shrink-0 border-b border-legio-line px-inset-wide py-inset-compact'
        : ''}"
    >
      <h2 id={titleId} class="min-w-0 text-lg font-semibold [overflow-wrap:anywhere]">{title}</h2>
      {#if actions}
        <div class="shrink-0">{@render actions(() => close())}</div>
      {/if}
    </div>
    {@render children(() => close())}
  </div>
</dialog>

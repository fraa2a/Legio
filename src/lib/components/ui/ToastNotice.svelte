<script lang="ts">
  import { onMount } from "svelte";
  import { get } from "svelte/store";
  import { notifications } from "../../stores/notifications";
  import { toast, dismissToast } from "../../stores/toast";
  import { fly } from "svelte/transition";
  import { popoverDuration } from "../../utils/motion";
  import { t, language } from "../../i18n";
  import Button from "./Button.svelte";
  import Icon from "./Icon.svelte";
  import IconButton from "./IconButton.svelte";
  import Disclosure from "./Disclosure.svelte";
  import CopyButton from "./CopyButton.svelte";
  import { failureReport, technicalDetail } from "../../utils/error-message";
  import { noticeTones as tones } from "./notice-tones";

  let notice: HTMLDivElement | undefined = $state();
  let hideTimer: ReturnType<typeof setTimeout> | undefined;
  let home: ParentNode | null = null;
  let sibling: ChildNode | null = null;

  let dialogs: HTMLDialogElement[] = [];
  let active = $state(false);

  function supportsPopover(element: HTMLElement): boolean {
    return typeof element.showPopover === "function" && globalThis.CSS?.supports("selector(:popover-open)") === true;
  }

  function placeNotice(): void {
    if (!notice) return;
    if (home === null) { home = notice.parentNode; sibling = notice.nextSibling; }
    const target = dialogs.filter((dialog) => dialog.isConnected && dialog.matches(":modal")).at(-1) ?? home;
    if (target && notice.parentNode !== target) {
      if (supportsPopover(notice) && notice.matches(":popover-open")) notice.hidePopover();
      target.insertBefore(notice, target === home && sibling?.parentNode === home ? sibling : null);
    }
  }

  function showNotice(element: HTMLElement): void {
    if (!element.isConnected) return;
    if (!supportsPopover(element)) element.removeAttribute("popover");
    else if (!element.matches(":popover-open")) element.showPopover();
    active = true;
  }

  function hasDialogNode(nodes: NodeList): boolean {
    for (const node of nodes) {
      if (!(node instanceof Element)) continue;
      if (node.tagName === "DIALOG" || node.querySelector("dialog") !== null) return true;
    }
    return false;
  }

  function affectsDialog(records: MutationRecord[]): boolean {
    return records.some((record) => {
      if (record.type === "attributes") return record.target instanceof HTMLDialogElement;
      return hasDialogNode(record.addedNodes) || hasDialogNode(record.removedNodes);
    });
  }

  $effect(() => {
    if (!notice) return;
    if (hideTimer !== undefined) clearTimeout(hideTimer);

    const current = $toast;
    placeNotice();
    if (current.length > 0) showNotice(notice);
    else {
      const element = notice;
      hideTimer = setTimeout(() => {
        if (supportsPopover(element) && element.matches(":popover-open")) element.hidePopover();
        active = false;
      }, popoverDuration);
    }
  });

  onMount(() => {
    dialogs = Array.from(document.querySelectorAll<HTMLDialogElement>("dialog:modal"));
    placeNotice();
    if (get(toast).length > 0 && notice) showNotice(notice);
    const observer = new MutationObserver((records) => {
      if (!affectsDialog(records)) return;
      const open = Array.from(document.querySelectorAll<HTMLDialogElement>("dialog:modal"));
      dialogs = dialogs.filter((dialog) => open.includes(dialog));
      // The top layer follows opening order, which can differ from document order.
      for (const { target, type, oldValue } of records) {
        if (type !== "attributes" || oldValue !== null || !(target instanceof HTMLDialogElement) || !open.includes(target)) continue;
        dialogs = [...dialogs.filter((dialog) => dialog !== target), target];
      }
      dialogs.push(...open.filter((dialog) => !dialogs.includes(dialog)));
      placeNotice();
      if (get(toast).length > 0 && notice) showNotice(notice);
    });
    observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open"], attributeOldValue: true });
    return () => {
      observer.disconnect();
      if (hideTimer !== undefined) clearTimeout(hideTimer);
      if (notice && home) home.insertBefore(notice, sibling?.parentNode === home ? sibling : null);
    };
  });
</script>

<div
  bind:this={notice}
  popover="manual"
  data-active={active}
  class="legio-toast flex flex-col gap-3 border-0 bg-transparent p-0"
  aria-live="polite"
>
  {#each $toast as notification (notification.id)}
    {@const tone = tones[notification.tone]}
    {@const technical = technicalDetail(notification.message, notification.detail)}
    <div
      transition:fly={{ y: 16, duration: popoverDuration }}
      role={notification.tone === "error" ? "alert" : "status"}
      class="legio-popover pointer-events-auto shrink-0 flex flex-wrap items-start gap-3 rounded-card p-inset-compact text-sm text-legio-fg shadow-xl shadow-black/30 inset-ring light:shadow-zinc-900/15 {tone.line}"
    >
      <span class="mt-0.5 shrink-0 {tone.text}"><Icon name={tone.icon} /></span>
      <div class="min-w-0 flex-1 basis-40 select-text [overflow-wrap:anywhere]" data-selectable>
        <p>{notification.message}</p>
        {#if technical !== null}
          <Disclosure label={t("Dettagli tecnici", $language)}>
            <pre class="mt-1 whitespace-pre-wrap [overflow-wrap:anywhere] font-mono text-xs text-legio-fg-muted">{technical}</pre>
          </Disclosure>
        {/if}
      </div>
      <div class="ms-auto flex min-w-0 flex-wrap items-start justify-end gap-2">
        {#if technical !== null || notification.tone === "error"}<CopyButton text={failureReport(notification.message, notification.detail)} size="inline-sm" label={t("Copia l'errore", $language)} />{/if}
        {#if notification.onRetry && $notifications.some((entry) => entry.id === notification.entryId && entry.retry !== null)}<Button label={notification.retryLabel ?? t("Riprova", $language)} variant="link" class="min-w-0 whitespace-normal [overflow-wrap:anywhere]" onClick={notification.onRetry} />{/if}
        <IconButton size="inline-sm" variant="plain" label={t("Chiudi notifica", $language)} onClick={() => dismissToast(notification.id)}><Icon name="close" /></IconButton>
      </div>
    </div>
  {/each}
</div>

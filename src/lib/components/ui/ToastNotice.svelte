<script lang="ts">
  import { onMount } from "svelte";
  import { get } from "svelte/store";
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

  function placeNotice(): void {
    if (!notice) return;
    if (home === null) { home = notice.parentNode; sibling = notice.nextSibling; }
    const dialogs = document.querySelectorAll<HTMLDialogElement>("dialog:modal");
    const target = dialogs.item(dialogs.length - 1) ?? home;
    if (target && notice.parentNode !== target) {
      if (notice.matches(":popover-open")) notice.hidePopover();
      target.appendChild(notice);
    }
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
    if (current.length > 0) {
      // Re-showing an open popover would hide it first and cut the entrance of the new notice.
      if (!notice.matches(":popover-open")) notice.showPopover();
    } else if (notice.matches(":popover-open")) {
      hideTimer = setTimeout(() => notice?.hidePopover(), popoverDuration);
    }
  });

  onMount(() => {
    const observer = new MutationObserver((records) => {
      if (!affectsDialog(records)) return;
      placeNotice();
      if (get(toast).length > 0 && notice && !notice.matches(":popover-open")) notice.showPopover();
    });
    observer.observe(document.body, { subtree: true, childList: true, attributes: true, attributeFilter: ["open"] });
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
  class="legio-toast flex max-w-md flex-col gap-3 overflow-visible border-0 bg-transparent p-0"
  aria-live="polite"
>
  {#each $toast as notification (notification.id)}
    {@const tone = tones[notification.tone]}
    {@const technical = technicalDetail(notification.message, notification.detail)}
    <div
      transition:fly={{ y: 16, duration: popoverDuration }}
      role={notification.tone === "error" ? "alert" : "status"}
      class="legio-popover pointer-events-auto flex items-start gap-3 rounded-card p-inset-compact text-sm text-legio-fg shadow-xl shadow-black/30 inset-ring light:shadow-zinc-900/15 {tone.line}"
    >
      <span class="mt-0.5 shrink-0 {tone.text}"><Icon name={tone.icon} /></span>
      <div class="min-w-0 flex-1 select-text break-words" data-selectable>
        <p>{notification.message}</p>
        {#if technical !== null}
          <Disclosure label={t("Dettagli tecnici", $language)}>
            <pre class="mt-1 whitespace-pre-wrap break-words font-mono text-xs text-legio-fg-muted">{technical}</pre>
          </Disclosure>
        {/if}
      </div>
      {#if technical !== null}<CopyButton text={failureReport(notification.message, notification.detail)} size="inline-sm" label={t("Copia l'errore", $language)} />{/if}
      {#if notification.onRetry}<Button label={notification.retryLabel ?? t("Riprova", $language)} variant="link" class="shrink-0" onClick={() => { dismissToast(notification.id); notification.onRetry?.(); }} />{/if}
      <IconButton size="inline-sm" variant="plain" label={t("Chiudi notifica", $language)} onClick={() => dismissToast(notification.id)}><Icon name="close" /></IconButton>
    </div>
  {/each}
</div>

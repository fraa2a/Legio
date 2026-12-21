<script lang="ts">
  import { t, language } from "../../i18n";
  import Button from "../../components/ui/Button.svelte";
  import CopyButton from "../../components/ui/CopyButton.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";

  let { title, detail, copyLabel, onClose }: { title: string; detail: string; copyLabel: string; onClose: () => void } = $props();
</script>

<Dialog open {title} {onClose}>
  {#snippet children(close)}
    <pre class="whitespace-pre-wrap select-text [overflow-wrap:anywhere] text-sm" data-selectable>{detail}</pre>
    <div class="flex justify-end gap-2">
      <CopyButton text={detail} label={copyLabel} />
      <Button label={t("Chiudi", $language)} variant="secondary" onClick={close} />
    </div>
  {/snippet}
</Dialog>

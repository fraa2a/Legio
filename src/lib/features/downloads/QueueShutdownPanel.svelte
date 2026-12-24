<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { t, language } from "../../i18n";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import Toggle from "../../components/ui/Toggle.svelte";
  import Tooltip from "../../components/ui/Tooltip.svelte";
  import { enableQueueShutdown, queueShutdown, queueShutdownCountdown } from "../../stores/queue-shutdown";
  import { toMessage } from "../../utils/errors";

  let { hasPendingWork }: { hasPendingWork: boolean } = $props();

  let confirming = $state(false);
  let requested = $state<boolean | null>(null);

  const phase = $derived($queueShutdown.phase);
  const pending = $derived(requested !== null);
  // The switch shows the requested value while a change is pending or awaiting confirmation, then follows the store.
  const checked = $derived(confirming || (requested ?? phase !== "off"));

  async function apply(value: boolean): Promise<void> {
    if (pending) return;
    requested = value;
    try {
      await enableQueueShutdown(value);
      confirming = false;
    } catch (error) {
      showToast(t("Impossibile modificare lo spegnimento automatico.", $language), "error", { detail: toMessage(error) });
    } finally {
      requested = null;
    }
  }
</script>

<Panel title={t("Spegnimento automatico", $language)}>
  <div class="flex flex-col gap-3">
    {#snippet toggle()}
      <Toggle
        label={t("Spegnimento automatico", $language)}
        labelHidden
        {checked}
        disabled={(phase === "off" && !hasPendingWork) || pending}
        onChange={(value) => { if (value) { confirming = true; } else void apply(false); }}
      />
    {/snippet}
    {#if phase === "off" && !hasPendingWork}
      <Tooltip text={t("Disponibile quando ci sono download in coda.", $language)}>{@render toggle()}</Tooltip>
    {:else}
      {@render toggle()}
    {/if}

    <!-- All messages share one cell: the tallest reserves the space, so a change of phase moves nothing. -->
    <div class="grid text-sm text-legio-fg">
      <p class="col-start-1 row-start-1 text-legio-fg-muted {phase === "off" ? "" : "invisible"}">{t("Spegne il computer quando la coda è completata.", $language)}</p>
      <p class="col-start-1 row-start-1 {phase === "waiting" ? "" : "invisible"}" role="status">{t("Il computer si spegnerà 30 secondi dopo il completamento di tutta la coda.", $language)}</p>
      <p class="col-start-1 row-start-1 {phase === "countdown" ? "" : "invisible"}">{t("Il computer si spegnerà tra {0} secondi.", $language, [$queueShutdownCountdown ?? 0])}</p>
    </div>
  </div>
</Panel>

<ConfirmDialog
  open={confirming}
  title={t("Spegnere il computer a fine coda?", $language)}
  message={t("Dopo che tutti i download sono stati estratti e installati, il computer si spegnerà dopo 30 secondi. Salva il lavoro aperto in altre applicazioni. Potrai annullare in qualsiasi momento. Se un download fallisce, resta in coda e si passa al successivo. L'impostazione vale solo fino alla chiusura di Legio.", $language)}
  cancelLabel={t("Indietro", $language)}
  confirmLabel={t("Attiva", $language)}
  {pending}
  onConfirm={() => void apply(true)}
  onClose={() => { confirming = false; }}
/>

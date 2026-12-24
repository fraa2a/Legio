<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { t, language } from "../../i18n";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import { cancelJob } from "../../stores/downloads";
  import { toMessage } from "../../utils/errors";

  let {
    open,
    jobId,
    gameName,
    onClose,
  }: {
    open: boolean;
    jobId: string;
    gameName: string;
    onClose: () => void;
  } = $props();

  let pending = $state(false);

  async function confirm(): Promise<void> {
    if (pending) return;
    pending = true;
    try {
      await cancelJob(jobId);
      showToast(t("Download di {0} annullato.", $language, [gameName]), "success");
      onClose();
    } catch (error) {
      showToast(t("Impossibile annullare il download di {0}.", $language, [gameName]), "error", { detail: toMessage(error) });
    } finally {
      pending = false;
    }
  }
</script>

<ConfirmDialog
  {open}
  title={t("Annulla download", $language)}
  message={t("Annullare il download di {0}?", $language, [gameName])}
  cancelLabel={t("Continua il download", $language)}
  confirmLabel={t("Annulla download", $language)}
  tone="danger"
  {pending}
  onConfirm={() => void confirm()}
  {onClose}
/>

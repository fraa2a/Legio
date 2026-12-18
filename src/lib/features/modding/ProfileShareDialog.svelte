<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { t, language } from "../../i18n";
  import { pickModProfileExportPath } from "../../services/dialog";
  import { exportModProfileFile, shareModProfileCode } from "../../services/mod-profile-exchange";
  import type { ModProfile } from "../../services/modding";
  import { copyToClipboard } from "../../services/clipboard";
  import { showToast } from "../../stores/toast";
  import { toMessage } from "../../utils/errors";
  import Button from "../../components/ui/Button.svelte";
  import Callout from "../../components/ui/Callout.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import Spinner from "../../components/ui/Spinner.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import { exportFileName, fileNameOf } from "./mod-profile-exchange-model";

  let { open, gameId, profile, onClose }: {
    open: boolean;
    gameId: string;
    profile: ModProfile;
    onClose: () => void;
  } = $props();

  const copiedDuration = 2000;

  let exporting = $state(false);
  let generating = $state(false);
  let code = $state<string | null>(null);
  let copied = $state(false);
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;

  const busy = $derived(exporting || generating);

  $effect(() => {
    if (open) untrack(reset);
  });

  onDestroy(() => clearTimeout(copiedTimer));

  function reset(): void {
    clearTimeout(copiedTimer);
    exporting = false;
    generating = false;
    code = null;
    copied = false;
  }

  async function exportFile(): Promise<void> {
    if (busy) return;
    exporting = true;
    try {
      const destination = await pickModProfileExportPath(exportFileName(profile.name));
      if (destination === null) return;
      await exportModProfileFile(gameId, profile.id, destination);
      showToast(t("Profilo esportato in {0}", $language, [fileNameOf(destination)]), "success");
    } catch (reason) {
      showToast(toMessage(reason), "error", { persistent: true });
    } finally {
      exporting = false;
    }
  }

  async function generateCode(): Promise<void> {
    if (busy) return;
    code = null;
    copied = false;
    generating = true;
    try {
      code = await shareModProfileCode(gameId, profile.id);
      showToast(t("Codice di condivisione generato.", $language), "success");
    } catch (reason) {
      showToast(toMessage(reason), "error", { persistent: true });
    } finally {
      generating = false;
    }
  }

  async function copyCode(): Promise<void> {
    if (code === null) return;
    try {
      await copyToClipboard(code);
      showToast(t("Codice copiato.", $language), "success");
      copied = true;
      clearTimeout(copiedTimer);
      copiedTimer = setTimeout(() => (copied = false), copiedDuration);
    } catch (reason) {
      showToast(t("Impossibile copiare negli appunti. Seleziona il codice e copialo a mano.", $language), "error", { detail: toMessage(reason) });
    }
  }
</script>

<Dialog {open} title={t("Condividi profilo", $language)} dismissible={!busy} {onClose}>
  {#snippet children(close)}
    <p class="text-sm text-legio-fg">
      {t("Profilo \"{0}\". Altri giocatori possono importarlo da un file o da un codice.", $language, [profile.name])}
    </p>
    <Callout variant="inline" message={t("Le mod locali non sono incluse: chi importa il profilo riceve solo le mod di Thunderstore e i file di configurazione.", $language)} />

    <section class="flex flex-col gap-3 rounded-control bg-legio-fill p-3" aria-label={t("Esporta in un file", $language)}>
      <div>
        <h3 class="text-sm font-semibold text-legio-fg">{t("Esporta in un file", $language)}</h3>
        <p class="mt-0.5 text-xs text-legio-fg-muted">{t("Crea un file .r2z compatibile con r2modman.", $language)}</p>
      </div>
      <div>
        <Button label={exporting ? t("Esportazione...", $language) : t("Esporta file...", $language)} variant="secondary" disabled={busy} onClick={() => void exportFile()}>
          {#if exporting}<Spinner size="sm" />{/if}
        </Button>
      </div>
    </section>

    <section class="flex flex-col gap-3 rounded-control bg-legio-fill p-3" aria-label={t("Codice di condivisione", $language)}>
      <div>
        <h3 class="text-sm font-semibold text-legio-fg">{t("Codice di condivisione", $language)}</h3>
        <p class="mt-0.5 text-xs text-legio-fg-muted">{t("Carica il profilo su Thunderstore e genera un codice da incollare. Il codice scade dopo un po' di tempo.", $language)}</p>
      </div>
      <Callout tone="warning" variant="inline" message={t("Il profilo e tutti i suoi file di configurazione vengono caricati su Thunderstore in modo pubblico: chiunque abbia il codice può scaricarli. Non condividere configurazioni con dati personali.", $language)} />
      {#if code !== null}
        <div class="flex items-center gap-2">
          <div class="min-w-0 flex-1">
            <TextField id="mod-profile-share-code" label={t("Codice di condivisione", $language)} labelHidden readonly monospace value={code} />
          </div>
          <Button label={copied ? t("Copiato", $language) : t("Copia", $language)} variant="secondary" onClick={() => void copyCode()}>
            {#if copied}<Icon name="check" class="text-legio-success" />{/if}
          </Button>
        </div>
      {/if}
      <div>
        <Button label={generating ? t("Generazione...", $language) : code === null ? t("Genera codice", $language) : t("Genera un nuovo codice", $language)} variant="secondary" disabled={busy} onClick={() => void generateCode()}>
          {#if generating}<Spinner size="sm" />{/if}
        </Button>
      </div>
    </section>

    <div class="flex justify-end"><Button label={t("Chiudi", $language)} disabled={busy} onClick={close} /></div>
  {/snippet}
</Dialog>

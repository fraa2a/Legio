<script lang="ts" module>
  let notifiedLowSpace = false;
</script>

<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { t, language } from "../../i18n";
  import type { LoadStatus } from "../../stores/resource";
  import type { SpaceForecast } from "../../services/downloads";
  import Button from "../../components/ui/Button.svelte";
  import CopyButton from "../../components/ui/CopyButton.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import ProgressBar from "../../components/ui/ProgressBar.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import Spinner from "../../components/ui/Spinner.svelte";
  import { formatBytes } from "../../utils/format";

  let {
    folder,
    status,
    downloadBytes,
    spaceForecast = null,
    speedBps,
    bandwidthLimit,
    onRetry,
    onOpenFolder,
  }: {
    folder: { directory: string; freeBytes: number; totalBytes: number } | null;
    status: LoadStatus;
    downloadBytes: number;
    spaceForecast?: SpaceForecast | null;
    speedBps: number;
    bandwidthLimit: number;
    onRetry: () => void;
    onOpenFolder: () => void;
  } = $props();

  const usedPercent = $derived.by(() => {
    if (folder === null || folder.totalBytes <= 0) return 0;
    return Math.min(100, ((folder.totalBytes - folder.freeBytes) / folder.totalBytes) * 100);
  });
  const shortVolume = $derived(
    spaceForecast?.volumes.find((volume) => volume.freeBytes !== null && volume.reservedBytes > volume.freeBytes) ?? null,
  );
  const insufficient = $derived(
    spaceForecast !== null
      ? spaceForecast.verdict === "insufficient" || shortVolume !== null
      : (folder !== null && downloadBytes > folder.freeBytes),
  );
  $effect(() => {
    if (folder === null && spaceForecast === null) return;
    if (insufficient && !notifiedLowSpace) {
      const needed = shortVolume?.reservedBytes ?? downloadBytes;
      const available = shortVolume?.freeBytes ?? folder?.freeBytes ?? 0;
      showToast(t("La coda richiede più spazio di quello disponibile.", $language), "warning", {
        detail: t("{0} richiesti, {1} disponibili.", $language, [formatBytes(needed, $language), formatBytes(available, $language)]),
      });
    }
    notifiedLowSpace = insufficient;
  });
</script>

<Panel title={t("Sistema", $language)}>
  <div class="flex flex-col gap-4">
    {#if status === "idle" || status === "loading"}
      <div class="flex items-center gap-2.5 text-sm text-legio-fg-muted" role="status">
        <Spinner size="sm" />{t("Lettura dello spazio su disco...", $language)}</div>
    {:else if status === "error" && folder === null}
      <StateBlock status="error" errorMessage={t("Impossibile leggere lo spazio su disco.", $language)} {onRetry} />
    {/if}

    {#if folder !== null}
      <div class="flex flex-col gap-1.5">
        <p class="text-xs text-legio-fg-muted">{t("Spazio disponibile", $language)}</p>
        <p class="text-sm font-medium tabular-nums text-legio-fg">
          {formatBytes(folder.freeBytes, $language)}
          <span class="font-normal text-legio-fg-subtle">{t("su {0}", $language, [formatBytes(folder.totalBytes, $language)])}</span>
        </p>
        <ProgressBar
          value={usedPercent}
          tone={insufficient ? "danger" : "accent"}
          label={t("Spazio occupato sul disco di installazione", $language)}
          class="h-1.5"
        />
      </div>
    {/if}

    <div class="flex flex-col gap-1.5">
      <p class="text-xs text-legio-fg-muted">{t("Dimensione download", $language)}</p>
      <p
        class="text-sm font-medium tabular-nums {insufficient ? 'text-legio-error' : 'text-legio-fg'}"
      >
        {formatBytes(downloadBytes, $language)}
      </p>
    </div>

    <p class="text-xs text-legio-fg-subtle">{t("Lo spazio di installazione è ancora sconosciuto e include estrazione e file temporanei.", $language)}</p>
    {#if folder !== null}
      <div class="flex flex-col gap-1.5">
        <p class="text-xs text-legio-fg-muted">{t("Directory di installazione", $language)}</p>
        <div class="flex items-start gap-2"><p class="min-w-0 flex-1 select-text break-all text-xs text-legio-fg" data-selectable>{folder.directory}</p><CopyButton text={folder.directory} size="inline-sm" label={t("Copia il percorso", $language)} /></div>
        <Button label={t("Apri la cartella", $language)} variant="secondary" class="mt-1 self-start" onClick={onOpenFolder} />
      </div>
    {/if}

    <div class="flex flex-col gap-1.5 border-t border-legio-line-subtle pt-4">
      <p class="text-xs text-legio-fg-muted">{t("Utilizzo della rete", $language)}</p>
      <p class="text-sm font-medium tabular-nums text-legio-fg">
        {formatBytes(speedBps, $language)}/s
      </p>
      <p class="text-xs text-legio-fg-subtle">
        {bandwidthLimit > 0 ? t("Limite impostato a {0}/s", $language, [formatBytes(bandwidthLimit, $language)]) : t("Nessun limite di banda", $language)}
      </p>
    </div>
  </div>
</Panel>

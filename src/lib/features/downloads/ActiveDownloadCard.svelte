<script lang="ts">
  import { t, language } from "../../i18n";
  import type { DownloadJob } from "../../services/downloads";
  import Badge from "../../components/ui/Badge.svelte";
  import Button from "../../components/ui/Button.svelte";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import ProgressBar from "../../components/ui/ProgressBar.svelte";
  import { formatBytes, formatDate } from "../../utils/format";
  import DownloadCover from "./DownloadCover.svelte";
  import { formatEta, hasActiveTransfer, phaseLabel, progressOf, progressTone, statusBadge, statusTone } from "./downloads-model";

  let {
    job,
    busy = false,
    onPause,
    onResume,
    onRetry,
    onCancel,
    onRemove,
  }: {
    job: DownloadJob;
    busy?: boolean;
    onPause: () => void;
    onResume: () => void;
    onRetry: () => void;
    onCancel: () => void;
    onRemove: () => void;
  } = $props();

  const progress = $derived(progressOf(job));
  const downloading = $derived(job.status === "downloading");
  const phase = $derived(phaseLabel(job, $language));
  const busyPhase = $derived(hasActiveTransfer(job.status));

</script>

<section
  class="rounded-panel legio-glass p-5"
  aria-label={t("Download attivo di {0}", $language, [job.name])}
>
  <div class="flex flex-col gap-6 sm:flex-row sm:items-start">
    <DownloadCover
      steamAppId={job.steamAppId}
      name={job.name}
      class="aspect-[2/3] w-28 self-center sm:w-24 md:w-28"
    />

    <div class="min-w-0 flex-1">
      <div class="flex flex-wrap items-start justify-between gap-x-6 gap-y-2">
        <div class="min-w-0">
          <div class="flex flex-wrap items-center gap-2.5">
            <h2 class="min-w-0 truncate text-lg font-semibold text-legio-fg">
              {job.name}
            </h2>
            <span role="status"><Badge tone={statusTone(job.status)} title={statusBadge(job.status, $language)} /></span>
          </div>
          <p class="mt-1 flex items-center gap-2 text-sm text-legio-fg-muted">
            {#if busyPhase}
              <span class="size-1.5 shrink-0 rounded-full bg-legio-download motion-safe:animate-pulse" aria-hidden="true"></span>
            {/if}
            <span class="truncate">{phase !== null ? `${phase} · ` : ""}{t("Versione {0}", $language, [job.releaseVersion])}</span>
          </p>
        </div>
        {#if progress !== null}
          <p class="text-3xl font-semibold tabular-nums text-legio-fg">{Math.round(progress)}%</p>
        {/if}
      </div>

      <div class="mt-4">
        <ProgressBar
          value={progress}
          animated={busyPhase}
          tone={progressTone(job.status)}
          label={t("Avanzamento di {0}", $language, [job.name])}
          class="h-2.5"
        />
        <div class="mt-2.5 flex flex-wrap gap-x-5 gap-y-1 text-xs text-legio-fg-muted">
          <span class="tabular-nums">{formatBytes(job.downloadedBytes, $language)}{#if job.sizeBytes > 0} / {formatBytes(job.sizeBytes, $language)}{/if}</span>
          {#if downloading}
            <span class="tabular-nums">{formatBytes(job.speedBps, $language)}/s</span>
            {#if job.etaSeconds !== null}<span class="tabular-nums">{t("Rimanenti {0}", $language, [formatEta(job.etaSeconds)])}</span>{/if}
          {:else if job.status === "installed"}
            <span>{t("Completato il {0}", $language, [formatDate(job.updatedAt * 1000, $language)])}</span>
          {/if}
        </div>
      </div>

      {#if job.error !== null}
        <div class="mt-4"><ErrorBanner message={t("Download non riuscito.", $language)} detail={job.error} /></div>
      {/if}

      <div class="mt-4 flex flex-wrap gap-2">
        {#if job.actions.pause}
          <Button label={t("Pausa", $language)} variant="secondary" disabled={busy} onClick={onPause} />
        {/if}
        {#if job.actions.resume}
          <Button label={t("Riprendi", $language)} variant="primary" disabled={busy || job.pauseReason === "game_running"} onClick={onResume} />
        {/if}
        {#if job.actions.retry}
          <Button label={t("Riprova", $language)} variant="primary" disabled={busy || job.pauseReason === "game_running"} onClick={onRetry} />
        {/if}
        {#if job.actions.cancel}
          <Button label={t("Annulla", $language)} variant="danger-soft" disabled={busy} onClick={onCancel} />
        {/if}
        {#if job.actions.remove}
          <Button label={t("Rimuovi", $language)} variant="danger-soft" disabled={busy} onClick={onRemove} />
        {/if}
      </div>
    </div>
  </div>
</section>

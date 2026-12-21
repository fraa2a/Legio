<script lang="ts">
  import { t, language } from "../../i18n";
  import type { DownloadJob } from "../../services/downloads";
  import Badge from "../../components/ui/Badge.svelte";
  import Button from "../../components/ui/Button.svelte";
  import ProgressBar from "../../components/ui/ProgressBar.svelte";
  import { formatBytes, formatDate } from "../../utils/format";
  import DownloadCover from "./DownloadCover.svelte";
  import DownloadDetailsDialog from "./DownloadDetailsDialog.svelte";
  import { progressOf, statusBadge, statusTone } from "./downloads-model";

  let {
    jobs,
    busyJobs = new Set<string>(),
    canPlay,
    onPlay,
    onRemove,
  }: {
    jobs: DownloadJob[];
    busyJobs?: ReadonlySet<string>;
    canPlay: (job: DownloadJob) => boolean;
    onPlay: (job: DownloadJob) => void;
    onRemove: (job: DownloadJob) => void;
  } = $props();

  let warning = $state<{ name: string; detail: string } | null>(null);

  function completedOn(job: DownloadJob): string {
    return formatDate(job.updatedAt * 1000, $language, { day: "numeric", month: "short", year: "numeric" });
  }
</script>

<ul class="flex flex-col gap-2" role="list">
  {#each jobs as job (job.id)}
    <li class="flex flex-wrap items-center gap-3 rounded-card legio-glass p-3">
      <DownloadCover steamAppId={job.steamAppId} name={job.name} class="aspect-[2/3] w-9" radius="control" />

      <div class="min-w-0 flex-1 basis-44">
        <div class="flex flex-wrap items-center gap-2">
          <p class="min-w-0 truncate font-medium text-legio-fg">{job.name}</p>
          <Badge tone={statusTone(job.status)} title={statusBadge(job.status, $language)} />
          {#if job.status === "installed" && job.error}
            {@const detail = job.error}
            <Button label={t("Dettagli", $language)} variant="link" size="sm" onClick={() => warning = { name: job.name, detail }} />
          {/if}
        </div>
        <p class="mt-0.5 truncate text-xs text-legio-fg-muted">
          {t("Versione {0}", $language, [job.releaseVersion])} · {formatBytes(job.sizeBytes, $language)} · {completedOn(job)}
        </p>
        {#if job.status === "installed"}
          <ProgressBar
            value={progressOf(job)}
            tone="success"
            label={t("Avanzamento di {0}", $language, [job.name])}
            class="mt-2 h-1.5"
          />
        {/if}
      </div>

      <div class="flex shrink-0 flex-wrap items-center justify-end gap-2">
        {#if job.status === "installed"}
          <Button
            label={t("Gioca", $language)}
            variant="play"
            size="sm"
            disabled={!canPlay(job)}
            onClick={() => onPlay(job)}
          />
        {/if}
        <Button
          label={t("Rimuovi", $language)}
          variant="secondary"
          size="sm"
          disabled={busyJobs.has(job.id)}
          onClick={() => onRemove(job)}
        />
      </div>
    </li>
  {/each}
</ul>

{#if warning !== null}
  {@const selected = warning}
  <DownloadDetailsDialog
    title={t("{0} installato con un avviso.", $language, [selected.name])}
    detail={selected.detail}
    copyLabel={t("Copia l'avviso", $language)}
    onClose={() => warning = null}
  />
{/if}

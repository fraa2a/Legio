<script lang="ts">
  import { t, language } from "../../i18n";
  import type { DownloadJob } from "../../services/downloads";
  import Badge from "../../components/ui/Badge.svelte";
  import Button from "../../components/ui/Button.svelte";
  import CopyButton from "../../components/ui/CopyButton.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import IconButton from "../../components/ui/IconButton.svelte";
  import ProgressBar from "../../components/ui/ProgressBar.svelte";
  import { formatBytes } from "../../utils/format";
  import DownloadCover from "./DownloadCover.svelte";
  import { hasActiveTransfer, isReorderable, phaseLabel, progressOf, progressTone, statusBadge, statusTone } from "./downloads-model";

  let {
    jobs,
    reorder = false,
    positions = false,
    positionOffset = 0,
    busyJobs = new Set<string>(),
    onReorder,
    onPause,
    onResume,
    onRetry,
    onCancel,
    onRemove,
  }: {
    jobs: DownloadJob[];
    reorder?: boolean;
    positions?: boolean;
    positionOffset?: number;
    busyJobs?: ReadonlySet<string>;
    onReorder?: (ids: string[]) => void;
    onPause: (job: DownloadJob) => void;
    onResume: (job: DownloadJob) => void;
    onRetry: (job: DownloadJob) => void;
    onCancel: (job: DownloadJob) => void;
    onRemove: (job: DownloadJob) => void;
  } = $props();

  let draggedId = $state<string | null>(null);
  let overTarget = $state<string | "end" | null>(null);
  let failure = $state<{ name: string; detail: string } | null>(null);

  function reset(): void {
    draggedId = null;
    overTarget = null;
  }

  function move(from: number, to: number): void {
    if (onReorder === undefined || from < 0 || from >= jobs.length || from === to || to < 0 || to > jobs.length) return;
    const next = [...jobs];
    const [moved] = next.splice(from, 1);
    next.splice(to, 0, moved);
    onReorder(next.map((job) => job.id));
  }

  function start(jobId: string, event: DragEvent): void {
    if (!reorder) return;
    draggedId = jobId;
    event.dataTransfer?.setData("text/plain", jobId);
    if (event.dataTransfer !== null) event.dataTransfer.effectAllowed = "move";
  }

  function over(target: string | "end", event: DragEvent): void {
    if (draggedId === null) return;
    event.preventDefault();
    overTarget = target;
  }

  function drop(target: string | "end", event: DragEvent): void {
    event.preventDefault();
    const sourceId = draggedId;
    reset();
    if (sourceId === null) return;
    const from = jobs.findIndex((job) => job.id === sourceId);
    const to = target === "end" ? jobs.length : jobs.findIndex((job) => job.id === target);
    if (from < 0 || to < 0) return;
    move(from, to);
  }

  function dropAtEnd(event: DragEvent): void {
    if (event.target !== event.currentTarget) return;
    drop("end", event);
  }

</script>

<ul
  class="flex flex-col gap-2"
  role="list"
  ondragover={(event) => {
    if (event.target === event.currentTarget) over("end", event);
  }}
  ondrop={dropAtEnd}
>
  {#each jobs as job, index (job.id)}
    {@const phase = phaseLabel(job, $language)}
    {@const busy = busyJobs.has(job.id)}
    <li
      class="group flex flex-wrap items-center gap-3 rounded-card legio-glass p-3 transition-colors
        {draggedId === job.id ? 'opacity-40' : ''}
        {overTarget === job.id && draggedId !== job.id ? 'ring-2 ring-legio-download' : ''}
        {reorder && isReorderable(job) ? 'cursor-grab active:cursor-grabbing' : ''}"
      draggable={reorder && isReorderable(job)}
      ondragstart={(event) => start(job.id, event)}
      ondragover={(event) => over(job.id, event)}
      ondrop={(event) => drop(job.id, event)}
      ondragend={reset}
      ondragleave={() => {
        if (overTarget === job.id) overTarget = null;
      }}
    >
      {#if positions}
        <span class="w-5 shrink-0 text-center text-xs font-medium tabular-nums text-legio-fg-subtle">
          {positionOffset + index + 1}
        </span>
      {/if}

      <DownloadCover steamAppId={job.steamAppId} name={job.name} class="aspect-[2/3] w-9" radius="control" />

      <div class="min-w-0 flex-1 basis-44">
        <div class="flex flex-wrap items-center gap-2">
          <p class="min-w-0 truncate font-medium text-legio-fg">{job.name}</p>
          <Badge tone={statusTone(job.status)} title={statusBadge(job.status, $language)} />
          {#if job.status === "failed" && job.error}
            {@const detail = job.error}
            <Button label={t("Dettagli", $language)} variant="link" size="sm" onClick={() => failure = { name: job.name, detail }} />
          {/if}
        </div>
        <p class="mt-0.5 truncate text-xs text-legio-fg-muted">
          {t("Versione {0}", $language, [job.releaseVersion])} · {job.sizeBytes > 0 ? formatBytes(job.sizeBytes, $language) : t("Dimensione sconosciuta", $language)}{#if phase !== null} · {phase}{/if}
        </p>
        {#if job.downloadedBytes > 0}
          <ProgressBar
            value={progressOf(job)}
            animated={hasActiveTransfer(job.status)}
            tone={progressTone(job.status)}
            label={t("Avanzamento di {0}", $language, [job.name])}
            class="mt-2 h-1.5"
          />
        {/if}
      </div>

      <div class="flex shrink-0 flex-wrap items-center justify-end gap-2">
        {#if job.actions.pause}
          <Button
            label={t("Pausa", $language)}
            variant="secondary"
            size="sm"
            disabled={busy}
            onClick={() => onPause(job)}
          />
        {/if}
        {#if job.actions.resume}
          <Button
            label={t("Riprendi", $language)}
            variant="secondary"
            size="sm"
            disabled={busy || job.pauseReason === "game_running"}
            onClick={() => onResume(job)}
          />
        {/if}
        {#if job.actions.retry}
          <Button
            label={t("Riprova", $language)}
            variant="primary"
            size="sm"
            disabled={busy || job.pauseReason === "game_running"}
            onClick={() => onRetry(job)}
          />
        {/if}
        {#if job.actions.cancel}
          <Button
            label={t("Annulla", $language)}
            variant="danger-soft"
            size="sm"
            disabled={busy}
            onClick={() => onCancel(job)}
          />
        {/if}
        {#if job.actions.remove}
          <Button
            label={t("Rimuovi", $language)}
            variant="secondary"
            size="sm"
            disabled={busy}
            onClick={() => onRemove(job)}
          />
        {/if}
      </div>

      {#if reorder && onReorder !== undefined && isReorderable(job)}
        <div
          class="ml-auto flex shrink-0 flex-col gap-0.5 opacity-0 transition-opacity group-hover:opacity-100 group-focus-within:opacity-100"
        >
          <IconButton
            size="inline-sm"
            label={t("Sposta {0} in alto", $language, [job.name])}
            title={t("Sposta in alto", $language)}
            disabled={index === 0 || busyJobs.size > 0}
            onClick={() => move(index, index - 1)}
          >
            <Icon name="chevron-down" size="sm" class="rotate-180" />
          </IconButton>
          <IconButton
            size="inline-sm"
            label={t("Sposta {0} in basso", $language, [job.name])}
            title={t("Sposta in basso", $language)}
            disabled={index === jobs.length - 1 || busyJobs.size > 0}
            onClick={() => move(index, index + 1)}
          >
            <Icon name="chevron-down" size="sm" />
          </IconButton>
        </div>
      {/if}
    </li>
  {/each}
</ul>

{#if failure !== null}
  {@const selected = failure}
  <Dialog open title={t("Download di {0} non riuscito.", $language, [selected.name])} onClose={() => failure = null}>
    {#snippet children(close)}
      <pre class="whitespace-pre-wrap select-text [overflow-wrap:anywhere] text-sm" data-selectable>{selected.detail}</pre>
      <div class="flex justify-end gap-2">
        <CopyButton text={selected.detail} label={t("Copia l'errore", $language)} />
        <Button label={t("Chiudi", $language)} variant="secondary" onClick={close} />
      </div>
    {/snippet}
  </Dialog>
{/if}

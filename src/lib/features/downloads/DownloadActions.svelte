<script lang="ts">
  import { t, language } from "../../i18n";
  import type { DownloadJob } from "../../services/downloads";
  import Button from "../../components/ui/Button.svelte";

  let {
    job,
    busy = false,
    compact = false,
    onPause,
    onResume,
    onRetry,
    onCancel,
    onRemove,
  }: {
    job: DownloadJob;
    busy?: boolean;
    compact?: boolean;
    onPause: () => void;
    onResume: () => void;
    onRetry: () => void;
    onCancel: () => void;
    onRemove: () => void;
  } = $props();

  const size = $derived(compact ? "sm" as const : undefined);
  const blockedByGame = $derived(job.pauseReason === "game_running");
</script>

{#if job.actions.pause}
  <Button label={t("Pausa", $language)} variant="secondary" {size} disabled={busy} onClick={onPause} />
{/if}
{#if job.actions.resume}
  <Button
    label={t("Riprendi", $language)}
    variant={compact ? "secondary" : "primary"}
    {size}
    disabled={busy || blockedByGame}
    onClick={onResume}
  />
{/if}
{#if job.actions.retry}
  <Button
    label={t("Riprova", $language)}
    variant="primary"
    {size}
    disabled={busy || blockedByGame}
    onClick={onRetry}
  />
{/if}
{#if job.actions.cancel}
  <Button label={t("Annulla", $language)} variant="danger-soft" {size} disabled={busy} onClick={onCancel} />
{/if}
{#if job.actions.remove}
  <Button
    label={t("Rimuovi", $language)}
    variant={compact ? "secondary" : "danger-soft"}
    {size}
    disabled={busy}
    onClick={onRemove}
  />
{/if}

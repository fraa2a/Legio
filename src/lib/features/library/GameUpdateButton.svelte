<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { t, language } from "../../i18n";
  import { downloads } from "../../stores/downloads";
  import { queueGameUpdate, type GameUpdate } from "../../services/game-updates";
  import { downloadProgressPercent, type DownloadJob } from "../../services/downloads";
  import { selectSection } from "../../stores/navigation";
  import { toMessage } from "../../utils/errors";
  import { formatBytes } from "../../utils/format";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import ProgressBar from "../../components/ui/ProgressBar.svelte";
  import { formatEta, statusBadge } from "../downloads/downloads-model";

  // The update segment of the hero play control: the offered update, or the job that installs it.
  let {
    gameId,
    update,
    job,
    running,
    alone = false,
  }: {
    gameId: string;
    update: GameUpdate | undefined;
    job: DownloadJob | undefined;
    running: boolean;
    // Without a play button the segment is the whole control.
    alone?: boolean;
  } = $props();

  let pending = $state(false);
  let confirming = $state(false);

  const percent = $derived(job === undefined ? 0 : Math.round(downloadProgressPercent(job)));
  const blockedByGame = $derived(job === undefined ? running : job.pauseReason === "game_running");
  const transferring = $derived(job?.status === "downloading");
  const title = $derived(job === undefined ? t("AGGIORNA", $language) : transferring ? `${percent}%` : statusBadge(job.status, $language).toUpperCase());
  const detail = $derived.by(() => {
    if (blockedByGame) return t("Chiudi prima il gioco", $language);
    if (job === undefined) return update?.version ?? "";
    if (job.status === "downloading") {
      const speed = `${formatBytes(job.speedBps, $language)}/s`;
      return job.etaSeconds === null ? speed : `${speed} · ${formatEta(job.etaSeconds)}`;
    }
    return job.status === "paused" || job.status === "failed" ? t("Apri download", $language) : `${percent}%`;
  });

  function activate(): void {
    if (job !== undefined) selectSection("downloads");
    else if (update !== undefined && !update.verified) confirming = true;
    else void queue();
  }

  async function queue(accepted = false): Promise<void> {
    pending = true; confirming = false;
    try { await queueGameUpdate(gameId, accepted); await downloads.reload(); }
    catch (reason) { showToast(toMessage(reason), "error", { persistent: true }); }
    finally { pending = false; }
  }
</script>

<ConfirmDialog
  open={confirming}
  title={t("Aggiornamento non verificato", $language)}
  message="{update?.name}: {update?.installedVersion} → {update?.version}. {t("Confermi il download e l'installazione dalla source non verificata?", $language)}"
  confirmLabel={t("Aggiorna comunque", $language)}
  tone="danger"
  confirmDisabled={pending || running}
  onConfirm={() => void queue(true)}
  onClose={() => (confirming = false)}
/>
<!-- Brightness instead of opacity when disabled, so the reason stays readable over artwork. -->
<button
  type="button"
  disabled={job === undefined && (pending || running)}
  onclick={activate}
  class="relative flex h-control-hero shrink-0 items-center justify-center gap-2 overflow-hidden bg-legio-download px-2 text-white transition-[background-color,filter] duration-(--legio-motion-fast) hover:bg-legio-download-hover focus-visible:z-10 disabled:cursor-not-allowed disabled:brightness-60 disabled:hover:bg-legio-download {alone ? 'w-full rounded-card' : 'w-40 rounded-e-card'}"
>
  {#if job === undefined && !blockedByGame}<Icon name="download" size="xl" />{/if}
  <span class="flex min-w-0 flex-col items-center leading-tight tabular-nums">
    {#if transferring}<span class="sr-only">{t("Download in corso", $language)}</span>{/if}
    <span class="max-w-full truncate text-base font-bold">{title}</span>
    <span class="max-w-full truncate text-xs font-medium text-white/90">{detail}</span>
  </span>
  {#if job !== undefined}
    <ProgressBar variant="button" class="h-1!" value={percent} label={t("Avanzamento aggiornamento", $language)} />
  {/if}
</button>

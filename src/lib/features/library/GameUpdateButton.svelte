<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { onMount } from "svelte";
  import { t, language } from "../../i18n";
  import { gameUpdates } from "../../stores/game-updates";
  import { downloads } from "../../stores/downloads";
  import { launchStateByGame } from "../../stores/launch";
  import { canReplaceUpdate, queueGameUpdate } from "../../services/game-updates";
  import { selectSection } from "../../stores/navigation";
  import { toMessage } from "../../utils/errors";
  import Button from "../../components/ui/Button.svelte";
  import DownloadProgressButton from "../downloads/DownloadProgressButton.svelte";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import { describeDownloadStatus, downloadProgressPercent } from "../../services/downloads";

  let { gameId }: { gameId: string } = $props();
  let pending = $state(false);
  let confirming = $state(false);
  const update = $derived($gameUpdates.data.find(update => update.gameId === gameId));
  const job = $derived($downloads.data.find(job => job.targetGameId === gameId && job.status !== "installed" && job.status !== "cancelled"));
  // A replaceable job gives way to the update button.
  const shownJob = $derived(job !== undefined && update !== undefined && canReplaceUpdate(job, update) ? undefined : job);
  const running = $derived(($launchStateByGame.get(gameId)?.status ?? "idle") !== "idle");
  const percent = $derived(shownJob === undefined ? 0 : downloadProgressPercent(shownJob));
  onMount(() => { void gameUpdates.load(); });
  async function queue(accepted = false): Promise<void> {
    pending = true; confirming = false;
    try { await queueGameUpdate(gameId, accepted); await downloads.reload(); }
    catch (reason) { showToast(toMessage(reason), "error", { persistent: true }); }
    finally { pending = false; }
  }
</script>

{#if shownJob !== undefined}
  <DownloadProgressButton
    label={shownJob.pauseReason === "game_running" ? t("GIOCO APERTO", $language) : describeDownloadStatus(shownJob.status).toUpperCase()}
    value={percent}
    progressLabel={t("Avanzamento aggiornamento", $language)}
    onClick={() => selectSection("downloads")}
  />
{:else if update !== undefined}
  <Button label={t("AGGIORNA", $language)} variant="download" size="hero" class="w-60" disabled={pending || running}
    onClick={() => { if (!update.verified) confirming = true; else void queue(); }}>
    <Icon name="download" size="xl" />
  </Button>
{/if}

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

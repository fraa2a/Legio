<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { onMount } from "svelte";
  import { t, language } from "../../i18n";
  import { getGameUninstallTarget, type Game } from "../../services/local-state";
  import { uninstallGame } from "../../stores/games";
  import { toMessage } from "../../utils/errors";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import Callout from "../../components/ui/Callout.svelte";

  let { game, onClose, onRemoved }: {
    game: Game;
    onClose: () => void;
    onRemoved: (game: Game) => void;
  } = $props();

  let directory = $state<string | null>(null);
  let checking = $state(true);
  let pending = $state(false);

  onMount(() => {
    let cancelled = false;
    void getGameUninstallTarget(game.id).then(
      value => { if (!cancelled) directory = value; },
      cause => { if (!cancelled) showToast(toMessage(cause), "error", { persistent: true }); },
    ).finally(() => { if (!cancelled) checking = false; });
    return () => { cancelled = true; };
  });

  async function confirm(): Promise<void> {
    if (pending || directory === null) return;
    pending = true;
    try {
      const result = await uninstallGame(game.id, directory);
      for (const warning of result?.warnings ?? []) showToast(warning, "warning");
      onRemoved(game);
    } catch (cause) {
      showToast(toMessage(cause), "error", { persistent: true });
    } finally {
      pending = false;
    }
  }
</script>

<ConfirmDialog
  title={t("Disinstalla gioco", $language)}
  message={t("Disinstallare {0}? Il gioco verrà rimosso dalla libreria e la cartella indicata verrà eliminata definitivamente, insieme a tutti i file al suo interno.", $language, [game.name])}
  confirmLabel={pending ? t("Disinstallazione in corso...", $language) : t("Disinstalla definitivamente", $language)}
  tone="danger"
  {pending}
  confirmDisabled={directory === null}
  onConfirm={() => void confirm()}
  {onClose}
>
  {#if directory !== null}
    <p class="select-text break-all rounded-control bg-legio-fill p-3 font-mono text-xs text-legio-fg" data-selectable>{directory}</p>
    <Callout tone="danger" message={t("Verranno eliminati anche eventuali salvataggi e mod presenti in questa cartella. La cronologia delle sessioni e il tempo di gioco restano conservati nelle statistiche. L'operazione non può essere annullata.", $language)} />
  {:else if checking}
    <p class="text-sm text-legio-fg-muted" role="status">{t("Verifica della cartella del gioco...", $language)}</p>
  {:else}
    <p class="text-sm text-legio-error" role="alert">{t("Non è stato possibile verificare la cartella del gioco, quindi la disinstallazione è disattivata.", $language)}</p>
  {/if}
</ConfirmDialog>

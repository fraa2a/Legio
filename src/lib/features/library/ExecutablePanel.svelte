<script lang="ts">
  import { dismissToastEntry, showToast } from "../../stores/toast";
  import { t, language } from "../../i18n";
  import { onDestroy, untrack } from "svelte";
  import { createDraftAutosave } from "../../services/autosave.svelte.js";
  import type { Game } from "../../services/local-state";
  import { pickExecutableFile } from "../../services/dialog";
  import { toMessage } from "../../utils/errors";
  import { saveExecutableForGame } from "../../stores/manual-import";
  import Button from "../../components/ui/Button.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import ResetSetting from "../../components/ui/ResetSetting.svelte";

  let { game }: { game: Game } = $props();

  let executablePath = $state(untrack(() => game.executablePath ?? ""));
  // A path is only known to be wrong once saved, so its error waits until the field is left.
  let focused = false;
  let failure: string | null = null;
  let notice: number | null = null;

  const autosave = createDraftAutosave<string>({
    capture: () => executablePath.trim(),
    invalid: (path) => path.length === 0 ? t("Il percorso dell'eseguibile non può essere vuoto.", $language) : null,
    persist: async (path) => {
      clearFailure();
      const result = await saveExecutableForGame(game.id, path);
      const saved = result.game.executablePath ?? "";
      if (result.shortcutWarning) showToast(result.shortcutWarning, "warning", { persistent: true });
      if (!focused && executablePath.trim() === path) executablePath = saved;
    },
    onError: (error) => {
      failure = toMessage(error);
      if (!focused) showFailure();
    },
  });
  autosave.setBaseline(untrack(() => (game.executablePath ?? "").trim()));

  function showFailure(): void {
    if (failure !== null) notice = showToast(failure, "error", { persistent: true });
  }

  function clearFailure(): void {
    if (notice !== null) dismissToastEntry(notice);
    notice = null;
    failure = null;
  }

  function leaveField(): void {
    focused = false;
    showFailure();
    autosave.reportInvalid();
  }

  onDestroy(() => { if (focused) showFailure(); });

  async function browse(): Promise<void> {
    try {
      executablePath = (await pickExecutableFile(game.executablePath)) ?? executablePath;
    } catch (error) {
      showToast(toMessage(error), "error", { persistent: true });
    }
  }

</script>

<Panel title={t("Eseguibile", $language)}>

  <div class="flex items-end gap-2"><div class="min-w-0 flex-1"><TextField id="game-executable" label={t("Percorso eseguibile (.exe)", $language)} value={executablePath} onfocus={() => (focused = true)} onblur={leaveField} placeholder={t("Seleziona o inserisci un file .exe", $language)} oninput={(value) => (executablePath = value)} /></div><ResetSetting label={t("Ripristina percorso eseguibile", $language)} disabled={executablePath === (game.executablePath ?? "")} onClick={() => { executablePath = game.executablePath ?? ""; }} /></div>
  <div class="flex flex-wrap gap-2">
    <Button label={t("Scegli eseguibile...", $language)} variant="secondary" onClick={() => void browse()} />
  </div>
</Panel>

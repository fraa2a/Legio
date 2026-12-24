<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { t, language } from "../../i18n";
  import { onMount } from "svelte";
  import { createDraftAutosave } from "../../services/autosave.svelte.js";
  import { readParseError } from "../../services/launch-fields";
  import type { Game } from "../../services/local-state";
  import { getSteamLaunchConfig, saveSteamLaunchConfig } from "../../services/game-settings";
  import { toMessage } from "../../utils/errors";
  import Panel from "../../components/ui/Panel.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import ResetSetting from "../../components/ui/ResetSetting.svelte";
  import { formatLaunchArguments, parseLaunchArguments } from "../../utils/launch-arguments";

  let { game }: { game: Game } = $props();
  let argumentsText = $state("");
  let loading = $state(true);

  const autosave = createDraftAutosave<string>({
    capture: () => argumentsText,
    invalid: (value) => readParseError(() => parseLaunchArguments(value)),
    persist: async (value) => { await saveSteamLaunchConfig(game.id, { arguments: parseLaunchArguments(value) }); },
    onError: (cause) => showToast(toMessage(cause), "error", { persistent: true }),
  });

  onMount(() => {
    void getSteamLaunchConfig(game.id)
      .then((config) => { argumentsText = formatLaunchArguments(config.arguments); autosave.setBaseline(argumentsText); })
      .catch((cause) => { showToast(toMessage(cause), "error", { persistent: true }); })
      .finally(() => (loading = false));
  });
</script>

<Panel title={t("Argomenti di avvio Steam", $language)}>

  <div class="flex items-end gap-2"><div class="min-w-0 flex-1"><TextField
    id="steam-launch-arguments"
    label={t("Opzioni di avvio", $language)}
    value={argumentsText}
    placeholder="-windowed -novid"
    hint={t("Aggiungi argomenti oppure racchiudi un valore con spazi tra virgolette.", $language)}
    disabled={loading}
    onblur={autosave.reportInvalid}
    oninput={(value) => (argumentsText = value)}
  /></div><ResetSetting label={t("Ripristina opzioni di avvio", $language)} disabled={loading || argumentsText === ""} onClick={() => { argumentsText = ""; }} /></div>
  <p class="text-xs text-legio-fg-subtle">{t("Gli argomenti vengono passati a Steam quando avvii questo gioco da Legio.", $language)}</p>
</Panel>

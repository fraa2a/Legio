<script lang="ts" module>
  let lastLoadError = "";
  let lastDiagnostics = "";
</script>

<script lang="ts">
  import { showToast } from "../../stores/toast";
  import Button from "../../components/ui/Button.svelte";
  import { mapToText, parseMap } from "../../services/launch-fields";
  import { compatibilityRunnerLabel, isGraphicsRenderer, isWaylandMode } from "../../services/game-settings";
  import { t, language } from "../../i18n";
  import { onMount } from "svelte";
  import SelectField from "../../components/ui/SelectField.svelte";
  import SettingsGroup from "../../components/ui/SettingsGroup.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import ToggleSetting from "../../components/ui/ToggleSetting.svelte";
  import ResetSetting from "../../components/ui/ResetSetting.svelte";
  import {
    emptyCompatibilityDefaults,
    getCompatibilityDefaults,
    getCompatibilityLogsDirectory,
    listCompatibilityRunners,
    saveCompatibilityDefaults,
    type CompatibilityDefaults,
    type CompatibilityRunner,
  } from "../../services/game-settings";
  import { appInfo } from "../../stores/app-info";
  import { createAutosave } from "../../services/autosave.svelte.js";
  import { toMessage } from "../../utils/errors";

  let defaults = $state<CompatibilityDefaults>({ ...emptyCompatibilityDefaults });
  let argumentsBefore = $state("");
  let argumentsAfter = $state("");
  let environmentText = $state("");
  let dllOverridesText = $state("");
  let runners = $state<CompatibilityRunner[]>([]);
  let ntsyncAvailable = $state(false);
  let logsDirectory = $state<string | null>(null);
  let loading = $state(true);
  let saving = $state(false);
  let baseline = $state<string | null>(null);
  let failedSnapshot: string | null = null;
  const serialized = $derived(JSON.stringify({ defaults, argumentsBefore, argumentsAfter, environmentText, dllOverridesText }));

  onMount(() => {
    void load();
  });

  const autosave = createAutosave({
    due: () => baseline !== null && serialized !== baseline && serialized !== failedSnapshot && !saving,
    save,
    finalSave: () => {
      if (baseline === null || serialized === baseline || serialized === failedSnapshot) return null;
      const snapshot = serialized;
      const draft = structuredClone($state.snapshot(defaults));
      const before = argumentsBefore;
      const after = argumentsAfter;
      const environment = environmentText;
      const dll = dllOverridesText;
      return async () => {
        if (baseline !== null && snapshot !== baseline && snapshot !== failedSnapshot) {
          await persist(snapshot, draft, before, after, environment, dll);
        }
      };
    },
  });

  async function load(): Promise<void> {
    loading = true;
    if ($appInfo.status !== "ready") await appInfo.load();
    if ($appInfo.status === "error") {
      showToast(t("Impossibile rilevare la piattaforma.", $language), "error", { detail: $appInfo.error ?? undefined, onRetry: () => void load() });
      loading = false;
      return;
    }
    if ($appInfo.data.platform !== "linux") {
      loading = false;
      return;
    }
    const [defaultsResult, runnersResult, logsResult] = await Promise.allSettled([
      getCompatibilityDefaults(),
      listCompatibilityRunners(),
      getCompatibilityLogsDirectory(),
    ]);
    if (defaultsResult.status === "fulfilled") {
      defaults = defaultsResult.value;
      argumentsBefore = defaults.argumentsBefore.join("\n");
      argumentsAfter = defaults.argumentsAfter.join("\n");
      environmentText = mapToText(defaults.environment);
      dllOverridesText = mapToText(defaults.dllOverrides);
      baseline = serialized;
    }
    if (runnersResult.status === "fulfilled") {
      runners = runnersResult.value.runners;
      ntsyncAvailable = Boolean(runnersResult.value.ntsyncAvailable);
    }
    if (logsResult.status === "fulfilled") logsDirectory = logsResult.value;
    const failures = [defaultsResult, runnersResult, logsResult].flatMap((result) =>
      result.status === "rejected" ? [toMessage(result.reason)] : []);
    const diagnostics = runnersResult.status === "fulfilled" ? runnersResult.value.diagnostics.join("\n") : "";
    const detail = failures.join("\n");
    if (detail && detail !== lastLoadError) {
      showToast(t("Impossibile caricare le impostazioni di compatibilità.", $language), "error", { detail, onRetry: () => { lastLoadError = ""; void load(); } });
    }
    if (diagnostics && diagnostics !== lastDiagnostics) showToast(t("Rilevamento runner", $language), "warning", { detail: diagnostics });
    lastLoadError = detail;
    lastDiagnostics = diagnostics;
    loading = false;
  }

  function parseArguments(value: string): string[] {
    return value === "" ? [] : value.split("\n").map((line) => line.replace(/\r$/, ""));
  }

  function save(): Promise<void> {
    const snapshot = serialized;
    const draft = structuredClone($state.snapshot(defaults));
    const before = argumentsBefore;
    const after = argumentsAfter;
    const environment = environmentText;
    const dll = dllOverridesText;
    return autosave.run(() => persist(snapshot, draft, before, after, environment, dll));
  }

  async function persist(
    snapshot: string,
    draft: CompatibilityDefaults,
    before: string,
    after: string,
    environment: string,
    dll: string,
  ): Promise<void> {
    saving = true;
    try {
      const updated = await saveCompatibilityDefaults({
        ...draft,
        workingDirectory: null,
        argumentsBefore: parseArguments(before),
        argumentsAfter: parseArguments(after),
        environment: parseMap(environment, t("Variabili ambiente", $language)),
        dllOverrides: parseMap(dll, t("Override DLL", $language)),
      });
      if (serialized === snapshot) {
        defaults = updated;
        argumentsBefore = updated.argumentsBefore.join("\n");
        argumentsAfter = updated.argumentsAfter.join("\n");
        environmentText = mapToText(updated.environment);
        dllOverridesText = mapToText(updated.dllOverrides);
      }
      baseline = JSON.stringify({ defaults: updated, argumentsBefore: updated.argumentsBefore.join("\n"), argumentsAfter: updated.argumentsAfter.join("\n"), environmentText: mapToText(updated.environment), dllOverridesText: mapToText(updated.dllOverrides) });
      failedSnapshot = null;
    } catch (error) {
      failedSnapshot = snapshot;
      showToast(t("Impossibile salvare le impostazioni di compatibilità.", $language), "error", { detail: toMessage(error) });
    } finally {
      saving = false;
    }
  }

  const runnerOptions = $derived([
    { value: "", label: t("Scelta automatica", $language) },
    ...(defaults.runnerPath && !runners.some((runner) => runner.path === defaults.runnerPath)
      ? [{ value: defaults.runnerPath, label: defaults.runnerPath }]
      : []),
    ...runners.map((runner) => ({
      value: runner.path,
      label: compatibilityRunnerLabel(runner),
    })),
  ]);

  function setGraphicsRenderer(value: string): void {
    if (isGraphicsRenderer(value)) defaults = { ...defaults, graphicsRenderer: value };
  }

  function setWayland(value: string): void {
    if (isWaylandMode(value)) defaults = { ...defaults, wayland: value };
  }
</script>

<section class="flex flex-col gap-rhythm-group">
  {#if loading}
    <p class="text-sm text-legio-fg-muted" role="status">{t("Caricamento dei runner e dei default...", $language)}</p>
  {:else if $appInfo.status === "error"}
    <Button label={t("Riprova", $language)} variant="secondary" onClick={() => void load()} />
  {:else if $appInfo.data.platform !== "linux"}
    <p class="rounded-card bg-legio-fill p-4 text-sm text-legio-fg-muted">{t("I runner e i default di compatibilità sono disponibili su Linux. Le impostazioni di avvio native si configurano nella pagina di ogni gioco Windows.", $language)}</p>
  {:else}

    <p class="text-xs text-legio-fg-subtle">{t(ntsyncAvailable
    ? "NTSync disponibile sul sistema. L'attivazione è gestita dal runner."
    : "NTSync non disponibile sul sistema. Legio usa la sincronizzazione predefinita del runner.", $language)}</p>
  <SettingsGroup icon="wrench" title="Runner">
      {#if runners.length === 0}
        <p class="text-sm text-legio-fg-muted">{t("Nessun runner compatibile rilevato.", $language)}</p>
      {/if}
      <div class="flex max-w-sm items-end gap-2"><div class="min-w-0 flex-1">
        <SelectField
          id="compat-runner"
          label={t("Runner predefinito", $language)}
          value={defaults.runnerPath ?? ""}
          options={runnerOptions}
          borderless
          onChange={(value) => (defaults = { ...defaults, runnerPath: value || null })}
        />
      </div><ResetSetting label={t("Ripristina runner predefinito", $language)} disabled={defaults.runnerPath === null} onClick={() => { defaults = { ...defaults, runnerPath: null }; }} /></div>
      {#if logsDirectory !== null}
        <p class="select-text break-all text-xs text-legio-fg-muted" data-selectable>{t("Log compatibilità: {0}", $language, [logsDirectory])}</p>
      {/if}
    </SettingsGroup>

    <SettingsGroup icon="launch" title={t("Configurazione di avvio", $language)}>
      <div class="grid gap-4 md:grid-cols-2">
        <div class="flex items-end gap-2"><div class="min-w-0 flex-1"><TextField
          id="compat-prefix-root"
          label={t("Cartella predefinita dei prefix", $language)}
          value={defaults.prefixRoot ?? ""}
          placeholder={t("Percorso opzionale", $language)}
          hint={t("Legio crea un prefix per gioco dentro questa cartella.", $language)}
          oninput={(value) => (defaults = { ...defaults, prefixRoot: value || null })}
        /></div><ResetSetting label={t("Ripristina cartella prefix", $language)} disabled={defaults.prefixRoot === null} onClick={() => { defaults = { ...defaults, prefixRoot: null }; }} /></div>
        <div class="self-end pb-2">
          <ToggleSetting label={t("Abilita log di debug per gli avvii", $language)}
            checked={defaults.debugLogging}
            defaultValue={emptyCompatibilityDefaults.debugLogging}
            onChange={(checked) => (defaults = { ...defaults, debugLogging: checked })} />
        </div>
      </div>
      <div class="grid gap-4 md:grid-cols-2">
        <div class="flex items-end gap-2"><div class="min-w-0 flex-1"><SelectField
          id="compat-renderer"
          label={t("Renderer grafico", $language)}
          value={defaults.graphicsRenderer}
          options={[{ value: "runner_default", label: t("Predefinito del runner", $language) }, { value: "wine_d3d", label: "WineD3D" }]}
          borderless
          onChange={setGraphicsRenderer}
        /></div><ResetSetting label={t("Ripristina renderer grafico", $language)} disabled={defaults.graphicsRenderer === "runner_default"} onClick={() => { defaults = { ...defaults, graphicsRenderer: "runner_default" }; }} /></div>
        <div class="flex items-end gap-2"><div class="min-w-0 flex-1"><SelectField
          id="compat-wayland"
          label="Wayland"
          value={defaults.wayland}
          options={[{ value: "runner_default", label: t("Predefinito del runner", $language) }, { value: "disabled", label: t("Disattivato", $language) }, { value: "native", label: t("Nativo, solo GE-Proton", $language) }]}
          borderless
          onChange={setWayland}
        /></div><ResetSetting label={t("Ripristina Wayland", $language)} disabled={defaults.wayland === "runner_default"} onClick={() => { defaults = { ...defaults, wayland: "runner_default" }; }} /></div>
      </div>
    </SettingsGroup>

    <SettingsGroup icon="terminal" title={t("Argomenti e ambiente", $language)}>
      <div class="grid gap-4 md:grid-cols-2">
        <div class="relative"><TextField id="compat-argumentsBefore" label={t("Argomenti prima dell'eseguibile", $language)} type="textarea" rows={4} bind:value={argumentsBefore} hint={t("Un argomento per riga. Le righe vuote rappresentano argomenti vuoti.", $language)} /><span class="absolute end-0 top-0"><ResetSetting label={t("Ripristina argomenti iniziali", $language)} disabled={argumentsBefore === ""} onClick={() => { argumentsBefore = ""; }} /></span></div>
        <div class="relative"><TextField id="compat-argumentsAfter" label={t("Argomenti dopo l'eseguibile", $language)} type="textarea" rows={4} bind:value={argumentsAfter} hint={t("Un argomento per riga, passato senza interpretazione shell.", $language)} /><span class="absolute end-0 top-0"><ResetSetting label={t("Ripristina argomenti finali", $language)} disabled={argumentsAfter === ""} onClick={() => { argumentsAfter = ""; }} /></span></div>
        <div class="relative"><TextField id="compat-environmentText" label={t("Variabili ambiente", $language)} type="textarea" rows={5} bind:value={environmentText} hint={t("Una voce KEY=VALUE per riga. I controlli tipizzati hanno priorità.", $language)} /><span class="absolute end-0 top-0"><ResetSetting label={t("Ripristina variabili ambiente", $language)} disabled={environmentText === ""} onClick={() => { environmentText = ""; }} /></span></div>
        <div class="relative"><TextField id="compat-dllOverridesText" label={t("Override DLL", $language)} type="textarea" rows={5} bind:value={dllOverridesText} hint={t("Una voce KEY=VALUE per riga, ad esempio d3d11=n,b.", $language)} /><span class="absolute end-0 top-0"><ResetSetting label={t("Ripristina override DLL", $language)} disabled={dllOverridesText === ""} onClick={() => { dllOverridesText = ""; }} /></span></div>
      </div>
    </SettingsGroup>

  {/if}
</section>

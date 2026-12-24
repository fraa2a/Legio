<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { t, language } from "../../i18n";
  import { pickModProfileFile } from "../../services/dialog";
  import { importModProfileCode, importModProfileFile, type ProfileImportOutcome } from "../../services/mod-profile-exchange";
  import { cancelModInstall, observeCatalogProgress, observeInstallProgress, type CatalogProgress, type InstallProgress, type ModProfile } from "../../services/modding";
  import { moddableGameById, modProfiles, refreshCatalog, trackProfileImport } from "../../stores/modding";
  import { showToast } from "../../stores/toast";
  import { showModdingFailure } from "./modding-feedback";
  import { toMessage } from "../../utils/errors";
  import Button from "../../components/ui/Button.svelte";
  import Callout from "../../components/ui/Callout.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import ProgressBar from "../../components/ui/ProgressBar.svelte";
  import SegmentedControl from "../../components/ui/SegmentedControl.svelte";
  import SelectField from "../../components/ui/SelectField.svelte";
  import Spinner from "../../components/ui/Spinner.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import InstallProgressCard from "./InstallProgressCard.svelte";
  import { canStartImport, defaultTargetProfileId, fileNameOf, importTargetProfileId, normalizeProfileCode, profileCodeError, summarizeImport, type ImportSource, type ImportTarget } from "./mod-profile-exchange-model";
  import { catalogPercent, maxProfileNameLength, profileNameError } from "./modding-model";

  let { open, gameId, activeProfileId, onClose, onImported }: {
    open: boolean;
    gameId: string;
    activeProfileId: string | null;
    onClose: () => void;
    onImported: (profile: ModProfile) => void;
  } = $props();

  let source = $state<ImportSource>("file");
  let path = $state<string | null>(null);
  let code = $state("");
  let name = $state("");
  let target = $state<ImportTarget>("new");
  let targetProfileId = $state<string | null>(null);
  let pending = $state(false);
  let codeTouched = $state(false);
  let nameTouched = $state(false);
  let cancelling = $state(false);
  // The outcome stays in the dialog after an import; the toasts carry the details.
  let completed = $state<{ message: string; missing: number } | null>(null);
  let progress = $state<InstallProgress | null>(null);
  let catalogProgress = $state<CatalogProgress | null>(null);
  let operationId: string | null = null;
  let unlisteners: (() => void)[] = [];

  const sourceOptions: { value: ImportSource; label: string }[] = $derived([
    { value: "file", label: t("File .r2z", $language) },
    { value: "code", label: t("Codice", $language) },
  ]);
  const profiles = $derived(modProfiles(gameId));
  const community = $derived($moddableGameById.get(gameId)?.binding?.ecosystemGameId ?? null);
  const targetOptions: { value: ImportTarget; label: string }[] = $derived([
    { value: "new", label: t("Nuovo profilo", $language) },
    ...($profiles.data.length > 0 ? [{ value: "existing" as const, label: t("Aggiorna un profilo esistente", $language) }] : []),
  ]);
  const profileChoices = $derived($profiles.data.map((profile) => ({ value: profile.id, label: profile.name })));
  const codeError = $derived(profileCodeError(code, $language));
  // The name is optional: left empty, the backend keeps the imported profile's own name.
  const nameError = $derived(name.trim().length === 0 ? null : profileNameError(name, $profiles.data, $language));
  const ready = $derived(canStartImport(source, path, code, nameError, target, targetProfileId));
  // The catalog is refreshed before any install starts, so its progress shows only until the first install event.
  const refreshingCatalog = $derived(catalogProgress !== null && progress === null);

  $effect(() => {
    if (open) untrack(reset);
  });

  onDestroy(() => stopListening());

  function reset(): void {
    source = "file";
    path = null;
    code = "";
    name = "";
    target = "new";
    targetProfileId = defaultTargetProfileId($profiles.data, activeProfileId);
    pending = false;
    codeTouched = false;
    nameTouched = false;
    cancelling = false;
    completed = null;
    progress = null;
    catalogProgress = null;
    operationId = null;
  }

  function stopListening(): void {
    for (const unlisten of unlisteners) unlisten();
    unlisteners = [];
  }

  function track(event: InstallProgress): void {
    if (operationId !== null && event.operationId === operationId) progress = event;
  }

  async function chooseFile(): Promise<void> {
    try {
      const picked = await pickModProfileFile();
      if (picked !== null) path = picked;
    } catch (reason) {
      showToast(toMessage(reason), "error", { persistent: true });
    }
  }

  function validateCode(): void {
    codeTouched = true;
    if (codeError !== null) showToast(codeError, "error");
  }

  function validateName(): void {
    nameTouched = true;
    if (nameError !== null) showToast(nameError, "error");
  }

  async function startImport(): Promise<void> {
    if (pending) return;
    if (!ready) {
      if (source === "code") validateCode();
      if (target === "new") validateName();
      return;
    }
    const profileName = target === "new" && name.trim().length > 0 ? name.trim() : undefined;
    const targetId = importTargetProfileId(target, targetProfileId);
    pending = true;
    cancelling = false;
    progress = null;
    catalogProgress = null;
    const operation = crypto.randomUUID();
    operationId = operation;
    try {
      unlisteners.push(await observeInstallProgress(track));
      unlisteners.push(await observeCatalogProgress((event) => { if (event.community === community) catalogProgress = event; }));
      const result = await trackProfileImport(gameId, targetId, () => source === "file" && path !== null
        ? importModProfileFile(gameId, path, operation, profileName, targetId)
        : importModProfileCode(gameId, normalizeProfileCode(code) ?? code, operation, profileName, targetId));
      completed = announceImport(result, targetId !== undefined);
      onImported(result.profile);
      // The import may have rebuilt the catalog; this only reads its new status.
      if (community !== null) void refreshCatalog(community, false);
    } catch (reason) {
      showModdingFailure(reason, $language);
    } finally {
      stopListening();
      pending = false;
      cancelling = false;
    }
  }

  async function cancelImport(): Promise<void> {
    if (progress === null || cancelling) return;
    cancelling = true;
    try {
      await cancelModInstall(progress.profileId);
    } catch (reason) {
      cancelling = false;
      showToast(toMessage(reason), "error", { persistent: true });
    }
  }
  function announceImport(result: ProfileImportOutcome, updated: boolean): { message: string; missing: number } {
    const { installed, missingPackages, skippedFiles, warnings } = summarizeImport(result);
    const message = updated
      ? t("Profilo \"{0}\" aggiornato: {1} mod installate.", $language, [result.profile.name, installed])
      : t("Profilo \"{0}\" importato: {1} mod installate.", $language, [result.profile.name, installed]);
    showToast(message, "success");
    if (missingPackages.length > 0) showToast(t("Mod non trovate su Thunderstore", $language), "warning", { detail: [t("Queste mod non sono state installate perché non sono più disponibili.", $language), ...missingPackages].join("\n") });
    if (skippedFiles.length > 0) showToast(t("File ignorati", $language), "warning", { detail: [t("Questi file del profilo non sono di un tipo consentito.", $language), ...skippedFiles].join("\n") });
    if (warnings.length > 0) showToast(t("Avvisi", $language), "warning", { detail: warnings.join("\n") });
    return { message, missing: missingPackages.length };
  }
</script>

<Dialog {open} title={t("Importa profilo", $language)} dismissible={!pending} {onClose}>
  {#snippet children(close)}
    {#if completed !== null}
      <div class="flex flex-col gap-6">
        <div class="flex flex-col gap-1" role="status">
          <p class="text-sm font-medium text-legio-fg">{completed.message}</p>
          {#if completed.missing > 0}
            <p class="text-sm text-legio-fg-muted">{t("Mod non trovate su Thunderstore: {0}.", $language, [completed.missing])}</p>
          {/if}
        </div>
        <div class="flex justify-end"><Button label={t("Chiudi", $language)} onClick={close} /></div>
      </div>
    {:else if pending && refreshingCatalog && catalogProgress !== null}
      <section class="flex flex-wrap items-center gap-4 rounded-panel legio-glass p-4" aria-label={t("Aggiornamento del catalogo mod", $language)}>
        <Spinner />
        <div class="min-w-0 flex-1 basis-56" role="status" aria-live="polite">
          <p class="truncate text-sm font-medium text-legio-fg">{t("Aggiornamento del catalogo mod...", $language)}</p>
          <ProgressBar value={catalogPercent(catalogProgress.chunksDone, catalogProgress.chunksTotal)} tone="accent" label={t("Avanzamento del catalogo", $language)} class="mt-2 h-1.5" />
        </div>
      </section>
    {:else if pending}
      <InstallProgressCard {progress} {cancelling} onCancel={() => void cancelImport()} />
    {:else}
      <SegmentedControl name="mod-profile-import-source" label={t("Origine", $language)} options={sourceOptions} value={source} onChange={(value) => (source = value)} />
      {#if source === "file"}
        <div class="flex items-center gap-3">
          <p class="min-w-0 flex-1 truncate text-sm {path === null ? 'text-legio-fg-subtle' : 'text-legio-fg'}" title={path ?? undefined}>
            {path === null ? t("Nessun file selezionato", $language) : fileNameOf(path)}
          </p>
          <Button label={t("Scegli file...", $language)} variant="secondary" onClick={() => void chooseFile()} />
        </div>
      {:else}
        <TextField id="mod-profile-import-code" label={t("Codice del profilo", $language)} placeholder="123e4567-e89b-12d3-a456-426614174000" aria-invalid={codeTouched && codeError !== null} bind:value={code} />
      {/if}
      <SelectField id="mod-profile-import-target" label={t("Destinazione", $language)} options={targetOptions} value={target} onChange={(value) => (target = value)} />
      {#if target === "existing"}
        <SelectField
          id="mod-profile-import-target-profile"
          label={t("Profilo da aggiornare", $language)}
          options={profileChoices}
          value={targetProfileId ?? ""}
          onChange={(value) => (targetProfileId = value)}
        />
        <Callout tone="warning" variant="inline" message={t("Le mod attuali del profilo verranno sostituite da quelle importate, comprese le mod locali.", $language)} />
      {:else}
        <TextField
          id="mod-profile-import-name"
          label={t("Nome del profilo (facoltativo)", $language)}
          placeholder={t("Usa il nome del profilo importato", $language)}
          hint={t("Al massimo {0} caratteri.", $language, [maxProfileNameLength])}
          aria-invalid={nameTouched && nameError !== null}
          bind:value={name}
        />
      {/if}
      <Callout variant="inline" message={t("Le mod vengono installate nella versione indicata dal profilo. Se il catalogo mod del gioco manca o è incompleto, viene scaricato prima dell'import.", $language)} />
      <div class="flex justify-end gap-2">
        <Button label={t("Annulla", $language)} variant="secondary" onClick={close} />
        <Button label={t("Importa", $language)} disabled={(source === "file" ? path === null : code.trim() === "") || (target === "existing" && targetProfileId === null)} onClick={() => void startImport()} />
      </div>
    {/if}
  {/snippet}
</Dialog>

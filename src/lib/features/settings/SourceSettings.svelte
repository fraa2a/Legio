<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { onMount } from "svelte";
  import { observeSourceImportProgress, stopSourceIdentification, type SourceImportProgress } from "../../services/legio-source";
  import { t, language } from "../../i18n";
  import SettingsGroup from "../../components/ui/SettingsGroup.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import Button from "../../components/ui/Button.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import CopyButton from "../../components/ui/CopyButton.svelte";
  import RefreshIcon from "../../components/ui/RefreshIcon.svelte";
  import { source, sourceBusy, addLocalSource, addSource, assignTitle, removeTitle, removeSource, refreshSource } from "../../stores/source";
  import SteamGameSearch from "../library/SteamGameSearch.svelte";
  import { pickSourceFile } from "../../services/dialog";
  import { toMessage } from "../../utils/errors";

  let url = $state("");
  let progress = $state<SourceImportProgress | null>(null);
  let refreshing = $state(false);
  let stopping = $state(false);
  let sourceDialog = $state<{ id: string; view: "details" | "matches" } | null>(null);
  const dialogSource = $derived($source.data.sources.find((installed) => installed.id === sourceDialog?.id));
  let removeTarget = $state<{ id: string; name: string } | null>(null);
  let sourceTitle = $state("");
  let steamQuery = $state("");
  onMount(() => {
    let disposed = false;
    let stop: (() => void) | undefined;
    void observeSourceImportProgress(value => { progress = value; }).then(unlisten => {
      if (disposed) unlisten(); else stop = unlisten;
    }).catch((reason: unknown) => {
      if (!disposed) showToast(t("Impossibile seguire l’identificazione dei giochi.", $language), "warning", { detail: toMessage(reason) });
    });
    return () => { disposed = true; stop?.(); };
  });

  function confirmRemove(): void {
    if (removeTarget === null) return;
    void removeSource(removeTarget.id);
    removeTarget = null;
  }

  function openMatches(id: string): void {
    sourceTitle = "";
    steamQuery = "";
    sourceDialog = { id, view: "matches" };
  }

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (await addSource(url)) url = "";
  }
  async function refreshSources(sourceId?: string): Promise<void> {
    refreshing = true;
    try { await refreshSource(sourceId); } finally { refreshing = false; }
  }
  async function stopIdentification(): Promise<void> {
    stopping = true;
    try {
      await stopSourceIdentification();
    } catch (error) {
      stopping = false;
      showToast(t("Impossibile interrompere l’identificazione.", $language), "error", { detail: toMessage(error) });
    }
  }
  $effect(() => { if (!$sourceBusy) stopping = false; });
  async function chooseLocalSource(): Promise<void> {
    try {
      const path = await pickSourceFile();
      if (path) await addLocalSource(path);
    } catch (error) {
      showToast(t("Impossibile scegliere il file della sorgente.", $language), "error", { detail: toMessage(error) });
    }
  }
</script>

<div class="flex flex-col gap-6">
  <SettingsGroup title={t("Sorgenti dei giochi", $language)} icon="globe">
    <p class="text-sm text-legio-fg-muted">{t("Aggiungi un catalogo HTTPS o un file JSON locale in formato Legio o Hydra.", $language)}</p>
    <form class="flex flex-col gap-3" onsubmit={submit}>
      <TextField id="source-url" label={t("URL della sorgente", $language)} bind:value={url} placeholder="https://catalogo.example/games.json" disabled={$sourceBusy} />
      <div class="flex flex-wrap items-center justify-end gap-3">
        <div class="mr-auto flex items-center gap-3">
          {#if $sourceBusy && progress}
            <p role="status" class="text-sm text-legio-fg-muted">{t("Identificazione giochi", $language)}: {progress.processed}/{progress.total}</p>
            <Button label={t("Interrompi", $language)} variant="secondary" size="sm" disabled={stopping} onClick={() => { void stopIdentification(); }} />
          {/if}
        </div>
        <Button label={t("Scegli file JSON", $language)} variant="secondary" disabled={$sourceBusy} onClick={() => { void chooseLocalSource(); }} />
        <Button type="submit" label={t("Aggiungi sorgente", $language)} disabled={$sourceBusy || !url.trim()} />
      </div>
    </form>
    <p class="text-xs text-legio-fg-subtle">{t("I file locali vengono riletti con Aggiorna sorgenti. Se il file non è disponibile, resta utilizzabile la cache.", $language)}</p>
  </SettingsGroup>

  <SettingsGroup title={t("Sorgenti installate", $language)}>
    {#if $source.data.sources.length === 0}
      <p class="text-sm text-legio-fg-muted">{t("Nessuna sorgente installata.", $language)}</p>
    {:else}
      <ul class="flex flex-col gap-3">
        {#each $source.data.sources as installed (installed.id)}
          <li class="flex flex-col gap-3 rounded-control bg-legio-fill p-3">
            <p class="text-sm font-medium text-legio-fg">{installed.name} {installed.format === "hydra" ? "(Hydra)" : ""} {installed.isLocal ? t("(file locale)", $language) : ""}</p>
            <div class="flex items-start gap-2"><p class="min-w-0 flex-1 select-text break-all text-sm text-legio-fg" data-selectable>{installed.url}</p><CopyButton text={installed.url} size="inline-sm" label={t("Copia l'indirizzo", $language)} /></div>
            <div class="flex flex-wrap items-center justify-between gap-3">
              <p class="text-xs text-legio-fg-muted">{installed.gameCount} {t("giochi", $language)} · {t(installed.stale ? "Cache da aggiornare" : "Aggiornata", $language)}</p>
              <div class="flex flex-wrap gap-2">
                {#if installed.diagnostics?.reasons.length}
                  <Button label={t("Dettagli", $language)} variant="secondary" onClick={() => { sourceDialog = { id: installed.id, view: "details" }; }} />
                {/if}
                {#if installed.format === "hydra"}
                  <Button label={t("Associa un titolo a Steam", $language)} variant="secondary" disabled={$sourceBusy} onClick={() => openMatches(installed.id)} />
                {/if}
                <Button label={t("Aggiorna sorgente", $language)} variant="secondary" disabled={$sourceBusy} onClick={() => { void refreshSources(installed.id); }} />
                <Button label={t("Rimuovi", $language)} variant="danger-soft" disabled={$sourceBusy} onClick={() => { removeTarget = installed; }} />
              </div>
            </div>
          </li>
        {/each}
      </ul>
      <div class="flex justify-end">
        <Button label={t("Aggiorna sorgenti", $language)} variant="secondary" disabled={$sourceBusy} onClick={() => { void refreshSources(); }}><RefreshIcon spinning={refreshing} /></Button>
      </div>
    {/if}
  </SettingsGroup>
  <p class="text-xs text-legio-fg-subtle">{t("Puoi aggiungere una sorgente anche aprendo un collegamento legio://add-source?url=... dopo il primo avvio di Legio.", $language)}</p>
</div>

<ConfirmDialog
  open={removeTarget !== null}
  title={t("Rimuovi sorgente", $language)}
  message={t("Rimuovere {0}? I suoi giochi non saranno più disponibili nello Store e le associazioni manuali dei titoli andranno perse. I giochi già installati restano nella libreria.", $language, [removeTarget?.name ?? ""])}
  confirmLabel={t("Rimuovi", $language)}
  tone="danger"
  onConfirm={confirmRemove}
  onClose={() => { removeTarget = null; }}
/>

<Dialog
  open={dialogSource !== undefined && sourceDialog?.view === "details"}
  title={t("Dettagli sorgente", $language)}
  onClose={() => { sourceDialog = null; }}
>
  <ul class="list-disc space-y-1 break-words pl-5 text-sm text-legio-fg-muted">
    {#each dialogSource?.diagnostics?.reasons ?? [] as reason, index (index)}
      <li>{reason}</li>
    {/each}
  </ul>
  {#snippet actions(close)}
    <Button label={t("Chiudi", $language)} variant="secondary" onClick={close} />
  {/snippet}
</Dialog>

<Dialog
  open={dialogSource !== undefined && sourceDialog?.view === "matches"}
  title={t("Associa un titolo a Steam", $language)}
  size="wide"
  dismissible={!$sourceBusy}
  onClose={() => { sourceDialog = null; }}
>
  {#if dialogSource}
    {@const installed = dialogSource}
    <div class="flex flex-col gap-3">
      <TextField id="source-match-title" label={t("Titolo nella sorgente", $language)} bind:value={sourceTitle} disabled={$sourceBusy} />
      {#if installed.unidentifiedTitles?.length}
        <div class="flex flex-wrap gap-2">
          {#each installed.unidentifiedTitles as title (title)}
            <Button label={title} variant="secondary" size="sm" disabled={$sourceBusy} onClick={() => { sourceTitle = title; steamQuery = title; }} />
          {/each}
        </div>
      {/if}
      <SteamGameSearch id="source-match-steam" bind:value={steamQuery}
        disabled={$sourceBusy || !sourceTitle.trim()}
        onSelect={async (game) => {
          const saved = await assignTitle(installed.id, sourceTitle, game.steamAppId);
          if (saved) sourceTitle = "";
          return saved;
        }} />
      {#if installed.manualTitles?.length}
        <p class="text-sm font-medium text-legio-fg">{t("Associazioni manuali", $language)}</p>
        <ul class="flex flex-col gap-2">
          {#each installed.manualTitles as title (title)}
            <li class="flex items-center justify-between gap-2">
              <span class="min-w-0 break-words text-sm text-legio-fg-muted">{title}</span>
              <Button label={t("Rimuovi associazione", $language)} variant="danger-soft" size="sm" disabled={$sourceBusy}
                onClick={() => { void removeTitle(installed.id, title); }} />
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}
  {#snippet actions(close)}
    <Button label={t("Chiudi", $language)} variant="secondary" disabled={$sourceBusy} onClick={close} />
  {/snippet}
</Dialog>

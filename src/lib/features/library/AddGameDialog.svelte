<script module lang="ts">
  import { SvelteMap } from "svelte/reactivity";

  const coverFailures = new SvelteMap<number, string>();
</script>

<script lang="ts">
  import { t, language } from "../../i18n";
  import { onMount, untrack } from "svelte";
  import { toMessage } from "../../utils/errors";
  import { addGame, games } from "../../stores/games";
  import {
    browseGameDirectory,
    chooseCandidate,
    importScannedGame,
    manualImport,
    rescanCurrentDirectory,
    pickExecutable,
    resetManualImport,
    setScanGameName,
  } from "../../stores/manual-import";
  import { ensureSteamDetails, steamDetails } from "../../stores/steam-details";
  import SteamGameSearch from "./SteamGameSearch.svelte";
  import { previewManualGameSteamAppId, type SteamIdentificationPreview } from "../../services/manual-import";
  import Button from "../../components/ui/Button.svelte";
  import RadioCard from "../../components/ui/RadioCard.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import SteamArtwork from "./SteamArtwork.svelte";
  import { showToast } from "../../stores/toast";

  let { onClose, prefill = null }: { onClose: () => void; prefill?: { steamAppId: number; name: string; suggestedName: string } | null } = $props();

  let steamQuery = $state("");
  let selectedSteamGame = $state<{ steamAppId: number; name: string } | null>(null);
  let preview = $state<SteamIdentificationPreview | null>(null);
  let previewPending = $state(false);
  let pending = $state(false);
  let previewRequest = 0;

  onMount(() => {
    if (prefill !== null) {
      selectedSteamGame = prefill;
      setScanGameName(prefill.suggestedName);
    }
  });

  const selectedPath = $derived($manualImport.selectedPath);
  const parsedAppId = $derived(selectedSteamGame?.steamAppId ?? null);
  const detailsState = $derived(parsedAppId === null ? null : ($steamDetails[parsedAppId] ?? null));
  const details = $derived(detailsState?.details ?? null);
  const duplicateName = $derived(parsedAppId !== null && $games.data.some((game) =>
    game.steamAppId === parsedAppId && game.name.trim().toLocaleLowerCase() === $manualImport.gameName.trim().toLocaleLowerCase()));
  const canAdd = $derived(
    $manualImport.gameName.trim().length > 0 && (selectedPath !== null || parsedAppId !== null) &&
    !duplicateName && !previewPending && !pending,
  );

  $effect(() => {
    const id = parsedAppId;
    if (id === null || detailsState === null) return;
    if (detailsState.status === "ready" || detailsState.status === "empty") {
      coverFailures.delete(id);
    } else if (detailsState.status === "error" && detailsState.error !== null) {
      if (coverFailures.get(id) === detailsState.error) return;
      coverFailures.set(id, detailsState.error);
      showToast(t("Copertina non disponibile.", $language), "warning", { detail: detailsState.error });
    }
  });

  function fileStem(path: string): string {
    return path.split(/[\\/]/).pop()?.replace(/\.[^.]+$/, "") ?? "";
  }

  function selectSteamGame(game: { steamAppId: number; name: string }): void {
    const currentName = $manualImport.gameName.trim();
    if (currentName.length === 0 || (selectedPath !== null && currentName === fileStem(selectedPath))) {
      setScanGameName(game.name);
    }
    selectedSteamGame = { steamAppId: game.steamAppId, name: game.name };
    steamQuery = "";
  }

  $effect(() => {
    const path = selectedPath;
    const request = ++previewRequest;
    preview = null;
    if (path === null) {
      previewPending = false;
      return;
    }
    if (prefill !== null) {
      previewPending = false;
      return;
    }
    const fallbackName = fileStem(path);
    if (untrack(() => $manualImport.gameName.trim().length) === 0) setScanGameName(fallbackName);
    previewPending = true;
    void previewManualGameSteamAppId(path).then(
      (result) => {
        if (request !== previewRequest) return;
        preview = result;
        if (result.status === "unavailable") {
          showToast(t("Rilevamento Steam non disponibile.", $language), "warning", { detail: result.message ?? undefined });
        }
        if (result.status === "matched") {
          showToast(t("Gioco Steam rilevato automaticamente. Puoi cambiarlo con la ricerca.", $language), "success");
          const candidate = result.candidates[0];
          if (candidate !== undefined && selectedSteamGame === null) selectSteamGame(candidate);
        }
      },
      (error: unknown) => {
        if (request === previewRequest) showToast(t("Rilevamento Steam non disponibile.", $language), "warning", { detail: toMessage(error) });
      },
    ).finally(() => {
      if (request === previewRequest) previewPending = false;
    });
  });

  $effect(() => {
    void $language;
    if (parsedAppId !== null) return ensureSteamDetails(parsedAppId);
  });


  async function add(): Promise<void> {
    if (!canAdd) return;
    pending = true;
    try {
      const name = $manualImport.gameName.trim();
      if (selectedPath !== null) {
        const identity = parsedAppId === null ? null : {
          steamAppId: parsedAppId,
          name: details?.name ?? selectedSteamGame?.name ?? name,
        };
        const result = await importScannedGame(name, identity);
        if (result.linkingError !== null || result.shortcutWarning !== null) {
          const warning = [
            result.linkingError === null ? null : t("Gioco aggiunto. Collegamento Steam non riuscito: {0}", $language, [result.linkingError]),
            result.shortcutWarning === null ? null : t("Gioco aggiunto. Avviso sull'icona: {0}", $language, [result.shortcutWarning]),
          ].filter((message) => message !== null).join(" ");
          showToast(warning, "warning", { persistent: true });
        }
      } else if (parsedAppId !== null) {
        await addGame({ name, steamAppId: parsedAppId });
      }
      showToast(t("Gioco aggiunto alla libreria.", $language), "success");
      close();
    } catch (error) {
      showToast(toMessage(error), "error");
    } finally {
      pending = false;
    }
  }

  function close(): void {
    resetManualImport();
    onClose();
  }
</script>

<Dialog open title={t("Aggiungi un gioco", $language)} size="wide" onClose={close}>
  {#snippet children(dismiss)}
  <div class="flex flex-col gap-6">
    <div class="flex flex-col gap-2">
        <p class="text-xs text-legio-fg-muted">{t("Associa il gioco corretto su Steam se il rilevamento automatico è errato o non trova il gioco.", $language)}</p>
        <SteamGameSearch id="add-steam-game-search" bind:value={steamQuery} disabled={pending}
          onQueryChange={() => { selectedSteamGame = null; }}
          onSelect={(game) => { selectSteamGame(game); return true; }} />
        {#if previewPending}
          <p class="text-xs text-legio-fg-muted" role="status">{t("Rilevamento del gioco su Steam...", $language)}</p>
        {:else if preview?.status === "no_match"}
          <p class="text-xs text-legio-fg-subtle">{t("Nessuna corrispondenza esatta. Cerca il gioco per nome.", $language)}</p>
        {/if}
        {#if preview?.status === "ambiguous"}
          <div class="flex flex-wrap gap-2" aria-label={t("Corrispondenze Steam", $language)}>
            {#each preview.candidates as candidate (candidate.steamAppId)}
              <Button label={candidate.name} variant="secondary" disabled={pending} onClick={() => selectSteamGame(candidate)} />
            {/each}
          </div>
        {/if}
        {#if parsedAppId !== null}
          <div class="flex items-center gap-3 rounded-card border border-legio-line-subtle bg-legio-fill p-2">
            <div class="h-16 w-32 shrink-0 overflow-hidden rounded-control bg-legio-fill">
              <SteamArtwork steamAppId={parsedAppId} asset="header" caption={false} alt="" class="size-full object-cover" />
            </div>
            <div class="min-w-0">
              <p class="truncate text-sm font-medium text-legio-fg">{details?.name ?? selectedSteamGame?.name ?? t("Gioco Steam", $language)}</p>
              <p class="text-xs text-legio-fg-subtle">{t("Gioco selezionato", $language)}</p>
            </div>
          </div>
        {/if}
      </div>

    <!-- Room for the duplicate name error under the field. -->
    <div class="min-h-22">
      <TextField
        id="add-game-name"
        label={t("Nome gioco", $language)}
        value={$manualImport.gameName}
        placeholder={t("Nome da mostrare in libreria", $language)}
        disabled={pending}
        error={duplicateName ? t("Il nome è già usato per questo gioco Steam. Scegli un nome diverso.", $language) : null}
        oninput={setScanGameName}
      />
    </div>

    <div class="flex flex-col gap-2 border-t border-legio-line-subtle pt-4">
      <span class="text-sm font-medium text-legio-fg">{t("Eseguibile del gioco", $language)}</span>
      <p class="text-xs text-legio-fg-muted">{t("Scegli il file del gioco oppure scansiona la sua cartella. Puoi aggiungerlo anche senza eseguibile se hai selezionato un gioco Steam.", $language)}</p>
      <div class="flex flex-wrap items-center gap-2">
        <Button label={t("Scegli .exe", $language)} variant="secondary" disabled={pending} onClick={() => void pickExecutable()} />
        <Button label={t("Scansiona cartella", $language)} variant="secondary" disabled={pending} onClick={() => void browseGameDirectory()} />
        {#if $manualImport.directory !== null}
          <Button label={t("Ripeti scansione", $language)} variant="secondary" disabled={pending} onClick={() => void rescanCurrentDirectory()} />
        {/if}
      </div>
      <p class="min-h-5 break-all text-xs text-legio-fg-muted">{selectedPath ?? t("Nessun file selezionato", $language)}</p>
      {#if $manualImport.status === "loading"}
        <p class="text-sm text-legio-fg-muted" role="status">{t("Scansione degli eseguibili in corso...", $language)}</p>
      {:else if $manualImport.status === "empty"}
        <p class="text-sm text-legio-fg-muted">{t("Nessun eseguibile trovato nella cartella.", $language)}</p>
      {/if}
      {#if $manualImport.candidates.length > 0}
        <fieldset class="max-h-40 space-y-1 overflow-y-auto rounded-control bg-legio-fill p-2" disabled={pending}>
          <legend class="sr-only">{t("Eseguibili trovati", $language)}</legend>
          {#each $manualImport.candidates as candidate (candidate.path)}
            <RadioCard name="add-game-executable" checked={selectedPath === candidate.path} onSelect={() => chooseCandidate(candidate.path)}>
              <span class="min-w-0 truncate" title={candidate.path}>{candidate.path}</span>
            </RadioCard>
          {/each}
        </fieldset>
      {/if}
    </div>

    <div class="flex justify-end gap-2">
      <Button label={t("Annulla", $language)} variant="secondary" onClick={dismiss} />
      <Button label={pending ? t("Aggiunta in corso...", $language) : t("Aggiungi alla libreria", $language)} disabled={!canAdd} onClick={() => void add()} />
    </div>
  </div>
  {/snippet}
</Dialog>

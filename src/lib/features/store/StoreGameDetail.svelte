<script lang="ts" module>
  import { SvelteMap } from "svelte/reactivity";

  const unavailableLinks = new SvelteMap<string, { detail: string; retry: () => void }>();
</script>

<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { t, language } from "../../i18n";
  import { formatBytes, formatDate, formatDateTime } from "../../utils/format";
  import { selectSection, type StoreGameSelection } from "../../stores/navigation";
  import { downloads } from "../../stores/downloads";
  import { checkGameLinks, type ReleaseLinks } from "../../services/legio-source";
  import { describeDownloadStatus, downloadProgressPercent } from "../../services/downloads";
  import { source } from "../../stores/source";
  import { steamDetails } from "../../stores/steam-details";
  import { toMessage } from "../../utils/errors";
  import Button from "../../components/ui/Button.svelte";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import DownloadProgressButton from "../downloads/DownloadProgressButton.svelte";
  import GameDetailShell from "../library/GameDetailShell.svelte";
  import LibraryPickerDialog from "../library/LibraryPickerDialog.svelte";
  import ReleasePicker from "../library/ReleasePicker.svelte";
  import { releaseLinksFor, sourceReleaseId, sourceReleasesFor } from "./source-status";
  import { activeReleaseJob, storeReleaseOptions } from "./store-release-model";
  import { StoreDownload } from "./store-download.svelte.js";

  let { storeGame }: { storeGame: StoreGameSelection } = $props();

  const steamAppId = $derived(storeGame.steamAppId);
  const details = $derived($steamDetails[steamAppId]?.details ?? null);
  const name = $derived(details?.name ?? storeGame.name);
  const knownReleases = $derived(sourceReleasesFor($source.data.manifest, steamAppId));
  let releaseLinks = $state<ReleaseLinks[] | null>(null);
  let linkError = $state<string | null>(null);
  let checkingLinks = $state(false);
  let linkRequest = 0;
  let selectedReleaseId = $state<string | null>(null);
  const release = $derived(knownReleases.find((candidate) => sourceReleaseId(candidate.entry) === selectedReleaseId)
    ?? knownReleases.find((candidate) => (releaseLinksFor(candidate.entry, releaseLinks ?? [])?.uris.length ?? 0) > 0)
    ?? knownReleases[0] ?? null);
  const entry = $derived(release?.entry ?? null);
  let selectedMirror = $state("auto");
  const checkedRelease = $derived(entry === null ? undefined : releaseLinksFor(entry, releaseLinks ?? []));
  const mirrorUris = $derived(checkedRelease?.uris ?? []);
  const unavailable = $derived(mirrorUris.length === 0 && (checkedRelease !== undefined || linkError !== null));
  const job = $derived(entry === null ? null : activeReleaseJob($downloads.data, steamAppId, entry));
  const versionOptions = $derived(storeReleaseOptions(knownReleases, releaseLinks, $source.data.sources, (version) => t("Versione {0}", $language, [version])));
  const selectedVersionId = $derived(entry === null ? "" : sourceReleaseId(entry));
  const downloadSize = $derived(versionOptions.find((option) => option.id === selectedVersionId)?.sizeBytes ?? null);
  const download = new StoreDownload(() => ({
    steamAppId,
    release,
    sizeBytes: downloadSize,
    preferredUri: selectedMirror === "auto" ? (mirrorUris[0] ?? null) : selectedMirror,
  }));

  function startLinkCheck(appId: number, force: boolean): void {
    const request = ++linkRequest;
    releaseLinks = null;
    linkError = null;
    checkingLinks = true;
    checkGameLinks(appId, force, (links) => {
      if (request === linkRequest && checkingLinks) releaseLinks = [...(releaseLinks ?? []), ...links];
    }).then(
      (links) => { if (request === linkRequest) releaseLinks = links; },
      (cause: unknown) => { if (request === linkRequest) linkError = toMessage(cause); },
    ).finally(() => { if (request === linkRequest) checkingLinks = false; });
  }

  $effect(() => {
    const appId = steamAppId;
    if (knownReleases.length > 0) {
      startLinkCheck(appId, false);
    } else {
      releaseLinks = null;
      linkError = null;
      checkingLinks = false;
    }
    return () => { linkRequest++; };
  });

  $effect(() => {
    if (checkingLinks || entry === null) return;
    const id = steamAppId;
    const key = `${id}:${sourceReleaseId(entry)}`;
    if (!unavailable) {
      if (mirrorUris.length > 0) unavailableLinks.delete(key);
      return;
    }
    const detail = linkError ?? checkedRelease?.errors?.join("\n") ?? "";
    const retry = () => {
      if (id !== steamAppId || checkingLinks) return;
      unavailableLinks.delete(key);
      startLinkCheck(id, true);
    };
    const previous = unavailableLinks.get(key);
    if (previous?.detail === detail) {
      previous.retry = retry;
      return;
    }
    const failure = { detail, retry };
    unavailableLinks.set(key, failure);
    showToast(t("Nessun link di download raggiungibile per questo gioco.", $language), "warning", {
      detail: detail || undefined,
      onRetry: () => { if (unavailableLinks.get(key) === failure) failure.retry(); },
    });
  });

  function retryLinks(): void {
    if (entry !== null) unavailableLinks.delete(`${steamAppId}:${sourceReleaseId(entry)}`);
    if (!checkingLinks) startLinkCheck(steamAppId, true);
  }

  function selectVersion(id: string): void {
    selectedMirror = "auto";
    selectedReleaseId = id;
  }
</script>

<GameDetailShell {steamAppId} {name}>
  {#snippet actions()}
    {#if job !== null}
      <DownloadProgressButton
        label={job.status === "queued" || job.status === "downloading" ? t("SCARICAMENTO", $language) : describeDownloadStatus(job.status).toUpperCase()}
        value={downloadProgressPercent(job)}
        progressLabel={t("Avanzamento download", $language)}
        onClick={() => selectSection("downloads")}
      />
    {:else if unavailable}
      <!-- Same size as SCARICA, so a failed check moves nothing. -->
      <Button label={t("Riprova il controllo dei link di download", $language)} variant="secondary" size="hero" iconOnly class="w-60! gap-3 px-4" disabled={checkingLinks} onClick={retryLinks}>
        <Icon name="reload" size="xl" />
        <span class="flex min-w-0 flex-col items-start leading-tight">
          <span class="text-base font-bold">{t("Riprova", $language)}</span>
          <span class="text-xs font-medium text-legio-fg-muted">{t("Link non raggiungibili", $language)}</span>
        </span>
      </Button>
    {:else if release !== null}
      <Button label={checkingLinks && mirrorUris.length === 0 ? t("Verifica dei link di download...", $language) : t("SCARICA", $language)} variant="download" size="hero" class="w-60" disabled={download.queueing || download.choosingLibrary || (checkingLinks && mirrorUris.length === 0)} onClick={() => void download.request()}>
        <Icon name="download" size="xl" />
      </Button>
    {/if}
    {#if versionOptions.length > 0}
      <ReleasePicker
        class="w-88 min-w-0 max-w-md flex-1"
        {steamAppId}
        options={versionOptions}
        selectedId={selectedVersionId}
        onSelect={selectVersion}
        links={mirrorUris}
        bind:link={selectedMirror}
        linksDisabled={download.queueing || download.pendingTrust !== null || download.spaceCheck !== null}
      />
    {/if}
  {/snippet}


  {#snippet sidebar()}
    <Panel title={t("Info gioco", $language)}>
      <div class="flex flex-col gap-3">
        <dl class="grid gap-2 text-sm">
          <div class="flex flex-wrap gap-x-3">
            <dt class="w-40 shrink-0 text-legio-fg-muted">{t("Versione", $language)}</dt>
            <dd class="min-w-0 flex-1 select-text break-words text-legio-fg" data-selectable>{entry?.release.version ?? t("non pubblicata", $language)}</dd>
          </div>
          <div class="flex flex-wrap gap-x-3">
            <dt class="w-40 shrink-0 text-legio-fg-muted">{t("Pubblicato", $language)}</dt>
            <dd class="min-w-0 flex-1 break-words text-legio-fg">{entry?.release.publishedAt == null ? t("non pubblicato", $language) : formatDate(entry.release.publishedAt, $language)}</dd>
          </div>
          <div class="flex flex-wrap gap-x-3">
            <dt class="w-40 shrink-0 text-legio-fg-muted">{t("Dimensione", $language)}</dt>
            <dd class="min-w-0 flex-1 break-words tabular-nums text-legio-fg">{entry?.download.sizeBytes == null ? t("Dimensione sconosciuta", $language) : formatBytes(entry.download.sizeBytes, $language)}</dd>
          </div>
          <div class="flex flex-wrap gap-x-3">
            <dt class="w-40 shrink-0 text-legio-fg-muted">Manifest</dt>
            <dd class="min-w-0 flex-1 break-words tabular-nums text-legio-fg">
              {entry === null || $source.data.cachedAt === null ? t("non disponibile", $language) : formatDateTime($source.data.cachedAt, $language)}
              {#if entry !== null && $source.data.stale} <span class="text-legio-warning">{t("· cache scaduta", $language)}</span>{/if}
            </dd>
          </div>
        </dl>
      </div>
    </Panel>
  {/snippet}
</GameDetailShell>

<LibraryPickerDialog
  open={download.libraryPickerOpen}
  title={t("Installa {0}", $language, [name])}
  confirmLabel={t("Scarica", $language)}
  requiredBytes={downloadSize}
  onSelect={(library) => void download.downloadTo(library.id)}
  onClose={() => (download.libraryPickerOpen = false)}
/>
<ConfirmDialog
  open={download.spaceCheck !== null}
  title={download.spaceCheck?.title ?? ""}
  message={download.spaceCheck?.message}
  confirmLabel={download.spaceCheck?.confirmLabel ?? ""}
  tone={download.spaceCheck?.tone}
  confirmDisabled={download.queueing}
  onConfirm={download.acceptSpace}
  onClose={() => (download.spaceCheck = null)}
/>

<ConfirmDialog
  open={download.pendingTrust !== null}
  title={t("Rilascio non verificato", $language)}
  message={t("Il rilascio di {0} non è classificato come verificato dalla fonte. Un archivio non verificato può contenere programmi dannosi. Procedere con il download e l'installazione?", $language, [name])}
  confirmLabel={t("Scarica comunque", $language)}
  tone="danger"
  confirmDisabled={download.queueing}
  onConfirm={download.acceptUnverified}
  onClose={() => (download.pendingTrust = null)}
/>

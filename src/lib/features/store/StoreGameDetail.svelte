<script lang="ts">
  import { t, language } from "../../i18n";
  import { formatBytes, formatDate, formatDateTime } from "../../utils/format";
  import { selectSection, type StoreGameSelection } from "../../stores/navigation";
  import { downloads } from "../../stores/downloads";
  import { checkGameLinks, type ReleaseLinks } from "../../services/legio-source";
  import { describeDownloadStatus, downloadProgressPercent } from "../../services/downloads";
  import { refreshSource, source, sourceRefreshError } from "../../stores/source";
  import { steamDetails } from "../../stores/steam-details";
  import { toMessage } from "../../utils/errors";
  import Button from "../../components/ui/Button.svelte";
  import Callout from "../../components/ui/Callout.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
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
  let linkDetailsOpen = $state(false);
  let selectedReleaseId = $state<string | null>(null);
  const release = $derived(knownReleases.find((candidate) => sourceReleaseId(candidate.entry) === selectedReleaseId)
    ?? knownReleases.find((candidate) => (releaseLinksFor(candidate.entry, releaseLinks ?? [])?.uris.length ?? 0) > 0)
    ?? knownReleases[0] ?? null);
  const entry = $derived(release?.entry ?? null);
  let selectedMirror = $state("auto");
  const checkedRelease = $derived(entry === null ? undefined : releaseLinksFor(entry, releaseLinks ?? []));
  const mirrorUris = $derived(checkedRelease?.uris ?? []);
  const unavailable = $derived(mirrorUris.length === 0 && (checkedRelease !== undefined || linkError !== null));
  const linkDetails = $derived(linkError === null ? (checkedRelease?.errors ?? []) : [linkError]);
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

  function retryLinks(): void {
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
      <Callout tone="warning" variant="inline" class="legio-popover max-w-md"
        message={t("Nessun link di download raggiungibile per questo gioco.", $language)}>
        <div class="mt-2 flex flex-wrap gap-2">
          <Button label={t("Riprova", $language)} variant="secondary" size="sm" disabled={checkingLinks} onClick={retryLinks} />
          {#if linkDetails.length > 0}
            <Button label={t("Dettagli", $language)} variant="secondary" size="sm" onClick={() => { linkDetailsOpen = true; }} />
          {/if}
        </div>
      </Callout>
    {:else if release !== null}
      <Button label={checkingLinks && mirrorUris.length === 0 ? t("Verifica dei link di download...", $language) : t("SCARICA", $language)} variant="download" size="hero" class="w-60" disabled={download.queueing || download.choosingLibrary || (checkingLinks && mirrorUris.length === 0)} onClick={() => void download.request()}>
        <Icon name="download" size="xl" />
      </Button>
    {/if}
    {#if versionOptions.length > 0}
      <ReleasePicker
        class="min-w-88 max-w-md flex-1"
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

  {#snippet notices()}
    {#if download.error !== null}
      <ErrorBanner message={download.error} />
    {/if}
    {#if $sourceRefreshError !== null}
      <ErrorBanner message={t("Impossibile aggiornare le sorgenti.", $language)} detail={$sourceRefreshError} onRetry={() => void refreshSource()} retryLabel={t("Riprova", $language)} />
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
        {#if $source.data.warning !== null}
          <Callout tone="warning" variant="inline" message={$source.data.warning} />
        {/if}
      </div>
    </Panel>
  {/snippet}
</GameDetailShell>

<Dialog open={linkDetailsOpen} title={t("Dettagli download", $language)} onClose={() => { linkDetailsOpen = false; }}>
  <ul class="list-disc space-y-1 break-words pl-5 text-sm text-legio-fg-muted">
    {#each linkDetails as detail (detail)}<li>{detail}</li>{/each}
  </ul>
  {#snippet actions(close)}
    <Button label={t("Chiudi", $language)} variant="secondary" onClick={close} />
  {/snippet}
</Dialog>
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
>
  {#if download.spaceCheck !== null && download.spaceCheck.details.length > 0}
    <ul class="flex flex-col gap-1 text-xs text-legio-fg-muted">
      {#each download.spaceCheck.details as line (line)}<li class="break-words">{line}</li>{/each}
    </ul>
  {/if}
</ConfirmDialog>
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

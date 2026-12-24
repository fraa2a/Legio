<script lang="ts">
  import { t, language } from "../../i18n";
  import Badge from "../../components/ui/Badge.svelte";
  import Button from "../../components/ui/Button.svelte";
  import Icon, { type IconName } from "../../components/ui/Icon.svelte";
  import SegmentedControl from "../../components/ui/SegmentedControl.svelte";
  import SelectField from "../../components/ui/SelectField.svelte";
  import Skeleton from "../../components/ui/Skeleton.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import { openModPackagePage, type ModUpdate, type PackageDetails, type PackageDocument, type PackageSummary, type ProfileMod } from "../../services/modding";
  import { openExternalLink } from "../../services/external-link";
  import { packageDetails } from "../../stores/modding";
  import type { LoadStatus } from "../../stores/resource";
  import { showModdingFailure } from "./modding-feedback";
  import { formatBytes, formatDate, regionalLocale } from "../../utils/format";
  import { displayPackageId, formatCount, installedState, modKey, packageTitle, splitFullName, splitPackageId } from "./modding-model";
  import { installActionLabel, splitModTags, versionChoices, type ModTab } from "./mod-panel-model";
  import Markdown from "../../components/ui/Markdown.svelte";
  import ModIcon from "./ModIcon.svelte";
  import { loadPackageDocument } from "./package-documents";

  let {
    ecosystemGameId,
    tab,
    installed,
    updates,
    disabled,
    openOnInstalled,
    onInstall,
    onOpen,
    onSummary,
  }: {
    ecosystemGameId: string;
    tab: ModTab;
    installed: ReadonlyMap<string, ProfileMod>;
    updates: ReadonlyMap<string, ModUpdate>;
    disabled: boolean;
    // Mods opened from the installed list start on the version in the profile.
    openOnInstalled: boolean;
    onInstall: (fullName: string, version: string | null) => void;
    onOpen: (fullName: string) => void;
    onSummary: (summary: PackageSummary) => void;
  } = $props();

  let details = $state<PackageDetails | null>(null);
  let loading = $state(true);
  let loadFailed = $state(false);
  let loadAttempt = $state(0);
  let chosenVersion = $state("");
  type ModTabView = PackageDocument | "dependencies";
  let view = $state<ModTabView>("readme");
  let documentStatus = $state<LoadStatus>("idle");
  let documentHtml = $state("");
  let documentAttempt = $state(0);
  // The tab object is replaced when its summary arrives; the name it shows never changes.
  const fullName = $derived(tab.fullName);

  $effect(() => {
    const name = fullName;
    void loadAttempt;
    loadFailed = false;
    if (isLocal) {
      loading = false;
      return;
    }
    let cancelled = false;
    loading = true;
    packageDetails(ecosystemGameId, name).then(
      (value) => {
        if (cancelled) return;
        details = value;
        if (value !== null) onSummary(value);
      },
      (cause: unknown) => { if (!cancelled) { loadFailed = true; showModdingFailure(cause, $language); } },
    ).finally(() => { if (!cancelled) loading = false; });
    return () => { cancelled = true; };
  });

  // The readme and changelog belong to the selected version and load once the version is known.
  $effect(() => {
    const name = fullName;
    const number = versionNumber;
    if (isLocal) return;
    const kind = view;
    void documentAttempt;
    if (number === "" || kind === "dependencies") return;
    let cancelled = false;
    documentStatus = "loading";
    documentHtml = "";
    loadPackageDocument(name, number, kind).then(
      (html) => {
        if (cancelled) return;
        documentHtml = html ?? "";
        documentStatus = html === null ? "empty" : "ready";
      },
      (cause: unknown) => {
        if (cancelled) return;
        showModdingFailure(cause, $language, () => { if (!cancelled) documentAttempt++; });
        documentStatus = "error";
      },
    );
    return () => { cancelled = true; };
  });

  const info = $derived(details ?? tab.summary);
  const latest = $derived(details?.latestVersion ?? "");
  const installedMod = $derived(installed.get(tab.key) ?? null);
  const isLocal = $derived(installedMod !== null && !installedMod.onlineSource);
  const retryLoad = () => loadAttempt++;
  const loadFailedMessage = $derived(t("Impossibile caricare i dettagli della mod. Controlla la connessione e riprova.", $language));
  // Local mods, and installed ones missing from the catalog or failing to load, only have what the profile stores.
  const minimal = $derived(installedMod !== null && (isLocal || (!loading && details === null)));
  const versionNumber = $derived(chosenVersion !== "" ? chosenVersion : openOnInstalled && installedMod !== null && details?.versions.some((entry) => entry.versionNumber === installedMod.version) ? installedMod.version : latest);
  const version = $derived(details?.versions.find((entry) => entry.versionNumber === versionNumber) ?? null);
  const isLatest = $derived(versionNumber === latest);
  const installState = $derived(installedState(fullName, installed, updates));
  const installedVersion = $derived(installState.kind === "missing" ? null : installState.version);
  const locale = $derived(regionalLocale($language));
  const fieldId = $derived(`mod-version-${tab.key}`);
  const websiteUrl = $derived(version?.websiteUrl ?? null);
  const donationLink = $derived(details?.donationLink ?? null);
  const stats = $derived.by((): { icon: IconName; label: string; value: string }[] => info === null ? [] : [
    { icon: "calendar", label: t("Ultimo rilascio", $language), value: formatDate(info.dateUpdated, $language) },
    { icon: "download", label: t("Download totali", $language), value: formatCount(info.totalDownloads, locale) },
    { icon: "thumbs-up", label: t("Valutazione", $language), value: formatCount(info.ratingScore, locale) },
    { icon: "package", label: t("Dimensione", $language), value: version === null ? "-" : formatBytes(version.fileSize, $language) },
  ]);

  async function openLink(open: () => Promise<void>): Promise<void> {
    try {
      await open();
    } catch (cause) {
      showModdingFailure(cause, $language);
    }
  }
</script>

<div class="flex flex-col gap-4 p-4">
  {#if minimal && installedMod !== null}
    {@const name = splitFullName(installedMod.fullName)}
    <div class="flex items-start gap-3">
      <ModIcon source={null} class="size-16 rounded-card" />
      <div class="min-w-0 flex-1">
        <h2 class="truncate text-base font-semibold text-legio-fg">{packageTitle(name.name)}</h2>
        {#if name.owner !== ""}<p class="text-sm text-legio-fg-muted">{t("di {0}", $language, [name.owner])}</p>{/if}
        <div class="mt-1.5 flex flex-wrap items-center gap-1.5">
          <span class="text-xs tabular-nums text-legio-fg-muted">{installedMod.version}</span>
          {#if installedMod.isLoader}<Badge tone="info" title={t("Loader", $language)} />{/if}
          {#if isLocal}<Badge title={t("Locale", $language)} />{/if}
        </div>
      </div>
    </div>
    {#if isLocal}
      <p class="text-sm text-legio-fg">{t("Mod importata da un archivio locale: non è su Thunderstore.", $language)}</p>
    {:else if loadFailed}
      <div class="flex flex-wrap items-center gap-3">
        <p class="min-w-0 flex-1 text-sm text-legio-fg">{loadFailedMessage}</p>
        <Button label={t("Riprova", $language)} variant="secondary" size="sm" onClick={retryLoad} />
      </div>
    {:else}
      <p class="text-sm text-legio-fg">{t("Il pacchetto non è più nel catalogo. Aggiorna il catalogo e riprova.", $language)}</p>
    {/if}
    <section aria-label={t("Dipendenze", $language)}>
      <h3 class="text-sm font-semibold text-legio-fg">{t("Dipendenze", $language)}</h3>
      {#if installedMod.dependencies.length === 0}
        <p class="mt-1.5 text-sm text-legio-fg">{t("Nessuna dipendenza.", $language)}</p>
      {:else}
        <ul class="mt-1.5 flex flex-col gap-0.5">
          {#each installedMod.dependencies as dependency (dependency)}
            {@const title = packageTitle(splitFullName(dependency).name)}
            <li>
              <button
                type="button"
                class="flex w-full items-center gap-2 rounded-control px-2 py-1 text-start text-sm text-legio-fg transition-colors hover:bg-legio-fill-hover"
                aria-label={t("Apri {0}", $language, [title])}
                onclick={() => onOpen(dependency)}
              >
                <span class="min-w-0 flex-1 truncate">{title}</span>
                {#if installed.has(modKey(dependency))}
                  <span class="sr-only">{t("Installata", $language)}</span>
                  <Icon name="check" class="shrink-0 text-legio-success" />
                {/if}
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </section>
  {:else if info === null && loadFailed}
    <StateBlock status="error" errorMessage={loadFailedMessage} onRetry={retryLoad} />
  {:else if info === null}
    {#if loading}
    <div class="flex flex-col gap-2" role="status" aria-busy="true">
      <span class="sr-only">{t("Caricamento...", $language)}</span>
      <Skeleton class="h-16" />
      <Skeleton class="h-24" />
    </div>
    {/if}
  {:else}
    {@const pageUrl = info.packageUrl}
    {@const tags = splitModTags(info.categories)}
    <div class="flex items-start gap-3">
      <ModIcon source={info.icon} class="size-16 rounded-card" />
      <div class="min-w-0 flex-1">
        <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
          <h2 class="max-w-full truncate text-base font-semibold text-legio-fg">{packageTitle(info.name)}</h2>
          {#if info.isDeprecated}<Badge tone="warning" title={t("Deprecata", $language)} />{/if}
          {#if info.hasNsfwContent}<Badge tone="danger" title="NSFW" />{/if}
          {#each tags.shown as category (category)}<Badge title={category} />{/each}
          {#if tags.hidden.length > 0}<Badge title="+{tags.hidden.length}" />{/if}
        </div>
        <p class="text-sm text-legio-fg-muted">{t("di {0}", $language, [info.owner])}</p>
        <ul class="mt-1.5 flex flex-wrap gap-x-3 gap-y-1 text-xs tabular-nums text-legio-fg">
          {#each stats as stat (stat.icon)}
            <li class="inline-flex items-center gap-1" title="{stat.label}: {stat.value}">
              <Icon name={stat.icon} size="sm" class="shrink-0 text-legio-fg-muted" />
              <span class="sr-only">{stat.label}</span>
              {stat.value}
            </li>
          {/each}
        </ul>
      </div>
    </div>
    <p class="text-sm text-legio-fg">{version?.description ?? info.description}</p>

    <div class="flex flex-wrap gap-2">
      {#if websiteUrl !== null}
        <Button label={t("Sito web", $language)} variant="secondary" size="sm" onClick={() => void openLink(() => openExternalLink(websiteUrl))}>
          <Icon name="globe" />
        </Button>
      {/if}
      {#if donationLink !== null}
        <Button label={t("Dona", $language)} variant="secondary" size="sm" onClick={() => void openLink(() => openExternalLink(donationLink))}>
          <Icon name="heart" />
        </Button>
      {/if}
      <Button label={t("Apri su Thunderstore", $language)} variant="secondary" size="sm" onClick={() => void openLink(() => openModPackagePage(pageUrl))}>
        <Icon name="external-link" />
      </Button>
    </div>
  {/if}

  {#if loading && info !== null}
    <Skeleton class="h-10" />
  {:else if details !== null}
    <div class="flex flex-wrap items-end gap-2">
      <SelectField
        id={fieldId}
        label={t("Versione", $language)}
        class="min-w-40 flex-1"
        value={versionNumber}
        options={versionChoices(details.versions, latest, $language)}
        onChange={(value) => (chosenVersion = value)}
      />
      <Button
        label={installActionLabel(installedVersion, versionNumber, isLatest, $language)}
        disabled={disabled || installedVersion === versionNumber}
        onClick={() => onInstall(fullName, isLatest ? null : versionNumber)}
      >
        <Icon name={installedVersion === versionNumber ? "check" : "download"} />
      </Button>
    </div>

    <div class="flex flex-col gap-3">
      <SegmentedControl
        name="mod-document-{tab.key}"
        label={t("Documento", $language)}
        labelHidden
        options={[
          { value: "readme", label: "Readme" },
          { value: "changelog", label: "Changelog" },
          { value: "dependencies", label: t("Dipendenze", $language) },
        ]}
        value={view}
        onChange={(value) => (view = value)}
      />
      {#if view === "dependencies"}
        {#if version === null || version.dependencies.length === 0}
          <p class="text-sm text-legio-fg">{t("Nessuna dipendenza.", $language)}</p>
        {:else}
          <ul class="flex flex-col gap-0.5">
            {#each version.dependencies as dependency (dependency)}
              {@const dependencyName = splitPackageId(dependency).fullName}
              <li>
                <button
                  type="button"
                  class="flex w-full items-center gap-2 rounded-control px-2 py-1 text-start text-sm text-legio-fg transition-colors hover:bg-legio-fill-hover"
                  aria-label={t("Apri {0}", $language, [displayPackageId(dependency)])}
                  onclick={() => onOpen(dependencyName)}
                >
                  <span class="min-w-0 flex-1 truncate">{displayPackageId(dependency)}</span>
                  {#if installed.has(modKey(dependencyName))}
                    <span class="sr-only">{t("Installata", $language)}</span>
                    <Icon name="check" class="shrink-0 text-legio-success" />
                  {/if}
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      {:else}
        <StateBlock
          status={documentStatus}
          hasData={documentHtml !== ""}
          skeletonRows={3}
          skeletonClass="h-12"
          emptyIcon="file-code"
          emptyMessage={view === "readme" ? t("Nessun readme", $language) : t("Nessun changelog", $language)}
        />
        {#if documentStatus === "ready"}
          <Markdown class="rounded-control bg-legio-fill p-4" html={documentHtml} onError={(message) => showModdingFailure(message, $language)} />
        {/if}
      {/if}
    </div>
  {:else if loadFailed && !minimal && info !== null}
    <StateBlock status="error" errorMessage={loadFailedMessage} onRetry={retryLoad} />
  {:else if !loading && !loadFailed && !minimal}
    <p class="text-sm text-legio-fg-muted">{t("Il pacchetto non è più nel catalogo. Aggiorna il catalogo e riprova.", $language)}</p>
  {/if}

</div>

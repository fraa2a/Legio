<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { t, language } from "../../i18n";
  import Button from "../../components/ui/Button.svelte";
  import Callout from "../../components/ui/Callout.svelte";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import EmptyState from "../../components/ui/EmptyState.svelte";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import IconButton from "../../components/ui/IconButton.svelte";
  import SegmentedControl from "../../components/ui/SegmentedControl.svelte";
  import SelectField from "../../components/ui/SelectField.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import { launchStateByGame } from "../../stores/launch";
  import { activeSection, selectedModGame, setLeaveGuard } from "../../stores/navigation";
  import {
    bindGame,
    busyProfiles,
    catalogFor,
    catalogs,
    ensureCatalog,
    installProgress,
    loadModdableGames,
    loadOnce,
    modLaunchStatus,
    moddableGameById,
    moddableGames,
    modProfiles,
    modUpdates,
    profileMods,
  } from "../../stores/modding";
  import { showTitleBarContent } from "../../stores/title-bar";
  import { formatBytes } from "../../utils/format";
  import EcosystemGameDialog from "./EcosystemGameDialog.svelte";
  import { GameModsController } from "./game-mods-controller.svelte.js";
  import InstalledModsList from "./InstalledModsList.svelte";
  import InstallProgressCard from "./InstallProgressCard.svelte";
  import ModBrowser from "./ModBrowser.svelte";
  import {
    copyProfileName,
    launchNotice,
    moddableGameState,
    profileChoices,
    shownProfile,
  } from "./modding-model";
  import ModConfigEditor from "./ModConfigEditor.svelte";
  import ProfileImportDialog from "./ProfileImportDialog.svelte";
  import ProfileNameDialog from "./ProfileNameDialog.svelte";
  import ProfileShareDialog from "./ProfileShareDialog.svelte";

  let { gameId }: { gameId: string } = $props();

  const game = $derived($moddableGameById.get(gameId) ?? null);
  const gameState = $derived(game === null ? null : moddableGameState(game));
  const ecosystemGameId = $derived(game?.binding?.ecosystemGameId ?? null);
  const profiles = $derived(modProfiles(gameId));
  const launchStatus = $derived(modLaunchStatus(gameId));
  const shown = $derived(shownProfile(game, $profiles.data));
  const profile = $derived(shown?.profile ?? null);
  const profileActive = $derived(shown?.active ?? false);
  const mods = $derived(profile === null ? null : profileMods(profile.id));
  const running = $derived(($launchStateByGame.get(gameId)?.status ?? "idle") !== "idle");
  const busy = $derived(profile !== null && $busyProfiles.has(profile.id));
  const progress = $derived(profile === null ? null : ($installProgress.get(profile.id) ?? null));
  const notice = $derived(launchNotice($launchStatus.data));
  const syncedAt = $derived(ecosystemGameId === null ? null : (catalogFor($catalogs, ecosystemGameId).status?.syncedAt ?? null));
  const options = $derived(profileChoices($profiles.data));
  const managed = $derived(gameState === "ready" && game?.binding != null);
  const onPage = $derived($activeSection === "mods" && $selectedModGame?.gameId === gameId);

  const controller = new GameModsController({
    gameId: () => gameId,
    profile: () => profile,
    running: () => running,
    isProfileBusy: (profileId) => $busyProfiles.has(profileId),
    language: () => $language,
  });

  onMount(() => {
    void loadModdableGames();
    return setLeaveGuard(controller.guardLeave);
  });

  // A game opened through its Steam match is bound on first visit, so profiles can be created right away.
  $effect(() => {
    const target = game;
    if (target === null || target.binding !== null || gameState !== "ready" || target.ecosystemGameId === null) return;
    const id = gameId;
    const ecosystem = target.ecosystemGameId;
    untrack(() => controller.tryAutoBind(id, ecosystem));
  });

  $effect(() => {
    if (game === null || game.binding === null) return;
    loadOnce(profiles);
    void launchStatus.load();
  });

  $effect(() => {
    if (ecosystemGameId !== null) void ensureCatalog(ecosystemGameId);
  });

  $effect(() => {
    void ecosystemGameId;
    untrack(controller.resetModTabs);
  });

  $effect(() => {
    void syncedAt;
    const current = profile;
    if (current !== null) untrack(() => void modUpdates(current.id).reload());
  });

  $effect(() => {
    if (!onPage) return;
    return showTitleBarContent({
      start: managed && profile !== null ? profilePicker : undefined,
      end: managed ? profileActions : undefined,
    });
  });

  // Installs, imports and uninstalls reload the mod list or end a busy state, so the size follows them.
  $effect(() => {
    const current = profile;
    void $mods?.data;
    void busy;
    return controller.measureProfileSize(current);
  });

  const dialogTitle = $derived(controller.nameDialog?.kind === "rename"
    ? t("Rinomina profilo", $language)
    : controller.nameDialog?.kind === "duplicate" ? t("Duplica profilo", $language) : t("Nuovo profilo", $language));
  const dialogInitialName = $derived(controller.nameDialog?.kind === "rename" && profile !== null
    ? profile.name
    : controller.nameDialog?.kind === "duplicate" && profile !== null ? copyProfileName(profile.name, $profiles.data, $language) : "");
</script>

{#snippet profilePicker()}
  <SelectField
    id="mod-active-profile"
    label={t("Profilo", $language)}
    labelHidden
    variant="toolbar"
    value={profile?.id ?? ""}
    {options}
    disabled={running || busy}
    onChange={controller.requestProfile}
    class="w-56 min-w-0"
  />
{/snippet}

{#snippet profileActions()}
  <div class="legio-glass flex h-control-md items-center gap-0.5 rounded-card p-1" role="toolbar" aria-label={t("Profilo delle mod", $language)}>
    <IconButton label={t("Nuovo profilo", $language)} title={t("Nuovo profilo", $language)} onClick={() => controller.afterDiscard(() => (controller.nameDialog = { kind: "create" }))}>
      <Icon name="plus" />
    </IconButton>
    <IconButton label={t("Rinomina profilo", $language)} title={t("Rinomina profilo", $language)} disabled={profile === null} onClick={() => (controller.nameDialog = { kind: "rename" })}>
      <Icon name="pencil" />
    </IconButton>
    <IconButton label={t("Duplica profilo", $language)} title={t("Duplica profilo", $language)} disabled={profile === null || busy} onClick={() => controller.afterDiscard(() => (controller.nameDialog = { kind: "duplicate" }))}>
      <Icon name="copy" />
    </IconButton>
    <IconButton label={t("Importa profilo", $language)} title={t("Importa profilo", $language)} onClick={() => (controller.importOpen = true)}>
      <Icon name="upload" />
    </IconButton>
    <IconButton label={t("Condividi profilo", $language)} title={t("Condividi profilo", $language)} disabled={profile === null} onClick={() => (controller.shareOpen = true)}>
      <Icon name="share" />
    </IconButton>
    <IconButton label={t("Apri la cartella del profilo", $language)} title={t("Apri la cartella del profilo", $language)} disabled={profile === null} onClick={() => void controller.openFolder()}>
      <Icon name="folder-open" />
    </IconButton>
    <IconButton variant="danger" label={t("Elimina profilo", $language)} title={t("Elimina profilo", $language)} disabled={profile === null || running || busy} onClick={() => (controller.deleteOpen = true)}>
      <Icon name="trash" />
    </IconButton>
  </div>
{/snippet}

{#if game === null}
  <div class="flex h-full flex-col gap-4 overflow-y-auto">
    {#if $moddableGames.status === "error"}
      <ErrorBanner message={$moddableGames.error ?? ""} onRetry={() => void moddableGames.reload()} retryLabel={t("Riprova", $language)} />
    {:else if $moddableGames.status === "loading" || $moddableGames.status === "idle"}
      <StateBlock status="loading" loadingMessage={t("Caricamento...", $language)} error={null} />
    {:else}
      <EmptyState icon="mods" title={t("Il gioco non è più disponibile.", $language)} />
    {/if}
  </div>
{:else}
  <!-- The page owns its scrolling: the lists and the config editor fill the window and scroll inside. -->
  <div class="flex h-full flex-col gap-4 {profile !== null ? '' : 'overflow-y-auto'}">
    {#if controller.actionError !== null}<ErrorBanner message={controller.actionError} />{/if}
    {#if $profiles.status === "error"}
      <ErrorBanner message={$profiles.error ?? ""} onRetry={() => void profiles.reload()} retryLabel={t("Riprova", $language)} />
    {/if}

    {#if gameState !== "ready"}
      <EmptyState
        icon="mods"
        title={gameState === "unmatched" ? t("Gioco non riconosciuto da Thunderstore", $language) : t("Loader non ancora supportato", $language)}
        description={gameState === "unmatched"
          ? t("Collega il gioco Thunderstore corrispondente per installare le sue mod.", $language)
          : t("{0} usa un loader che Legio non supporta ancora. Per ora sono supportati i giochi con BepInEx.", $language, [game.displayName ?? game.name])}
      >
        {#if game.canChooseEcosystem}
          <Button label={t("Collega a Thunderstore", $language)} variant={gameState === "unmatched" ? "primary" : "secondary"} onClick={() => (controller.bindingOpen = true)} />
        {/if}
      </EmptyState>
    {:else if game.binding === null}
      {#if controller.actionError === null}
        <StateBlock status="loading" loadingMessage={t("Collegamento a Thunderstore...", $language)} error={null} />
      {/if}
    {:else}
      {#if running}
        <Callout tone="info" message={t("Il gioco è in esecuzione: chiudilo per installare, attivare o rimuovere mod e per cambiare profilo.", $language)} />
      {/if}
      {#if profile !== null && !profileActive}
        {@const target = profile}
        <Callout
          tone="info"
          title={t("Profilo non attivo", $language)}
          message={t("Il gioco parte senza mod. Attiva questo profilo per avviarlo con le sue mod.", $language)}
          onRetry={running || busy ? undefined : () => controller.requestProfile(target.id)}
          retryLabel={t("Attiva profilo", $language)}
        />
      {:else if profile !== null && notice === "launch-unsupported"}
        <Callout tone="warning" title={t("Avvio con mod non disponibile", $language)} message={t("Legio non può caricare le mod di questo gioco su questo sistema, ad esempio per i giochi Linux nativi: il gioco partirà senza mod.", $language)} />
      {:else if profile !== null && notice === "loader-missing" && !busy}
        {@const target = profile}
        <Callout
          tone="warning"
          title={t("BepInEx non è installato in questo profilo", $language)}
          message={t("Senza BepInEx il gioco non si avvia con questo profilo. Installalo, oppure scegli Vanilla per giocare senza mod.", $language)}
          onRetry={running ? undefined : () => void controller.installBepInEx(target.id)}
          retryLabel={t("Installa BepInEx", $language)}
        />
      {/if}
      {#if $launchStatus.error !== null}
        <ErrorBanner tone="warning" message={$launchStatus.error} onRetry={() => void launchStatus.reload()} retryLabel={t("Riprova", $language)} />
      {/if}

      {#if busy}
        <InstallProgressCard {progress} cancelling={controller.cancelling} onCancel={() => void controller.cancel()} />
      {/if}

      <div class="flex shrink-0 flex-wrap items-center gap-x-4 gap-y-2 rounded-panel legio-glass p-2">
        {#if profile !== null && ecosystemGameId !== null}
          <SegmentedControl
            name="mod-tabs"
            label={t("Sezione delle mod", $language)}
            labelHidden
            class="w-full sm:w-96"
            value={controller.tab}
            options={[
              { value: "installed", label: t("Installate", $language) },
              { value: "browse", label: t("Sfoglia", $language) },
              { value: "config", label: t("Config", $language) },
            ]}
            onChange={controller.selectTab}
          />
        {/if}
        <div class="ml-auto flex min-w-0 items-center gap-3 pl-2 text-sm text-legio-fg-muted">
          {#if profile !== null && controller.profileSize !== null}
            <span class="inline-flex shrink-0 items-center gap-1.5 tabular-nums" title={t("Spazio occupato dal profilo", $language)}>
              <Icon name="folder" />
              {formatBytes(controller.profileSize, $language)}
            </span>
          {/if}
          <span class="min-w-0 truncate">{t("Thunderstore: {0}", $language, [game.displayName ?? game.name])}</span>
          {#if game.canChooseEcosystem}
            <IconButton size="inline-md" label={t("Cambia gioco Thunderstore", $language)} title={t("Cambia gioco Thunderstore", $language)} disabled={running} onClick={() => (controller.bindingOpen = true)}>
              <Icon name="pencil" />
            </IconButton>
          {/if}
        </div>
      </div>

      {#if profile === null}
        <StateBlock status={$profiles.status} loadingMessage={t("Caricamento dei profili...", $language)} error={null} />
        {#if $profiles.status !== "loading" && $profiles.status !== "idle"}
          <EmptyState
            icon="mods"
            title={t("Nessun profilo", $language)}
            description={t("Crea un profilo per installare mod: ogni profilo ha le sue mod e le sue configurazioni. Per giocare senza mod scegli Vanilla nella pagina del gioco.", $language)}
          >
            <div class="flex flex-wrap justify-center gap-2">
              <Button label={t("Crea profilo", $language)} onClick={() => (controller.nameDialog = { kind: "create" })}>
                <Icon name="plus" />
              </Button>
              <Button label={t("Importa profilo", $language)} variant="secondary" onClick={() => (controller.importOpen = true)}>
                <Icon name="upload" />
              </Button>
            </div>
          </EmptyState>
        {/if}
      {:else if ecosystemGameId !== null}
        <!-- Tabs mount on first visit and stay mounted, so their data and filters survive switching. -->
        {#each controller.visitedTabs as name (name)}
          <div class="min-h-0 flex-1 flex-col {name === controller.tab ? 'legio-tab-fade flex' : 'hidden'}">
            {#if name === "installed"}
              <InstalledModsList {gameId} {ecosystemGameId} {profile} locked={running} {busy} tabs={controller.installedTabs} onTabsChange={(next) => (controller.installedTabs = next)} onBrowse={() => controller.openTab("browse")} />
            {:else if name === "browse"}
              <ModBrowser {gameId} {ecosystemGameId} {profile} disabled={running || busy} tabs={controller.modTabs} onTabsChange={(next) => (controller.modTabs = next)} />
            {:else}
              {#key controller.configRevision}
                <ModConfigEditor {gameId} profileId={profile.id} onDirtyChange={(dirty) => (controller.configDirty = dirty)} />
              {/key}
            {/if}
          </div>
        {/each}
      {/if}
    {/if}
  </div>

  <EcosystemGameDialog
    open={controller.bindingOpen}
    gameName={game.name}
    currentId={game.binding?.ecosystemGameId ?? null}
    suggestedId={game.ecosystemGameId}
    profileCount={$profiles.data.length}
    onClose={() => (controller.bindingOpen = false)}
    onSelect={(id) => bindGame(gameId, id)}
  />

  <ProfileNameDialog
    open={controller.nameDialog !== null}
    title={dialogTitle}
    confirmLabel={controller.nameDialog?.kind === "rename" ? t("Rinomina", $language) : controller.nameDialog?.kind === "duplicate" ? t("Duplica", $language) : t("Crea", $language)}
    initialName={dialogInitialName}
    profiles={$profiles.data}
    exceptId={controller.nameDialog?.kind === "rename" ? (profile?.id ?? null) : null}
    onClose={() => (controller.nameDialog = null)}
    onSubmit={controller.submitName}
  />

  <ConfirmDialog
    open={controller.deleteOpen}
    title={t("Elimina profilo", $language)}
    message={t("Eliminare il profilo {0} con tutte le sue mod e configurazioni? Il gioco tornerà ad avviarsi senza mod.", $language, [profile?.name ?? ""])}
    confirmLabel={t("Elimina", $language)}
    tone="danger"
    pending={controller.deleting}
    onConfirm={() => void controller.confirmDelete()}
    onClose={() => (controller.deleteOpen = false)}
  />
  <ProfileImportDialog open={controller.importOpen} {gameId} activeProfileId={profile?.id ?? null} onClose={() => (controller.importOpen = false)} onImported={controller.onImported} />

  {#if profile !== null}
    <ProfileShareDialog open={controller.shareOpen} {gameId} {profile} onClose={() => (controller.shareOpen = false)} />
  {/if}

  <ConfirmDialog
    open={controller.discardAction !== null}
    title={t("Modifiche non salvate", $language)}
    message={t("Le modifiche alla configurazione non salvate andranno perse. Continuare?", $language)}
    confirmLabel={t("Scarta modifiche", $language)}
    cancelLabel={t("Continua a modificare", $language)}
    tone="danger"
    onConfirm={controller.discardChanges}
    onClose={() => (controller.discardAction = null)}
  />
{/if}

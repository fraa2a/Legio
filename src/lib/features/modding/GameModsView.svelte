<script lang="ts">
  import { onMount, untrack } from "svelte";
  import { t, language } from "../../i18n";
  import Button from "../../components/ui/Button.svelte";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import EmptyState from "../../components/ui/EmptyState.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import IconButton from "../../components/ui/IconButton.svelte";
  import SegmentedControl from "../../components/ui/SegmentedControl.svelte";
  import SelectField from "../../components/ui/SelectField.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import { launchStateByGame } from "../../stores/launch";
  import { activeSection, selectedModGame } from "../../stores/navigation";
  import {
    bindGame,
    busyProfiles,
    catalogFor,
    catalogs,
    installProgress,
    modLaunchStatus,
    moddableGameById,
    moddableGames,
    modProfiles,
    profileMods,
    switchingMods,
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
  // A mod switch keeps the controls in place: only its rows show it, and the list ignores other actions meanwhile.
  const switching = $derived(profile !== null && $switchingMods.has(profile.id));
  const installing = $derived(busy && !switching);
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

  onMount(() => controller.mount());

  // A game opened through its Steam match is bound on first visit, so profiles can be created right away.
  $effect(() => {
    const target = game;
    if (target === null || target.binding !== null || gameState !== "ready" || target.ecosystemGameId === null) return;
    const id = gameId;
    const ecosystem = target.ecosystemGameId;
    untrack(() => controller.tryAutoBind(id, ecosystem));
  });

  $effect(() => {
    if (game === null) return;
    const hasBinding = game.binding !== null;
    untrack(() => controller.syncGameResources(hasBinding));
  });

  $effect(() => {
    controller.syncCatalog(ecosystemGameId);
  });

  $effect(() => {
    void ecosystemGameId;
    untrack(controller.resetModTabs);
  });

  $effect(() => {
    void syncedAt;
    const current = profile;
    untrack(() => controller.refreshUpdates(current));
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
    disabled={running || installing}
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
    <IconButton label={t("Duplica profilo", $language)} title={t("Duplica profilo", $language)} disabled={profile === null || installing} onClick={() => controller.afterDiscard(() => (controller.nameDialog = { kind: "duplicate" }))}>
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
    <IconButton variant="danger" label={t("Elimina profilo", $language)} title={t("Elimina profilo", $language)} disabled={profile === null || running || installing} onClick={() => (controller.deleteOpen = true)}>
      <Icon name="trash" />
    </IconButton>
  </div>
{/snippet}

{#if game === null}
  <div class="flex h-full flex-col gap-4 overflow-y-auto">
    {#if $moddableGames.status === "loading" || $moddableGames.status === "idle"}
      <StateBlock status="loading" loadingMessage={t("Caricamento...", $language)} />
    {:else}
      <EmptyState icon="mods" title={t("Il gioco non è più disponibile.", $language)} />
    {/if}
  </div>
{:else}
  <!-- The page owns its scrolling: the lists and the config editor fill the window and scroll inside. -->
  <div class="relative flex h-full flex-col gap-4 {profile !== null ? '' : 'overflow-y-auto'}">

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
      {@const ecosystem = game.ecosystemGameId}
      <StateBlock
        status={controller.autoBindFailed ? "error" : "loading"}
        loadingMessage={t("Collegamento a Thunderstore...", $language)}
        errorMessage={t("Collegamento a Thunderstore non riuscito. Controlla la connessione e riprova.", $language)}
        onRetry={ecosystem === null ? undefined : () => controller.retryAutoBind(gameId, ecosystem)}
      />
    {:else}

      <!-- One line whatever the state, so the list below never moves; long notes truncate. -->
      <div class="flex shrink-0 items-center gap-4 rounded-panel legio-glass p-2">
        {#if profile !== null && ecosystemGameId !== null}
          <SegmentedControl
            name="mod-tabs"
            label={t("Sezione delle mod", $language)}
            labelHidden
            class="w-96 min-w-56 shrink"
            value={controller.tab}
            options={[
              { value: "installed", label: t("Installate", $language) },
              { value: "browse", label: t("Sfoglia", $language) },
              { value: "config", label: t("Config", $language) },
            ]}
            onChange={controller.selectTab}
          />
        {/if}
        {#if profile !== null && !profileActive}
          {@const target = profile}
          <span class="min-w-0 truncate text-sm text-legio-fg-muted" title={t("Il gioco parte senza mod. Attiva questo profilo per avviarlo con le sue mod.", $language)}>{t("Profilo non attivo", $language)}</span>
          <Button size="sm" variant="secondary" label={t("Attiva profilo", $language)} disabled={running || installing} onClick={() => controller.requestProfile(target.id)} />
        {/if}
        {#if running}
          {@const runningNote = t("Il gioco è in esecuzione: chiudilo per installare, attivare o rimuovere mod e per cambiare profilo.", $language)}
          <span class="min-w-0 truncate text-sm text-legio-fg-muted" title={runningNote}>{runningNote}</span>
        {/if}
        {#if profile !== null && profileActive && notice === "loader-missing"}
          {@const target = profile}
          <Button size="sm" variant="secondary" label={t("Installa BepInEx", $language)} disabled={running || installing} onClick={() => void controller.installBepInEx(target.id)} />
        {/if}
        <div class="ms-auto flex min-w-0 items-center gap-3 ps-2 text-sm text-legio-fg-muted">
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
        <StateBlock status={$profiles.status} loadingMessage={t("Caricamento dei profili...", $language)} />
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
              <InstalledModsList {gameId} {ecosystemGameId} {profile} locked={running} busy={installing} tabs={controller.installedTabs} onTabsChange={(next) => (controller.installedTabs = next)} onBrowse={() => controller.openTab("browse")} />
            {:else if name === "browse"}
              <ModBrowser {gameId} {ecosystemGameId} {profile} disabled={running || installing} tabs={controller.modTabs} onTabsChange={(next) => (controller.modTabs = next)} />
            {:else}
              {#key controller.configRevision}
                <ModConfigEditor {gameId} profileId={profile.id} onDirtyChange={(dirty) => (controller.configDirty = dirty)} />
              {/key}
            {/if}
          </div>
        {/each}
      {/if}
      {#if installing}
        <!-- Floats over the bottom of the list, so the list never moves when an install starts or ends. -->
        <div class="legio-tab-fade pointer-events-none absolute inset-x-0 bottom-0 z-10">
          <div class="pointer-events-auto shadow-lg">
            <InstallProgressCard {progress} cancelling={controller.cancelling} onCancel={() => void controller.cancel()} />
          </div>
        </div>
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

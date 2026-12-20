<script lang="ts">
  import { onDestroy, untrack } from "svelte";
  import { t, language } from "../../i18n";
  import Button from "../../components/ui/Button.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import SelectField from "../../components/ui/SelectField.svelte";
  import Spinner from "../../components/ui/Spinner.svelte";
  import { resolveModLink, type ModLinkResolution } from "../../services/mod-links";
  import { launchStateByGame } from "../../stores/launch";
  import { busyProfiles, cancelInstall, installPackages, installProgress } from "../../stores/modding";
  import { currentModLink, dismissModLink } from "../../stores/mod-links";
  import { openModManager, selectSection } from "../../stores/navigation";
  import { showToast } from "../../stores/toast";
  import InstallProgressCard from "./InstallProgressCard.svelte";
  import ModIcon from "./ModIcon.svelte";
  import {
    defaultLinkProfileId,
    linkGameOptions,
    linkInstallNote,
    linkInstallState,
    linkProfile,
    linkProfileOptions,
    missingVersionNames,
  } from "./mod-link-model";
  import { showModdingFailure, showModdingResult } from "./modding-feedback";
  import { installNotice, packageTitle } from "./modding-model";

  const request = $derived($currentModLink);
  const target = $derived(request?.target ?? null);

  let resolution = $state<ModLinkResolution | null>(null);
  let resolving = $state(false);
  let loadFailed = $state(false);
  let gameId = $state<string | null>(null);
  let profileId = $state<string | null>(null);
  let installing = $state(false);
  let cancelling = $state(false);

  let installed = $state(false);
  let generation = 0;

  const candidate = $derived(resolution?.candidates.find((entry) => entry.gameId === gameId) ?? null);
  const profile = $derived(linkProfile(candidate, profileId));
  const running = $derived(candidate !== null && ($launchStateByGame.get(candidate.gameId)?.status ?? "idle") !== "idle");
  const busy = $derived(profile !== null && !installing && $busyProfiles.has(profile.id));
  const progress = $derived(profile === null ? null : ($installProgress.get(profile.id) ?? null));
  const installState = $derived(target === null ? "ready" : linkInstallState(profile, target.version, running, busy));
  const installNote = $derived(linkInstallNote(installState, profile, $language));

  onDestroy(() => { generation++; });

  $effect(() => {
    const current = request;
    untrack(() => {
      if (current?.error != null) showToast(t("Link di Thunderstore non valido", $language), "error", { detail: current.error });
      void begin(current?.target ?? null);
    });
  });

  async function begin(current: typeof target): Promise<void> {
    const mine = ++generation;
    resolution = null;
    loadFailed = false;
    gameId = null;
    profileId = null;
    installing = false;
    cancelling = false;

    installed = false;
    if (current === null) {
      resolving = false;
      return;
    }
    resolving = true;
    try {
      const resolved = await resolveModLink(current.fullName, current.version);
      if (mine !== generation) return;
      resolution = resolved;
      const first = resolved.candidates[0] ?? null;
      if (first === null) {
        const missing = missingVersionNames(resolved);
        if (missing.length > 0) {
          showToast(t("Questa versione della mod non è nel catalogo di questi giochi, nemmeno dopo l'aggiornamento: potrebbe essere stata rimossa da Thunderstore.", $language), "warning", { detail: missing.join("\n") });
        } else {
          showToast(t("Nessun gioco della libreria usa questa mod: collega il gioco a Thunderstore dalla pagina Mod.", $language), "warning");
        }
        if (resolved.unsynced.length > 0) {
          showToast(t("Il catalogo mod di questi giochi non è disponibile, quindi non è stato possibile controllarli.", $language), "warning", { detail: resolved.unsynced.map((game) => game.name).join("\n") });
        }
      }
      gameId = first?.gameId ?? null;
      profileId = first === null ? null : defaultLinkProfileId(first);
    } catch (error) {
      if (mine === generation) {
        loadFailed = true;
        showModdingFailure(error, $language, () => { if (mine === generation) void begin(current); });
      }
    } finally {
      if (mine === generation) resolving = false;
    }
  }

  function selectGame(value: string): void {
    gameId = value;
    const next = resolution?.candidates.find((entry) => entry.gameId === value);
    profileId = next === undefined ? null : defaultLinkProfileId(next);
  }

  async function install(): Promise<void> {
    if (target === null || candidate === null || profile === null || installState !== "ready") return;
    installing = true;
    cancelling = false;

    try {
      const result = await installPackages(candidate.gameId, profile.id, [{ fullName: target.fullName, version: target.version }]);
      showModdingResult(installNotice(result, $language));
      installed = true;
    } catch (error) {
      showModdingFailure(error, $language);
    } finally {
      installing = false;
      cancelling = false;
    }
  }

  async function cancel(): Promise<void> {
    if (profile === null) return;
    cancelling = true;
    try {
      await cancelInstall(profile.id);
    } catch (error) {
      cancelling = false;
      showModdingFailure(error, $language);
    }
  }

  function openManager(gameToOpen: string): void {
    dismissModLink();
    openModManager(gameToOpen);
  }

  function openModsPage(): void {
    dismissModLink();
    selectSection("mods");
  }
</script>

<Dialog open={request !== null} title={t("Installa mod da Thunderstore", $language)} dismissible={!installing} onClose={dismissModLink}>
  {#snippet children(close)}
    {#if request?.error != null}
      <div class="flex justify-end"><Button label={t("Chiudi", $language)} onClick={close} /></div>
    {:else if target !== null}
      <div class="flex items-start gap-3">
        <ModIcon source={resolution?.package?.icon ?? null} class="size-14 rounded-card" />
        <div class="min-w-0 flex-1">
          <p class="truncate text-base font-semibold text-legio-fg">{packageTitle(target.name)}</p>
          <p class="text-sm text-legio-fg-muted">{t("di {0} · versione {1}", $language, [target.owner, target.version])}</p>
          {#if resolution?.package?.description}
            <p class="mt-1 line-clamp-2 text-xs text-legio-fg-subtle">{resolution.package.description}</p>
          {/if}
        </div>
      </div>

      {#if resolving}
        <p class="flex items-center gap-2 text-sm text-legio-fg-muted" role="status"><Spinner />{t("Ricerca nei giochi della libreria...", $language)}</p>
      {:else if loadFailed}
        <div class="flex justify-end"><Button label={t("Chiudi", $language)} variant="secondary" onClick={close} /></div>
      {:else if candidate === null}
        <div class="flex justify-end gap-2">
          <Button label={t("Chiudi", $language)} variant="secondary" onClick={close} />
          <Button label={t("Apri la pagina Mod", $language)} onClick={openModsPage} />
        </div>
      {:else if installed}
        <div class="flex justify-end gap-2">
          <Button label={t("Chiudi", $language)} variant="secondary" onClick={close} />
          <Button label={t("Apri le mod del gioco", $language)} onClick={() => openManager(candidate.gameId)} />
        </div>
      {:else}
        {#if resolution !== null && resolution.candidates.length > 1}
          <SelectField id="mod-link-game" label={t("Gioco", $language)} value={candidate.gameId} options={linkGameOptions(resolution.candidates)} disabled={installing} onChange={selectGame} />
        {:else}
          <p class="text-sm text-legio-fg">{t("Gioco: {0}", $language, [candidate.name])}</p>
        {/if}
        {#if candidate.profiles.length === 0}
          <p class="text-sm text-legio-fg-muted">{t("Questo gioco non ha ancora profili mod. Aprilo dalla pagina Mod per crearne uno.", $language)}</p>
          <div class="flex justify-end gap-2">
            <Button label={t("Chiudi", $language)} variant="secondary" onClick={close} />
            <Button label={t("Apri le mod del gioco", $language)} onClick={() => openManager(candidate.gameId)} />
          </div>
        {:else}
          <SelectField id="mod-link-profile" label={t("Profilo", $language)} value={profileId ?? ""} options={linkProfileOptions(candidate, $language)} disabled={installing} onChange={(value) => (profileId = value)} />
          {#if installing}
            <InstallProgressCard {progress} {cancelling} onCancel={() => void cancel()} />
          {:else}
            {#if installNote !== null}
              <p class="text-sm text-legio-fg-muted">{installNote}</p>
            {/if}
            <div class="flex justify-end gap-2">
              <Button label={t("Annulla", $language)} variant="secondary" onClick={close} />
              <Button label={t("Installa", $language)} disabled={installState !== "ready"} onClick={() => void install()} />
            </div>
          {/if}
        {/if}
      {/if}
    {/if}
  {/snippet}
</Dialog>

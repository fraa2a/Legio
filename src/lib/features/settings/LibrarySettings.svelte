<script lang="ts" module>
  import { SvelteMap } from "svelte/reactivity";

  import { hiddenSteamGames } from "../../stores/games";
  import { notifyResourceErrors } from "../../stores/resource-notifications";

  notifyResourceErrors(hiddenSteamGames, "Impossibile leggere i giochi Steam nascosti.");
  const warnings = new SvelteMap<string, string>();
</script>

<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { onMount } from "svelte";
  import { language, t } from "../../i18n";
  import { repairGameLibrary, type GameLibrary } from "../../services/game-libraries";
  import { diskUsageDialogOpen, libraryUsage, requestDiskUsage, watchDiskUsage } from "../../stores/disk-usage";
  import { gameLibraries, pickAndAddLibrary } from "../../stores/game-libraries";
  import { restoreSteamGame } from "../../stores/games";
  import { libraryView, previewLibraryView, updateLibraryView } from "../../stores/library-ui";
  import type { LibrarySortKey, LibraryViewPreferences } from "../../services/local-state";
  import contract from "../../services/settings-contract.json";
  import { toMessage } from "../../utils/errors";
  import SettingsGroup from "../../components/ui/SettingsGroup.svelte";
  import SettingsRow from "../../components/ui/SettingsRow.svelte";
  import SelectField from "../../components/ui/SelectField.svelte";
  import IconButton from "../../components/ui/IconButton.svelte";
  import Slider from "../../components/ui/Slider.svelte";
  import Button from "../../components/ui/Button.svelte";
  import CopyButton from "../../components/ui/CopyButton.svelte";
  import Badge from "../../components/ui/Badge.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import { formatLibraryDetails } from "../library/library-details";
  import { sortLabel } from "../library/library-labels";
  import { defaultDescending } from "../library/library-organize";
  import LibraryUsageBar from "./LibraryUsageBar.svelte";
  import RemoveLibraryDialog from "./RemoveLibraryDialog.svelte";

  let pending = $state(false);
  let restoringId = $state<string | null>(null);
  let removing = $state<GameLibrary | null>(null);
  const coverScale = contract.limits.libraryCoverScale;
  const sortKeys: LibrarySortKey[] = ["name", "playtime", "lastPlayed", "added", "origin"];
  onMount(() => {
    void gameLibraries.reload();
    void hiddenSteamGames.load();
    const stop = watchDiskUsage(true);
    void requestDiskUsage();
    return stop;
  });

  async function restore(id: string): Promise<void> {
    restoringId = id;
    try { await restoreSteamGame(id); showToast(t("Gioco Steam ripristinato.", $language), "success"); }
    catch (cause) { showToast(t("Impossibile ripristinare il gioco Steam.", $language), "error", { detail: toMessage(cause) }); }
    finally { restoringId = null; }
  }

  async function addLibrary(): Promise<void> {
    pending = true;
    try { if (await pickAndAddLibrary() !== null) showToast(t("Libreria aggiunta.", $language), "success"); }
    catch (cause) { showToast(t("Impossibile aggiungere la libreria.", $language), "error", { detail: toMessage(cause) }); }
    finally { pending = false; }
  }

  function changeView(changes: Partial<LibraryViewPreferences>): void {
    updateLibraryView(changes).catch((cause: unknown) => { showToast(t("Impossibile salvare la vista della libreria.", $language), "error", { detail: toMessage(cause) }); });
  }

  $effect(() => {
    const { data, status } = $gameLibraries;
    if (status !== "ready") return;
    for (const id of warnings.keys()) {
      if (!data.some((library) => library.id === id && library.warning)) warnings.delete(id);
    }
    for (const library of data) {
      if (library.warning && warnings.get(library.id) !== library.warning) {
        warnings.set(library.id, library.warning);
        showToast(t("Catalogo della libreria: {0}", $language, [library.root]), "warning", { detail: library.warning });
      }
    }
  });

  async function repair(library: GameLibrary): Promise<void> {
    pending = true;
    try { await repairGameLibrary(library.root); await gameLibraries.reload(); showToast(t("Catalogo riparato.", $language), "success"); }
    catch (cause) { showToast(t("Impossibile riparare il catalogo.", $language), "error", { detail: toMessage(cause) }); }
    finally { pending = false; }
  }
</script>

<SettingsGroup icon="library" title={t("Librerie dei giochi", $language)}>
  <p class="text-sm text-legio-fg-muted">{t("Le librerie sono le cartelle in cui Legio installa i giochi; a ogni download scegli quella da usare. Aggiungendo una cartella, Legio crea al suo interno la sottocartella Legio. Se la cartella contiene già un catalogo library.ldf, i suoi giochi vengono importati.", $language)}</p>
  {#each $gameLibraries.data as library (library.id)}
    {@const usage = $libraryUsage.data.find(entry => entry.libraryId === library.id)}
    <div class="flex flex-col gap-2 rounded-control bg-legio-fill p-3">
      <div class="flex flex-wrap items-center gap-3">
        <span class="shrink-0 text-legio-fg-muted"><Icon name="folder" /></span>
        <div class="flex min-w-0 flex-1 flex-col gap-0.5">
          <div class="flex min-w-0 items-center gap-2">
            <div class="flex items-start gap-2"><p class="min-w-0 flex-1 select-text break-all text-sm text-legio-fg" data-selectable>{library.root}</p><CopyButton text={library.root} size="inline-sm" label={t("Copia il percorso", $language)} /></div>
            {#if library.isDefault}<Badge title={t("Predefinita", $language)} />{/if}
          </div>
          <p class="text-xs text-legio-fg-muted">{formatLibraryDetails(library, $language)}</p>
        </div>
        {#if !library.isDefault}
          <Button label={t("Rimuovi...", $language)} variant="danger-soft" size="sm" disabled={pending} onClick={() => (removing = library)} />
        {/if}
      </div>
      {#if usage !== undefined}<LibraryUsageBar {usage} />{/if}
      {#if library.warning}
        <p class="text-xs text-legio-fg-muted">{t("La riparazione conserva una copia del catalogo e lo ricostruisce dai dati locali.", $language)}</p>
        <div><Button label={t("Ripara catalogo", $language)} variant="secondary" disabled={pending} onClick={() => void repair(library)} /></div>
      {/if}
    </div>
  {/each}
  <div class="flex flex-wrap gap-2">
    <Button label={t("Aggiungi libreria...", $language)} variant="secondary" disabled={pending} onClick={() => void addLibrary()}>
      <Icon name="plus" />
    </Button>
    <Button label={t("Cosa occupa spazio", $language)} variant="secondary" onClick={() => diskUsageDialogOpen.set(true)}>
      <Icon name="folder" />
    </Button>
  </div>
</SettingsGroup>

{#if removing !== null}
  <RemoveLibraryDialog library={removing} onClose={() => (removing = null)} />
{/if}

<SettingsGroup icon="grid" title={t("Come mostrare la libreria", $language)}>
  <SettingsRow label={t("Ordina per", $language)}>
    <div class="flex items-center gap-1">
      <SelectField
        id="library-sort"
        label={t("Ordina per", $language)}
        labelHidden
        borderless
        class="w-48"
        value={$libraryView.sort}
        options={sortKeys.map((key) => ({ value: key, label: sortLabel(key, $language) }))}
        onChange={(value) => { if (value !== $libraryView.sort) changeView({ sort: value, descending: defaultDescending(value) }); }}
      />
      <IconButton
        size="md"
        label={$libraryView.descending ? t("Ordine decrescente", $language) : t("Ordine crescente", $language)}
        title={$libraryView.descending ? t("Ordine decrescente", $language) : t("Ordine crescente", $language)}
        onClick={() => changeView({ descending: !$libraryView.descending })}
      >
        <Icon name={$libraryView.descending ? "sort-descending" : "sort-ascending"} />
      </IconButton>
    </div>
  </SettingsRow>
  <SettingsRow label={t("Dimensione copertine", $language)} description={t("Vale per la griglia.", $language)}>
    <Slider
      label={t("Dimensione copertine", $language)}
      class="w-48"
      min={coverScale.min}
      max={coverScale.max}
      step={10}
      value={$libraryView.coverScale}
      valueText={`${$libraryView.coverScale}%`}
      onInput={(coverScale) => previewLibraryView({ coverScale })}
      onCommit={(coverScale) => changeView({ coverScale })}
    />
  </SettingsRow>
</SettingsGroup>

<SettingsGroup icon="hidden" title={t("Giochi Steam nascosti", $language)}>
  {#if $hiddenSteamGames.data.length === 0}
    <p class="text-sm text-legio-fg-muted">{t("Nessun gioco Steam nascosto.", $language)}</p>
  {:else}
    {#each $hiddenSteamGames.data as game (game.id)}
      <div class="flex flex-wrap items-center justify-between gap-3 rounded-control bg-legio-fill p-3">
        <span class="min-w-0 text-sm text-legio-fg">{game.name}</span>
        <Button label={t("Mostra nella libreria", $language)} variant="secondary" disabled={restoringId !== null} onClick={() => void restore(game.id)} />
      </div>
    {/each}
  {/if}
</SettingsGroup>

<script lang="ts" module>
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import { SvelteSet } from "svelte/reactivity";

  const reportedPanels = new SvelteSet<string>();
</script>

<script lang="ts">
  import { t, language } from "../../i18n";
  import SettingsNavigation from "../../components/ui/SettingsNavigation.svelte";
  import CloseButton from "../../components/ui/CloseButton.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import { settingsCategory } from "../../stores/navigation";
  import GeneralSettings from "./GeneralSettings.svelte";
  import { settingsCategories } from "./settings-categories";
  import { loadSettingsPanel } from "./settings-panels";
  import { appInfo } from "../../stores/app-info";
  import { showToast } from "../../stores/toast";
  import { toMessage } from "../../utils/errors";
  import logo from "../../../assets/logo.png";

  let { onClose, accent }: { onClose: () => void; accent: string } = $props();

  const categories = $derived(settingsCategories($appInfo.data.platform).map((category) => ({ ...category, label: t(category.label, $language) })));

  const requested = $derived($settingsCategory === "sources" ? "libraries" : $settingsCategory);
  const active = $derived(categories.some(category => category.id === requested) ? requested : "general");

  let panelAttempt = $state(0);

  function loadPanel(category: string) {
    return loadSettingsPanel(category).catch((error: unknown) => {
      if (active === category && !reportedPanels.has(category)) {
        reportedPanels.add(category);
        showToast(t("Impossibile caricare la sezione delle impostazioni.", $language), "error", {
          detail: toMessage(error),
          onRetry: () => { if (active === category) retryPanel(); },
        });
      }
      throw error;
    });
  }

  function retryPanel(): void {
    reportedPanels.delete(active);
    panelAttempt += 1;
  }

</script>

<Dialog open title={t("Impostazioni", $language)} size="large" flush {onClose}>
  {#snippet actions(close)}
    <CloseButton label={t("Chiudi le impostazioni", $language)} onClick={close} />
  {/snippet}

  <div class="flex min-h-0 flex-1 flex-col @min-[38rem]/dialog:flex-row">
    <SettingsNavigation {categories} selected={active} label={t("Categorie delle impostazioni", $language)} onSelect={id => settingsCategory.set(id)}>
      {#snippet footer()}
        <div class="flex items-center gap-2 px-3 py-2">
          <img src={logo} alt="" class="size-8 shrink-0 rounded-control" />
          <div class="flex min-w-0 flex-col leading-tight">
            <span class="truncate text-sm font-semibold text-legio-fg">Legio</span>
            {#if $appInfo.data.version !== ""}<span class="truncate text-xs text-legio-fg-muted">v.{$appInfo.data.version}</span>{/if}
          </div>
        </div>
      {/snippet}
    </SettingsNavigation>

    {#key active}
      <div class="min-w-0 flex-1 overflow-y-auto overscroll-contain p-4 lg:p-6">
        <h2 class="mb-rhythm-row hidden text-lg font-semibold text-legio-fg @min-[38rem]/dialog:block">{categories.find(category => category.id === active)?.label}</h2>
        {#if active === "general"}
          <GeneralSettings />
        {:else}
          {#key panelAttempt}
            {#await loadPanel(active)}
              <div
                class="flex h-full min-h-[12rem] items-center justify-center p-8 text-sm text-legio-fg-muted"
                role="status"
                aria-live="polite"
              >
                {t("Caricamento...", $language)}
              </div>
            {:then loaded}
              {#if loaded.kind === "appearance"}
                {@const ThemePanel = loaded.component}
                <ThemePanel {accent} />
              {:else if loaded.kind === "advanced"}
                {@const AdvancedPanel = loaded.advanced}
                {@const ModCachePanel = loaded.modCache}
                <div class="flex flex-col gap-rhythm-group">
                  <AdvancedPanel />
                  <ModCachePanel />
                </div>
              {:else}
                {@const Panel = loaded.component}
                <Panel />
              {/if}
            {:catch}
              <div
                class="flex h-full min-h-[12rem] flex-col items-center justify-center gap-3 p-8 text-center"
              >
                <StateBlock status="error" errorMessage={t("Non è stato possibile caricare questa sezione delle impostazioni.", $language)} onRetry={retryPanel} />
              </div>
            {/await}
          {/key}
        {/if}
      </div>
    {/key}
  </div>
</Dialog>

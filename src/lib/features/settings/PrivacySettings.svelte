<script lang="ts">
  import { t, language } from "../../i18n";
  import { defaultSettings, settings, updateSettings } from "../../stores/settings";
  import { toMessage } from "../../utils/errors";
  import ResetSetting from "../../components/ui/ResetSetting.svelte";
  import SettingsGroup from "../../components/ui/SettingsGroup.svelte";
  import SettingsRow from "../../components/ui/SettingsRow.svelte";
  import Toggle from "../../components/ui/Toggle.svelte";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import { isNetworkSwitchOn, networkDestinations, networkSwitchChange, type NetworkDestination } from "./network-destinations";

  let saving = $state(false);
  let error = $state<string | null>(null);

  const kindLabel = { essential: "Necessario", "on-demand": "Solo se usi la funzione" } as const;

  async function change(destination: NetworkDestination, enabled: boolean): Promise<void> {
    if (!destination.switch) return;
    saving = true;
    error = null;
    try {
      await updateSettings(networkSwitchChange(destination.switch, enabled));
    } catch (cause) {
      error = toMessage(cause);
    } finally {
      saving = false;
    }
  }
</script>

<section class="flex flex-col gap-rhythm-group">
  <p class="text-sm text-legio-fg">{t("Ecco gli indirizzi che Legio contatta e perché. Legio non invia telemetria né statistiche d'uso.", $language)}</p>
  {#if error}<ErrorBanner message={error} />{/if}
  {#each networkDestinations as destination (destination.id)}
    <SettingsGroup icon="globe" title={t(destination.name, $language)}>
      <SettingsRow label={t(destination.purpose, $language)} description={t(destination.hosts, $language)}>
        {#if destination.switch}
          {@const name = destination.switch}
          {@const enabled = isNetworkSwitchOn($settings.data, name)}
          {@const fallback = isNetworkSwitchOn(defaultSettings, name)}
          <div class="flex items-center gap-2">
            <Toggle label={t(destination.name, $language)} checked={enabled}
              disabled={saving || $settings.status !== "ready"}
              onChange={(next) => void change(destination, next)} />
            <ResetSetting label={t("Ripristina {0}", $language, [t(destination.name, $language)])}
              disabled={saving || $settings.status !== "ready" || enabled === fallback}
              onClick={() => void change(destination, fallback)} />
          </div>
        {:else if destination.kind !== "switch"}
          <span class="text-xs text-legio-fg-muted">{t(kindLabel[destination.kind], $language)}</span>
        {/if}
      </SettingsRow>
      <p class="text-xs text-legio-fg-muted">{t("Quando:", $language)} {t(destination.when, $language)}</p>
      <p class="text-xs text-legio-fg-muted">{t("Dati inviati:", $language)} {t(destination.sends, $language)}</p>
    </SettingsGroup>
  {/each}
</section>

<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { t, language } from "../../i18n";
  import { settings, updateSettings } from "../../stores/settings";
  import { toMessage } from "../../utils/errors";
  import SettingsGroup from "../../components/ui/SettingsGroup.svelte";
  import Toggle from "../../components/ui/Toggle.svelte";

  let saving = $state(false);

  async function save(enabled: boolean): Promise<void> {
    saving = true;
    try {
      await updateSettings({ discordPresence: { enabled } });
    } catch (cause) {
      showToast(t("Impossibile salvare le impostazioni.", $language), "error", { detail: toMessage(cause) });
    } finally {
      saving = false;
    }
  }
</script>

<SettingsGroup title="Discord Rich Presence">
  <Toggle label={t("Mostra la tua attività su Discord", $language)}
    checked={$settings.data.discordPresence.enabled}
    disabled={saving || $settings.status !== "ready"}
    onChange={(enabled) => void save(enabled)} />
  <p class="text-xs text-legio-fg-subtle">{t("Condivide il nome del gioco e il tempo della sessione. Richiede Discord desktop aperto e la condivisione dell'attività abilitata su Discord.", $language)}</p>
</SettingsGroup>

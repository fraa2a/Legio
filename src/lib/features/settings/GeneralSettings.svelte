<script lang="ts">
  import DiscordPresenceSettings from "./DiscordPresenceSettings.svelte";
  import ThunderstoreLinkSettings from "./ThunderstoreLinkSettings.svelte";
  import SteamGridDbSettings from "./SteamGridDbSettings.svelte";
  import { t, language } from "../../i18n";
  import ErrorBanner from "../../components/ui/ErrorBanner.svelte";
  import SelectField from "../../components/ui/SelectField.svelte";
  import SettingsGroup from "../../components/ui/SettingsGroup.svelte";
  import ToggleSetting from "../../components/ui/ToggleSetting.svelte";
  import ResetSetting from "../../components/ui/ResetSetting.svelte";
  import Button from "../../components/ui/Button.svelte";
  import type { Settings } from "../../services/local-state";
  import { closeSettings } from "../../stores/navigation";
  import { defaultSettings, settings, settingsError, updateSettings } from "../../stores/settings";
  import { openReleaseNotes } from "../../stores/update-notes";
  import { toMessage } from "../../utils/errors";
  import { checkForAppUpdate, installAppUpdate, updateState } from "../../services/app-updater";

  let candidateChanged = $state(false);

  async function install(version: string | null): Promise<void> {
    if (version === null) return;
    candidateChanged = await installAppUpdate(version) === "changed";
  }

  const behaviors: { key: keyof Settings; label: string }[] = $derived([
    { key: "closeToTray", label: t("Riduci nell'area di notifica alla chiusura", $language) },
    { key: "hideOnGameStart", label: t("Nascondi Legio nell'area di notifica quando avvii un gioco", $language) },
    { key: "launchOnSystemStart", label: t("Avvia Legio all'accesso al sistema", $language) },
    { key: "launchMinimized", label: t("Avvia Legio ridotto nell'area di notifica", $language) },
    { key: "launchInLibrary", label: t("Apri Legio sulla Libreria", $language) },
  ]);

  async function selectLanguage(value: string): Promise<void> {
    if (value !== "system" && value !== "it" && value !== "en") return;
    await update({ language: value });
  }

  async function update(changes: Partial<Settings>): Promise<boolean> {
    settingsError.set(null);
    try {
      await updateSettings(changes);
      if (changes.onboardingCompleted === false) closeSettings();
      return true;
    } catch (error) {
      settingsError.set(toMessage(error));
      return false;
    }
  }


</script>

<section class="flex flex-col gap-rhythm-group">
  {#if $settingsError}
    <ErrorBanner message={t("Impossibile salvare le impostazioni.", $language)} detail={$settingsError} />
  {/if}

  <SettingsGroup icon="translate" title={t("Lingua", $language)}>
    <div class="flex items-end gap-2"><div class="min-w-0 flex-1"><SelectField id="ui-language" label={t("Lingua dell'interfaccia", $language)} value={$settings.data.language}
      options={[{ value: "system", label: t("Sistema", $language) }, { value: "it", label: "Italiano" }, { value: "en", label: "English" }]}
      borderless onChange={(value) => void selectLanguage(value)} /></div>
      <ResetSetting label={t("Ripristina lingua", $language)} disabled={$settings.data.language === defaultSettings.language} onClick={() => void update({ language: defaultSettings.language })} />
    </div>
  </SettingsGroup>
  <SettingsGroup icon="power" title={t("Comportamento", $language)}>
    {#each behaviors as option (option.key)}
      <ToggleSetting label={option.label} checked={Boolean($settings.data[option.key])}
        defaultValue={Boolean(defaultSettings[option.key])}
        disabled={option.key === "launchMinimized" && !$settings.data.launchOnSystemStart}
        onChange={(checked) => void update({ [option.key]: checked })} />
    {/each}
  </SettingsGroup>

  <DiscordPresenceSettings />

  <ThunderstoreLinkSettings />

  <SteamGridDbSettings />



  <SettingsGroup title={t("Configurazione iniziale", $language)}>
    <Button label={t("Ripeti configurazione iniziale", $language)} variant="secondary" onClick={() => void update({ onboardingCompleted: false })} />
  </SettingsGroup>

  <SettingsGroup icon="update" title={t("Aggiornamenti", $language)}>
    <div class="flex flex-wrap items-center gap-3">
      <Button label={$updateState.checking ? t("Controllo...", $language) : t("Controlla aggiornamenti", $language)} variant="secondary" disabled={$updateState.checking || $updateState.installing} onClick={() => { candidateChanged = false; void checkForAppUpdate(); }} />
      {#if $updateState.version}
        <span class="text-sm text-legio-fg">{t("Versione {0} disponibile.", $language, [$updateState.version])}{#if $updateState.aur} {t("Aggiorna tramite AUR.", $language)}{/if}</span>
        {#if $updateState.notes !== null}
          <Button label={t("Cosa c'è di nuovo", $language)} variant="secondary" onClick={() => openReleaseNotes({ version: $updateState.version ?? "", notes: $updateState.notes ?? "" })} />
        {/if}
        {#if !$updateState.aur}
          <Button label={$updateState.installing ? t("Installazione...", $language) : t("Installa e riavvia", $language)} disabled={$updateState.installing} onClick={() => void install($updateState.version)} />
        {/if}
      {:else if $updateState.unavailable}
        <span class="text-sm text-legio-fg-muted">{t("Nessun aggiornamento automatico disponibile per questa piattaforma.", $language)}</span>
      {:else if $updateState.checked}
        <span class="text-sm text-legio-fg">{t("Legio è aggiornato.", $language)}</span>
      {/if}
    </div>
    {#if !$updateState.aur}
      <ToggleSetting label={t("Ricevi versioni di anteprima", $language)} checked={$settings.data.previewUpdates} defaultValue={defaultSettings.previewUpdates}
        disabled={$settings.status !== "ready"} onChange={(checked) => void update({ previewUpdates: checked })} />
    {/if}
    {#if candidateChanged}<p role="status" class="text-sm text-legio-fg-muted">{$updateState.version ? t("La versione disponibile è cambiata. Controllala prima di installare.", $language) : t("L'aggiornamento non è più disponibile.", $language)}</p>{/if}
    {#if $updateState.error}<ErrorBanner message={$updateState.error} />{/if}
  </SettingsGroup>
</section>

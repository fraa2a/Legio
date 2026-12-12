<script lang="ts">
  import { language, t } from "../../i18n";
  import SettingsRow from "./SettingsRow.svelte";
  import Toggle from "./Toggle.svelte";
  import ResetSetting from "./ResetSetting.svelte";
  let { label: settingLabel, checked, defaultValue = false, disabled = false, onChange }: {
    label: string; checked: boolean; defaultValue?: boolean; disabled?: boolean;
    onChange: (value: boolean) => void;
  } = $props();
</script>

<SettingsRow>
  {#snippet label()}
    <Toggle label={settingLabel} {checked} {disabled} {onChange} />
  {/snippet}
  <ResetSetting label={t("Ripristina {0}", $language, [settingLabel])} disabled={disabled || checked === defaultValue} onClick={() => onChange(defaultValue)} />
</SettingsRow>

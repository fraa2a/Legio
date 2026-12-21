<script lang="ts">
  import { t, language } from "../../i18n";
  import Button from "../../components/ui/Button.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import { maxCollectionNameLength } from "../../services/library-organization";

  let {
    id,
    disabled = false,
    onCreate,
  }: {
    id: string;
    disabled?: boolean;
    onCreate: (name: string) => Promise<boolean>;
  } = $props();

  let name = $state("");

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (!name.trim() || disabled) return;
    if (await onCreate(name)) name = "";
  }
</script>

<form class="flex items-end gap-2" onsubmit={(event) => void submit(event)}>
  <TextField {id} class="min-w-0 flex-1" label={t("Nuova raccolta", $language)} bind:value={name} maxlength={maxCollectionNameLength} {disabled} />
  <Button type="submit" label={t("Crea", $language)} variant="secondary" disabled={disabled || name.trim() === ""} />
</form>

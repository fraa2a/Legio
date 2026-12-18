<script lang="ts">
  import { untrack } from "svelte";
  import { t, language } from "../../i18n";
  import Button from "../../components/ui/Button.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import TextField from "../../components/ui/TextField.svelte";
  import type { ModProfile } from "../../services/modding";
  import { maxProfileNameLength, profileNameError } from "./modding-model";
  import { showToast } from "../../stores/toast";
  import { showModdingFailure } from "./modding-feedback";

  let {
    open,
    title,
    confirmLabel,
    initialName = "",
    profiles,
    exceptId = null,
    onClose,
    onSubmit,
  }: {
    open: boolean;
    title: string;
    confirmLabel: string;
    initialName?: string;
    profiles: readonly ModProfile[];
    exceptId?: string | null;
    onClose: () => void;
    onSubmit: (name: string) => Promise<void>;
  } = $props();

  let name = $state("");
  let touched = $state(false);
  let pending = $state(false);

  const validation = $derived(profileNameError(name, profiles, $language, exceptId));

  $effect(() => {
    if (!open) return;
    name = untrack(() => initialName);
    touched = false;
  });

  function validate(): void {
    touched = true;
    if (validation !== null) showToast(validation, "error");
  }

  async function submit(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (pending) return;
    validate();
    if (validation !== null) return;
    pending = true;
    try {
      await onSubmit(name.trim());
      onClose();
    } catch (cause) {
      showModdingFailure(cause, $language);
    } finally {
      pending = false;
    }
  }
</script>

<Dialog {open} {title} dismissible={!pending} {onClose}>
  {#snippet children(close)}
    <form class="flex flex-col gap-6" onsubmit={(event) => void submit(event)}>
      <TextField
        id="mod-profile-name"
        label={t("Nome del profilo", $language)}
        bind:value={name}
        onblur={validate}
        disabled={pending}
        hint={t("Al massimo {0} caratteri.", $language, [maxProfileNameLength])}
        aria-invalid={touched && validation !== null}
      />
      <div class="flex justify-end gap-2">
        <Button label={t("Annulla", $language)} variant="secondary" disabled={pending} onClick={close} />
        <Button type="submit" label={confirmLabel} disabled={pending} />
      </div>
    </form>
  {/snippet}
</Dialog>

<script lang="ts">
  import { t, language } from "../../i18n";
  import Button from "../../components/ui/Button.svelte";
  import Dialog from "../../components/ui/Dialog.svelte";
  import SelectField from "../../components/ui/SelectField.svelte";
  import Toggle from "../../components/ui/Toggle.svelte";
  import type { PlayStatus } from "../../services/library-organization";
  import { addCollection, libraryOrganization, setCollections, setPlayStatus } from "../../stores/library-organization";
  import { createDialogAction } from "../../utils/dialog-action.svelte.js";
  import CreateCollectionForm from "./CreateCollectionForm.svelte";
  import { collectionMembership } from "./library-organize";
  import { playStatusOptions } from "./library-labels";

  let { name, gameIds, playStatus, onClose }: { name: string; gameIds: string[]; playStatus: PlayStatus; onClose: () => void } = $props();

  const action = createDialogAction();
  const collections = $derived($libraryOrganization.data.collections);
  const selected = $derived.by(() => {
    const membership = collectionMembership(collections);
    return new Set(gameIds.flatMap((id) => [...(membership.get(id) ?? [])]));
  });

  function toggle(id: string, member: boolean): Promise<boolean> {
    const next = [...selected].filter((item) => item !== id);
    if (member) next.push(id);
    return action.run(() => setCollections(gameIds, next));
  }

  function create(collectionName: string): Promise<boolean> {
    return action.run(async () => { await addCollection(collectionName, gameIds); });
  }
</script>

<Dialog open title={t("Organizza {0}", $language, [name])} dismissible={!action.pending} {onClose}>
  {#snippet children(dismiss)}
    <SelectField
      id="organize-status"
      label={t("Stato", $language)}
      value={playStatus}
      options={playStatusOptions($language)}
      disabled={action.pending}
      onChange={(value) => void action.run(() => setPlayStatus(gameIds, value))}
    />
    <fieldset class="flex flex-col gap-2" disabled={action.pending}>
      <legend class="mb-2 text-sm font-semibold text-legio-fg">{t("Raccolte", $language)}</legend>
      {#each collections as collection (collection.id)}
        <Toggle label={collection.name} checked={selected.has(collection.id)} disabled={action.pending} onChange={(checked) => void toggle(collection.id, checked)} />
      {:else}
        <p class="text-sm text-legio-fg-muted">{t("Nessuna raccolta. Creane una qui sotto.", $language)}</p>
      {/each}
    </fieldset>
    <CreateCollectionForm id="organize-new-collection" disabled={action.pending} onCreate={create} />

    <div class="flex justify-end">
      <Button label={t("Fine", $language)} disabled={action.pending} onClick={dismiss} />
    </div>
  {/snippet}
</Dialog>

<script lang="ts">
  import { onMount } from "svelte";
  import { t, language } from "../../i18n";
  import Button from "../../components/ui/Button.svelte";
  import ConfirmDialog from "../../components/ui/ConfirmDialog.svelte";
  import SettingsGroup from "../../components/ui/SettingsGroup.svelte";
  import SettingsRow from "../../components/ui/SettingsRow.svelte";
  import Skeleton from "../../components/ui/Skeleton.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import { clearModCache, getModCacheUsage, type ModCacheUsage } from "../../services/modding";
  import { resetCatalogs } from "../../stores/modding";
  import { showToast } from "../../stores/toast";
  import { toMessage } from "../../utils/errors";
  import { formatBytes } from "../../utils/format";
  import { cacheRows, clearedMessage, describeToolsError, type CacheRow } from "./mod-tools-model";

  let loadFailed = $state(false);
  let usage = $state<ModCacheUsage | null>(null);
  let target = $state<CacheRow | null>(null);
  let clearing = $state(false);

  const rows = $derived(usage === null ? [] : cacheRows(usage, $language));

  async function loadUsage(): Promise<void> {
    loadFailed = false;
    try {
      usage = await getModCacheUsage();
    } catch (error) {
      loadFailed = true;
      showToast(describeToolsError(toMessage(error), $language), "error", { detail: toMessage(error), onRetry: () => void loadUsage() });
    }
  }

  onMount(() => void loadUsage());

  function ask(row: CacheRow): void {
    target = row;
  }

  async function confirm(): Promise<void> {
    const row = target;
    if (row === null || clearing) return;
    clearing = true;
    try {
      await clearModCache(row.kind);
      if (row.kind === "catalog") resetCatalogs();
      target = null;
      showToast(clearedMessage(row.kind, $language), "success");
      await loadUsage();
    } catch (error) {
      showToast(describeToolsError(toMessage(error), $language), "error", { detail: toMessage(error) });
    } finally {
      clearing = false;
    }
  }
</script>

<SettingsGroup icon="mods" title={t("Mod", $language)}>
  {#if !loadFailed || usage !== null}
    {#each rows as row (row.kind)}
      <SettingsRow label="{row.title} · {formatBytes(row.bytes, $language)}" description={row.description}>
        <Button label={t("Elimina", $language)} variant="danger-soft" size="sm" disabled={row.bytes === 0} onClick={() => ask(row)} />
      </SettingsRow>
    {:else}
      <div class="flex flex-col gap-rhythm-row" role="status" aria-busy="true">
        <span class="sr-only">{t("Caricamento...", $language)}</span>
        {#each [0, 1, 2] as placeholder (placeholder)}<Skeleton class="h-10" />{/each}
      </div>
    {/each}
  {:else}
    <StateBlock status="error" errorMessage={t("Impossibile leggere lo spazio occupato dalle mod.", $language)} onRetry={() => void loadUsage()} />
  {/if}
</SettingsGroup>

<ConfirmDialog
  open={target !== null}
  title={target?.title ?? ""}
  message={target?.confirmMessage}
  confirmLabel={clearing ? t("Eliminazione...", $language) : t("Elimina", $language)}
  tone="danger"
  pending={clearing}
  onConfirm={() => void confirm()}
  onClose={() => (target = null)}
/>

<script module lang="ts">
  import { t, type Language } from "../../i18n";
  import type { GameLaunchState } from "../../services/steam-accounts";

  type Status = GameLaunchState["status"];

  export function launchLabel(status: Status, selected: Language): string | null {
    if (status === "idle") return null;
    return status === "running" ? t("In esecuzione", selected) : t("Avvio in corso", selected);
  }
</script>

<script lang="ts">
  import { language } from "../../i18n";
  import Badge from "../../components/ui/Badge.svelte";

  let { status, hasUpdate }: { status: Status; hasUpdate: boolean } = $props();
  const label = $derived(launchLabel(status, $language));
</script>

{#if label}
  <Badge overlay tone={status === "running" ? "success" : "warning"} title={label} />
{/if}
{#if hasUpdate}
  <Badge overlay tone="info" title={t("Aggiornamento disponibile", $language)} />
{/if}

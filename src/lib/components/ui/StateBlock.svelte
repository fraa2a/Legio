<script lang="ts">
  import type { Snippet } from "svelte";
  import { t, language } from "../../i18n";
  import type { LoadStatus } from "../../stores/resource";
  import Button from "./Button.svelte";
  import EmptyState from "./EmptyState.svelte";
  import type { IconName } from "./Icon.svelte";
  import Skeleton from "./Skeleton.svelte";
  import Spinner from "./Spinner.svelte";

  let {
    status,
    hasData = false,
    loadingMessage = t("Caricamento...", $language),
    loadingContent,
    skeletonRows = 0,
    skeletonClass = "h-24",
    emptyMessage,
    emptyIcon,
    errorMessage,
    onRetry,
  }: {
    status: LoadStatus;
    hasData?: boolean;
    loadingMessage?: string;
    loadingContent?: Snippet;
    skeletonRows?: number;
    skeletonClass?: string;
    emptyMessage?: string;
    emptyIcon?: IconName;
    // Shown in place of missing content; the technical detail stays in the notification.
    errorMessage?: string;
    onRetry?: () => void;
  } = $props();
</script>

{#if status === "loading" && !hasData && (loadingContent || skeletonRows > 0)}
  <div class="flex flex-col gap-2" role="status" aria-busy="true">
    <span class="sr-only">{loadingMessage}</span>
    {#if loadingContent}
      {@render loadingContent()}
    {:else}
      {#each Array.from({ length: skeletonRows }, (_, row) => row) as row (row)}<Skeleton class={skeletonClass} />{/each}
    {/if}
  </div>
{:else if status === "loading" && !hasData}
  <div
    class="flex items-center gap-3 rounded-card bg-legio-fill p-inset-compact text-legio-fg"
    role="status"
  >
    <Spinner />
    {loadingMessage}
  </div>
{:else if status === "empty" && emptyMessage}
  <EmptyState icon={emptyIcon} description={emptyMessage} />
{:else if status === "error" && !hasData && errorMessage}
  <EmptyState icon="warning" description={errorMessage}>
    {#if onRetry}<Button label={t("Riprova", $language)} variant="secondary" onClick={onRetry} />{/if}
  </EmptyState>
{/if}

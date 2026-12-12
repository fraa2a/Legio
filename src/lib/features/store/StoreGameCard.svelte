<script lang="ts">
  import { t, language } from "../../i18n";
  import { artworkDemand } from "../../utils/artwork-demand";
  import ArtworkScope from "../../components/ui/ArtworkScope.svelte";
  import Badge from "../../components/ui/Badge.svelte";
  import SteamArtwork from "../library/SteamArtwork.svelte";
  import { steamSummaryLine } from "../library/steam-description";
  import { ensureSteamDetails, steamDetails } from "../../stores/steam-details";
  import { observeVisibility } from "../../utils/visibility";
  import { formatBytes } from "../../utils/format";
  import { availabilityMeta, type SourceStatus } from "./source-status";

  let {
    steamAppId,
    name: catalogName,
    status,
    onOpen,
  }: {
    steamAppId: number;
    name: string;
    status: SourceStatus;
    onOpen: () => void;
  } = $props();

  const demand = artworkDemand();
  let row: HTMLLIElement | undefined = $state();
  let visible = $state(false);
  const detailsState = $derived($steamDetails[steamAppId] ?? null);
  const name = $derived(detailsState?.details?.name ?? catalogName);
  const availabilityId = $props.id();
  const entry = $derived(status.entry);
  const meta = $derived(availabilityMeta[status.availability]);
  const summary = $derived(steamSummaryLine(detailsState?.details?.shortDescription ?? null));

  $effect(() => {
    return observeVisibility(row, (value = true) => (visible = value), false);
  });

  $effect(() => {
    void $language;
    if (visible && demand()) return ensureSteamDetails(steamAppId);
  });
</script>

<ArtworkScope active={visible}>
  <li bind:this={row} class="tile @container legio-glass group relative overflow-hidden rounded-card">
    <div
      class="legio-artwork-zoom absolute inset-0"
      aria-hidden="true"
    >
      {#if visible}
        <SteamArtwork
          {steamAppId}
          asset="hero_blur"
          caption={false}
          alt=""
          class="size-full scale-110 object-cover opacity-45 light:opacity-55"
        >
          {#snippet placeholder()}<span class="size-full"></span>{/snippet}
        </SteamArtwork>
      {/if}
    </div>
    <div
      class="absolute inset-0 bg-gradient-to-r from-zinc-950/40 via-zinc-950/70 to-zinc-950/90 light:from-white/60 light:via-white/85 light:to-white/95"
      aria-hidden="true"
    ></div>
    <button
      type="button"
      data-store-game-id={steamAppId}
      class="relative flex min-h-28 w-full items-stretch text-start transition-colors hover:bg-legio-fill focus-visible:-outline-offset-2 sm:min-h-32"
      aria-label={t("Dettagli di {0} nello Store", $language, [name])}
      aria-describedby={availabilityId}
      onclick={onOpen}
    >
      <div class="relative w-1/4 shrink-0 overflow-hidden bg-legio-fill @min-[42rem]:w-56 @min-[58rem]:w-72">
        {#if visible}
          <SteamArtwork
            {steamAppId}
            asset="header"
            caption={false}
            alt={t("Copertina di {0}", $language, [name])}
            class="absolute inset-0 size-full object-cover"
          >
            {#snippet placeholder()}
              <span class="absolute inset-0 flex size-full items-center justify-center bg-gradient-to-br from-zinc-700 to-zinc-900 text-3xl font-semibold text-legio-fg-muted light:from-zinc-300 light:to-zinc-100">{name.slice(0, 1)}</span>
            {/snippet}
          </SteamArtwork>
        {:else}
          <span class="absolute inset-0 flex size-full items-center justify-center bg-gradient-to-br from-zinc-700 to-zinc-900 text-3xl font-semibold text-legio-fg-muted light:from-zinc-300 light:to-zinc-100">{name.slice(0, 1)}</span>
        {/if}
      </div>
      <div class="flex min-w-0 flex-1 flex-wrap items-center justify-between gap-x-4 gap-y-1 py-3 pe-3 ps-4 sm:pe-4">
        <div class="flex min-w-0 flex-1 basis-48 flex-col justify-center gap-1">
          <span class="legio-section-title">{name}</span>
          <span class="line-clamp-2 min-h-4 max-w-prose text-xs leading-4 text-legio-fg-muted [overflow-wrap:anywhere]">{summary ?? ""}</span>
        </div>
        <div class="flex min-w-0 max-w-full flex-col items-start gap-1.5 @min-[42rem]:items-end">
          {#if entry !== null}
            <span
              class="[overflow-wrap:anywhere] text-xs tabular-nums text-legio-fg-muted"
              title="{t("Versione {0}", $language, [entry.release.version])} · {entry.download.sizeBytes == null ? t("Dimensione sconosciuta", $language) : formatBytes(entry.download.sizeBytes, $language)}"
            >
              {entry.release.version} · {entry.download.sizeBytes == null ? t("Dimensione sconosciuta", $language) : formatBytes(entry.download.sizeBytes, $language)}
            </span>
          {/if}
          <span id={availabilityId} class="max-w-full"><Badge tone={meta.tone} title={t(meta.label, $language)} /></span>
        </div>
      </div>
    </button>
  </li>
</ArtworkScope>

<style>
  .tile {
    clip-path: inset(0 round var(--radius-card));
  }
</style>

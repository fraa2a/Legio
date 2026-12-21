<script lang="ts">
  import type { Snippet } from "svelte";
  import type { SteamAssetKind } from "../../services/steam-details";
  import { observeVisibility } from "../../utils/visibility";
  import ArtworkScope from "./ArtworkScope.svelte";
  import SteamArtwork from "../../features/library/SteamArtwork.svelte";

  let {
    steamAppId,
    fallbackTitle,
    portrait = false,
    asset: assetOverride = null,
    desaturated = false,
    class: className = "",
    children,
  }: {
    steamAppId: number | null;
    fallbackTitle?: string;
    portrait?: boolean;
    asset?: SteamAssetKind | null;
    desaturated?: boolean;
    class?: string;
    children: Snippet<[boolean]>;
  } = $props();

  const asset = $derived(assetOverride ?? (portrait ? "library_capsule" : "hero_blur"));
  const fallbackAsset = $derived(portrait || asset === "hero_blur" ? null : "header");

  let tile: HTMLElement | undefined = $state();
  let visible = $state(false);

  $effect(() => {
    return observeVisibility(tile, (value = true) => (visible = value), false);
  });
</script>

<ArtworkScope active={visible}>
  <li
    class="tile group relative flex min-h-max min-w-0 flex-col overflow-hidden rounded-panel bg-legio-fill {portrait ? 'aspect-[2/3]' : 'aspect-[2.14/1]'} {className}"
  >
    <div
      bind:this={tile}
      class="legio-artwork-zoom absolute inset-0 {desaturated ? 'grayscale' : ''}"
    >
      {#if visible && steamAppId !== null}
        <SteamArtwork
          {steamAppId}
          {asset}
          origin="visible"
          {fallbackAsset}
          caption={false}
          class="size-full object-cover"
        >
          {#snippet placeholder()}{@render cover()}{/snippet}
        </SteamArtwork>
      {:else}
        {@render cover()}
      {/if}
    </div>

    <div class="relative flex min-h-0 flex-1 flex-col">
      {@render children(visible)}
    </div>
  </li>
</ArtworkScope>

{#snippet cover()}
  <div
    class="flex size-full items-center justify-center bg-gradient-to-br from-zinc-700/70 to-zinc-900 light:from-zinc-300 light:to-zinc-100"
    aria-hidden="true"
  >
    {#if fallbackTitle}
      <span class="line-clamp-2 px-3 text-center font-medium text-white [overflow-wrap:anywhere] light:text-black">{fallbackTitle}</span>
    {/if}
  </div>
{/snippet}

<style>
  /* The hover zoom promotes the artwork to its own composited layer, and
     WebKitGTK on Hyprland does not apply the card's rounded overflow clip to it.
     The zoomed artwork then leaks into the corners with no overlay on top.
     An explicit clip-path is honoured on the promoted layer, so it restores the
     rounded shape; the card keeps overflow-hidden as the fallback elsewhere. */
  .tile {
    clip-path: inset(0 round var(--radius-panel));
    content-visibility: auto;
    contain-intrinsic-size: auto 18rem;
  }

  .tile::after {
    content: "";
    position: absolute;
    inset: 0;
    pointer-events: none;
    border-radius: inherit;
    outline: 1px solid oklch(1 0 0 / 0.1);
    outline-offset: -1px;
  }

  :global([data-theme="light"]) .tile::after {
    outline-color: oklch(0 0 0 / 0.1);
  }

  @media (forced-colors: active) {
    .tile::after { outline-color: CanvasText; }
  }
</style>

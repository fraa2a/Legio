<script module lang="ts">
  import { SvelteMap } from "svelte/reactivity";

  const picturedCacheNotices = new SvelteMap<number, string>();
</script>

<script lang="ts">
  import { showToast } from "../../stores/toast";
  import { artworkDemand } from "../../utils/artwork-demand";
  import { t, language } from "../../i18n";
  import type { Snippet } from "svelte";
  import { fade } from "svelte/transition";
  import {
    acquireSteamImage,
    steamImageRevision,
    peekSteamImage,
    retainSteamImage,
    subscribeSteamImage,
    type RetainedSteamImage,
    type SteamAssetKind,
  } from "../../services/steam-details";
  import { toMessage } from "../../utils/errors";
  import { fadeDuration } from "../../utils/motion";
  import { artworkDisplayWidth } from "../../stores/artwork-display";
  import { isArtworkCancelled, type ArtworkWork } from "../../services/artwork-work";
  import { logApplicationEvent } from "../../services/application-log";
  import { markStartupCover } from "../../utils/startup-metrics";

  let {
    steamAppId,
    asset,
    fallbackAsset = null,
    index = null,
    screenshotIdentity = undefined,
    origin = undefined,
    full = false,
    alt = "",
    caption = true,
    class: className = "",
    placeholder,
    onLoad,
  }: {
    steamAppId: number;
    asset: SteamAssetKind;
    fallbackAsset?: SteamAssetKind | null;
    index?: number | null;
    screenshotIdentity?: string;
    origin?: ArtworkWork["origin"];
    full?: boolean;
    alt?: string;
    caption?: boolean;
    class?: string;
    placeholder?: Snippet<[boolean]>;
    onLoad?: (image: HTMLImageElement, steamAppId: number) => void;
  } = $props();

  const demand = artworkDemand();
  const request = $derived({ steamAppId, asset, fallbackAsset, index, full, screenshotIdentity, displayWidth: $artworkDisplayWidth });
  let assetRevision = $state(0);
  const cached = $derived.by(() => {
    void assetRevision;
    void $steamImageRevision;
    return peekSteamImage(request);
  });

  let publishedImage = $state.raw<RetainedSteamImage | null>(null);
  let url = $state<string | null>(null);
  let stale = $state(false);
  let warning = $state<string | null>(null);
  let error = $state<string | null>(null);
  let fromCache = $state(false);
  let loadedRequest = $state.raw<typeof request | null>(null);
  let failedUrl = $state<string | null>(null);
  const candidateUrl = $derived(publishedImage?.url ?? (loadedRequest === request ? url : cached?.url ?? null));
  const visibleStale = $derived(publishedImage?.stale ?? stale);
  const visibleWarning = $derived(publishedImage ? publishedImage.cacheWarning : warning);
  $effect(() => {
    if (!caption || (!visibleStale && visibleWarning === null)) return;
    const detail = visibleWarning ?? undefined;
    const message = detail === undefined ? t("Immagine servita dalla cache locale.", $language) : t("Aggiornamento delle immagini Steam non riuscito.", $language);
    if (picturedCacheNotices.get(steamAppId) === (detail ?? message)) return;
    picturedCacheNotices.set(steamAppId, detail ?? message);
    showToast(message, "warning", { detail });
  });

  const displayedUrl = $derived(candidateUrl === failedUrl ? null : candidateUrl);

  function imageLoaded(event: Event): void {
    const image = event.currentTarget as HTMLImageElement;
    if (asset !== "logo" && asset !== "screenshot" && asset !== "client_icon") markStartupCover(image);
    onLoad?.(image, steamAppId);
  }

  function imageFailed(event: Event): void {
    failedUrl = (event.currentTarget as HTMLImageElement).src;
    error = "Artwork display failed";
    logApplicationEvent("warn", "console", `Artwork display failed; asset: ${asset}`);
  }

  $effect(() => {
    if (!demand()) return;
    const current = request;
    const consumer = acquireSteamImage(current, origin ?? (asset === "hero_blur" ? "decorative" : asset === "screenshot" ? "prefetch" : "visible"));
    let cancelled = false;
    loadedRequest = current;
    url = consumer.image?.url ?? null;
    stale = consumer.image?.stale ?? false;
    warning = consumer.image?.cacheWarning ?? null;
    error = null;
    fromCache = consumer.image !== undefined;
    void consumer.promise.then(image => {
      if (cancelled) return;
      url = image.url; stale = image.stale; warning = image.cacheWarning;
    }, failure => { if (!cancelled && !isArtworkCancelled(failure)) error = toMessage(failure); });
    return () => { cancelled = true; consumer.release(); };
  });
  $effect(() => {
    void $steamImageRevision;
    const current = request;
    let retained = retainSteamImage(current);
    publishedImage = retained ?? null;
    const unsubscribe = subscribeSteamImage(current, () => {
      const next = retainSteamImage(current);
      retained?.release();
      retained = next;
      publishedImage = next ?? null;
      assetRevision += 1;
    });
    return () => {
      unsubscribe();
      retained?.release();
      retained = undefined;
    };
  });
</script>

{#if displayedUrl !== null}
  <img draggable="false" src={displayedUrl} {alt} class={className} onerror={imageFailed} onload={imageLoaded} in:fade={{ duration: cached !== undefined || fromCache ? 0 : fadeDuration }} />
{:else if placeholder !== undefined}
  {@render placeholder(error !== null)}
{:else if error !== null || (candidateUrl !== null && candidateUrl === failedUrl)}
  <div class="flex items-center justify-center rounded-control text-xs text-zinc-500 {className}">
    <span aria-hidden="true">{alt.trim().charAt(0).toUpperCase() || "?"}</span>
  </div>
{:else}
  <div class="flex items-center justify-center rounded-control {className}">
    <span role="status" class="sr-only">{t("Caricamento immagine...", $language)}</span>
  </div>
{/if}

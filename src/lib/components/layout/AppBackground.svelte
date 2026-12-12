<script lang="ts">
  import { t } from "../../i18n";
  import { onDestroy } from "svelte";
  import { acquireBackground, type AnimatedBackground as AnimatedBackgroundKind, type BackgroundLease, type DitherSettings, type Season, type StarDensity, type ThemePreset } from "../../services/appearance";
  import AmbientBackground from "./AmbientBackground.svelte";
  import AnimatedBackground from "./AnimatedBackground.svelte";
  import AuroraBackground from "./AuroraBackground.svelte";
  import CanvasBackground from "./CanvasBackground.svelte";
  import DitherBackground from "./DitherBackground.svelte";
  import GrainOverlay from "./GrainOverlay.svelte";
  import { createSeasonalRenderer } from "./seasonal";
  import { createStarfieldRenderer } from "./starfield";
  import { toMessage } from "../../utils/errors";

  let { id, animation, animationOpacity, accent, dither, palette, season = "snow", starDensity = "medium", grain = 0, active = true }: {
    id: string | null;
    animation: AnimatedBackgroundKind;
    animationOpacity: number;
    accent: string;
    dither: DitherSettings;
    palette: ThemePreset;
    season?: Season;
    starDensity?: StarDensity;
    grain?: number;
    active?: boolean;
  } = $props();
  const selectedId = $derived(id);
  let url = $state<string | null>(null);
  let error = $state<string | null>(null);
  let currentLease: BackgroundLease | null = null;

  function clearBackground(): void {
    currentLease?.release();
    currentLease = null;
    url = null;
  }

  $effect(() => {
    const selected = selectedId;
    error = null;
    if (selected === null) {
      clearBackground();
      return;
    }

    const lease = acquireBackground(selected);
    let cancelled = false;
    void lease.promise.then((nextUrl) => {
      if (cancelled) return;
      currentLease?.release();
      currentLease = lease;
      url = nextUrl;
    }, (reason: unknown) => {
      lease.release();
      if (!cancelled) {
        error = toMessage(reason);
        clearBackground();
      }
    });
    return () => {
      cancelled = true;
      // Keep the displayed image leased until its replacement is ready.
      if (currentLease !== lease) lease.release();
    };
  });

  $effect(() => {
    if (url !== null) document.documentElement.style.setProperty("--legio-wallpaper-image", 'url("' + url + '")');
    else document.documentElement.style.removeProperty("--legio-wallpaper-image");
  });

  function imageFailed(event: Event & { currentTarget: Element }): void {
    if (url === null || event.currentTarget.getAttribute("src") !== url) return;
    error = t("Impossibile visualizzare lo sfondo salvato.");
    currentLease?.retire();
    currentLease = null;
    url = null;
  }

  onDestroy(() => {
    document.documentElement.style.removeProperty("--legio-wallpaper-image");
    currentLease?.release();
  });
</script>

<div class="legio-backdrop" aria-hidden="true">
  {#if url}<img src={url} alt="" class="legio-wallpaper" onerror={imageFailed} />{/if}
  {#if animationOpacity > 0 && (animation === "dither" || animation === "scanlines")}
    {#key animation}<DitherBackground opacity={animationOpacity} settings={dither} {accent} scanlines={animation === "scanlines"} {active} />{/key}
  {:else if animationOpacity > 0 && animation === "aurora"}
    <AuroraBackground opacity={animationOpacity} color={accent} {active} />
  {:else if animationOpacity > 0 && animation === "ambient"}
    <AmbientBackground opacity={animationOpacity} {palette} {accent} {active} />
  {:else if animationOpacity > 0 && animation === "starfield"}
    <CanvasBackground opacity={animationOpacity} {active} config={{ density: starDensity, color: palette.palette.text }} create={createStarfieldRenderer} maxFps={30} pointer />
  {:else if animationOpacity > 0 && animation === "seasonal"}
    <CanvasBackground opacity={animationOpacity} {active} config={{ season, color: palette.palette.text, scheme: palette.scheme }} create={createSeasonalRenderer} />
  {:else if animationOpacity > 0 && animation === "particles"}
    {#key animation + accent}<AnimatedBackground opacity={animationOpacity} color={accent} {active} />{/key}
  {/if}
  {#if grain > 0}<GrainOverlay intensity={grain} />{/if}
</div>
{#if error}
  <p class="fixed bottom-3 left-3 z-50 max-w-sm select-text rounded-control bg-zinc-900 p-3 text-sm text-legio-error light:bg-zinc-50" data-selectable role="alert">{error}</p>
{/if}

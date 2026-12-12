<script lang="ts">
  import { flushSync, onDestroy, onMount, untrack } from "svelte";
  import ArtworkScope from "../ui/ArtworkScope.svelte";
  import HomeView from "../../features/home/HomeView.svelte";
  import { rememberLibraryPosition } from "../../features/library/library-position";
  import LibraryView from "../../features/library/LibraryView.svelte";
  import { activeSection, playtimeRecapOpen, selectedGameId, selectedModGame } from "../../stores/navigation";
  import { pageTransitionDuration, reducedMotion } from "../../utils/motion";
  import { logApplicationEvent } from "../../services/application-log";

  import { animateForeground, type ForegroundAnimation } from "../../utils/foreground-transition";
  import { t } from "../../i18n";
  import { toMessage } from "../../utils/errors";
  import type { Component } from "svelte";
  import { SvelteMap } from "svelte/reactivity";

  const gamePrefix = "library:";
  const modsPrefix = "mods:";
  const recapTarget = "home:recap";

  let mounted = $state(false);

  const target = $derived.by(() => {
    if ($activeSection === "home" && $playtimeRecapOpen) return recapTarget;
    if ($activeSection === "mods" && $selectedModGame !== null) return `${modsPrefix}${$selectedModGame.gameId}`;
    return $selectedGameId === null ? $activeSection : `${gamePrefix}${$selectedGameId}`;
  });

  let displayedTarget = $state(untrack(() => target));
  const modManagerPage = $derived(displayedTarget.startsWith(modsPrefix));
  let page: HTMLDivElement | undefined = $state();
  let transition: ForegroundAnimation | undefined;
  let navigationRequest = 0;
  let restoreLibrary: ReturnType<typeof rememberLibraryPosition> | undefined;

  function display(next: string): void {
    if (displayedTarget === "library" && page && next.startsWith(gamePrefix)) {
      restoreLibrary = rememberLibraryPosition(page, next.slice(gamePrefix.length));
    } else if (next !== "library") {
      restoreLibrary = undefined;
    }
    displayedTarget = next;
  }

  $effect(() => {
    if (displayedTarget !== "library" || !page || !restoreLibrary) return;
    restoreLibrary(page);
    restoreLibrary = undefined;
  });

  onMount(() => void (mounted = true));
  onDestroy(() => {
    mounted = false;
    navigationRequest++;
    transition?.cancel();
  });

  function pageName(value: string): string {
    if (value.startsWith(gamePrefix)) return "game_details";
    if (value === recapTarget) return "playtime_recap";
    return value.startsWith(modsPrefix) ? "mod_manager" : value;
  }

  $effect(() => {
    logApplicationEvent("info", "navigation", `Displayed: ${pageName(displayedTarget)}`);
  });

  async function transitionTo(next: string, request: number): Promise<void> {
    const duration = reducedMotion ? 0 : pageTransitionDuration;
    const previous = page;
    const outgoing = previous ? animateForeground(previous, "out", duration / 2) : undefined;
    transition = outgoing;
    // Loading during the fade-out lets the incoming page render fully; a slow chunk shows the loading state instead.
    void preloadRoute(next);
    await outgoing?.finished;
    if (!mounted || target !== next || navigationRequest !== request) return;
    logApplicationEvent("info", "navigation", `DOM update starting: ${pageName(next)}`);
    flushSync(() => display(next));
    outgoing?.cancel();
    logApplicationEvent("info", "navigation", `DOM update completed: ${pageName(next)}`);
    const incoming = page ? animateForeground(page, "in", duration) : undefined;
    transition = incoming;
    await incoming?.finished;
    if (!mounted || target !== next || navigationRequest !== request) return;
    incoming?.cancel();
    if (transition === incoming) transition = undefined;
    logApplicationEvent("info", "navigation", `Transition finished: ${pageName(next)}`);
  }

  $effect(() => {
    const next = target;
    const request = ++navigationRequest;
    transition?.cancel();
    if (next === untrack(() => displayedTarget)) return;
    logApplicationEvent("info", "navigation", `Requested: ${pageName(next)}; transition: foreground`);
    if (!mounted || reducedMotion) {
      untrack(() => display(next));
      return;
    }
    untrack(() => { void transitionTo(next, request); });
  });


  let routeAttempt = $state(0);

  type LoadedRoute =
    | { component: Component<Record<string, never>>; props: Record<string, never> }
    | { component: Component<{ gameId: string }>; props: { gameId: string } };

  const loadedRoutes = new SvelteMap<string, LoadedRoute>();

  async function loadLazyRoute(routeTarget: string): Promise<LoadedRoute> {
    const route = await importRoute(routeTarget);
    loadedRoutes.set(routeTarget, route);
    return route;
  }

  async function preloadRoute(routeTarget: string): Promise<void> {
    if (routeTarget === "home" || routeTarget === "library" || loadedRoutes.has(routeTarget)) return;
    // A failed preload is reported by the retry UI once the page renders.
    await loadLazyRoute(routeTarget).catch(() => undefined);
  }

  async function importRoute(routeTarget: string): Promise<LoadedRoute> {
    if (routeTarget === recapTarget) {
      const { default: component } = await import("../../features/recap/PlaytimeRecapView.svelte");
      return { component, props: {} };
    }
    if (routeTarget.startsWith(gamePrefix)) {
      const { default: component } = await import("../../features/library/LibraryGameDetail.svelte");
      return { component, props: { gameId: routeTarget.slice(gamePrefix.length) } };
    }
    if (routeTarget === "store") {
      const { default: component } = await import("../../features/store/StoreView.svelte");
      return { component, props: {} };
    }
    if (routeTarget === "mods") {
      const { default: component } = await import("../../features/modding/ModdingPage.svelte");
      return { component, props: {} };
    }
    if (routeTarget.startsWith(modsPrefix)) {
      const { default: component } = await import("../../features/modding/GameModsView.svelte");
      return { component, props: { gameId: routeTarget.slice(modsPrefix.length) } };
    }
    const { default: component } = await import("../../features/downloads/DownloadsView.svelte");
    return { component, props: {} };
  }

  function retryLazyRoute(): void {
    routeAttempt += 1;
  }

</script>

<main
  class="legio-content relative min-h-0 min-w-0 flex-1 overflow-hidden rounded-card scrollbar-none"
>
  {#key displayedTarget}
    <ArtworkScope active={displayedTarget === target}>
      <div
        bind:this={page}
        data-page={displayedTarget}
        class="absolute inset-0 {modManagerPage ? 'overflow-hidden' : 'overflow-y-auto'}"
      >
        {#if displayedTarget === "home"}
          <HomeView />
        {:else if displayedTarget === "library"}
          <LibraryView />
        {:else if loadedRoutes.has(displayedTarget)}
          {@const loaded = loadedRoutes.get(displayedTarget)!}
          {@const RouteComponent = loaded.component as Component<Record<string, unknown>>}
          <RouteComponent {...loaded.props} />
        {:else}
          {#key routeAttempt}
            {#await loadLazyRoute(displayedTarget)}
              <div
                class="flex h-full min-h-[12rem] items-center justify-center p-8 text-sm text-text-secondary"
                role="status"
                aria-live="polite"
              >
                {t("Caricamento...")}
              </div>
            {:then loaded}
              {@const RouteComponent = loaded.component as Component<Record<string, unknown>>}
              <RouteComponent {...loaded.props} />
            {:catch error}
              <div
                class="flex h-full min-h-[12rem] flex-col items-center justify-center gap-3 p-8 text-center"
                role="alert"
              >
                <p class="text-sm text-text-secondary">{toMessage(error)}</p>
                <button
                  type="button"
                  class="rounded-control border border-border-default bg-surface-elevated px-4 py-2 text-sm font-medium text-text-primary transition-colors hover:bg-surface-hover"
                  onclick={retryLazyRoute}
                >
                  {t("Riprova")}
                </button>
              </div>
            {/await}
          {/key}
        {/if}
      </div>
    </ArtworkScope>
  {/key}
</main>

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
  import { showToast } from "../../stores/toast";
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

  type RouteKind = "recap" | "game" | "store" | "mods" | "modManager" | "downloads";
  type RouteComponent = Component<Record<string, unknown>>;

  const loadedRoutes = new SvelteMap<RouteKind, RouteComponent>();
  const pendingRoutes: Partial<Record<RouteKind, Promise<RouteComponent>>> = {};
  const displayedKind = $derived(routeKind(displayedTarget));
  const displayedProps = $derived(routeProps(displayedTarget, displayedKind));

  function routeKind(routeTarget: string): RouteKind {
    if (routeTarget === recapTarget) return "recap";
    if (routeTarget.startsWith(gamePrefix)) return "game";
    if (routeTarget.startsWith(modsPrefix)) return "modManager";
    if (routeTarget === "store" || routeTarget === "mods") return routeTarget;
    return "downloads";
  }

  function routeProps(routeTarget: string, kind: RouteKind): Record<string, unknown> {
    if (kind === "game") return { gameId: routeTarget.slice(gamePrefix.length) };
    if (kind === "modManager") return { gameId: routeTarget.slice(modsPrefix.length) };
    return {};
  }

  const routeImports = {
    recap: () => import("../../features/recap/PlaytimeRecapView.svelte"),
    game: () => import("../../features/library/LibraryGameDetail.svelte"),
    store: () => import("../../features/store/StoreView.svelte"),
    mods: () => import("../../features/modding/ModdingPage.svelte"),
    modManager: () => import("../../features/modding/GameModsView.svelte"),
    downloads: () => import("../../features/downloads/DownloadsView.svelte"),
  } satisfies Record<RouteKind, () => Promise<{ default: unknown }>>;

  function loadLazyRoute(kind: RouteKind): Promise<RouteComponent> {
    const loaded = loadedRoutes.get(kind);
    if (loaded !== undefined) return Promise.resolve(loaded);
    const pending = pendingRoutes[kind];
    if (pending !== undefined) return pending;
    const request = routeImports[kind]().then(({ default: component }) => {
      const loaded = component as RouteComponent;
      loadedRoutes.set(kind, loaded);
      return loaded;
    }).finally(() => { delete pendingRoutes[kind]; });
    pendingRoutes[kind] = request;
    return request;
  }

  async function preloadRoute(routeTarget: string): Promise<void> {
    if (routeTarget === "home" || routeTarget === "library") return;
    // A failed preload is reported by the retry UI once the page renders.
    await loadLazyRoute(routeKind(routeTarget)).catch(() => undefined);
  }

  const reportedRouteErrors: Partial<Record<RouteKind, string>> = {};

  function loadDisplayedRoute(kind: RouteKind, retry = false): Promise<RouteComponent> {
    return loadLazyRoute(kind).then((component) => {
      delete reportedRouteErrors[kind];
      return component;
    }).catch((error: unknown) => {
      const detail = toMessage(error);
      if ((retry || displayedKind === kind) && reportedRouteErrors[kind] !== detail) {
        reportedRouteErrors[kind] = detail;
        showToast(t("Impossibile aprire la pagina."), "error", { detail, onRetry: () => retryLazyRoute(kind) });
      }
      throw error;
    });
  }

  function retryLazyRoute(kind: RouteKind): void {
    delete reportedRouteErrors[kind];
    if (displayedKind === kind) routeAttempt += 1;
    else void loadDisplayedRoute(kind, true).catch(() => undefined);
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
        {:else if loadedRoutes.has(displayedKind)}
          {@const LoadedComponent = loadedRoutes.get(displayedKind)!}
          <LoadedComponent {...displayedProps} />
        {:else}
          {#key routeAttempt}
            {#await loadDisplayedRoute(displayedKind)}
              <div
                class="flex h-full min-h-[12rem] items-center justify-center p-8 text-sm text-text-secondary"
                role="status"
                aria-live="polite"
              >
                {t("Caricamento...")}
              </div>
            {:then LoadedComponent}
              <LoadedComponent {...displayedProps} />
            {:catch}
              <div
                class="flex h-full min-h-[12rem] flex-col items-center justify-center gap-3 p-8 text-center"
              >
                <button
                  type="button"
                  class="rounded-control border border-border-default bg-surface-elevated px-4 py-2 text-sm font-medium text-text-primary transition-colors hover:bg-surface-hover"
                  onclick={() => retryLazyRoute(displayedKind)}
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

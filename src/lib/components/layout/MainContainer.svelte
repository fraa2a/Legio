<script lang="ts">
  import { flushSync, onDestroy, onMount, untrack } from "svelte";
  import ArtworkScope from "../ui/ArtworkScope.svelte";
  import HomeView from "../../features/home/HomeView.svelte";
  import LibraryView from "../../features/library/LibraryView.svelte";
  import { activeSection, playtimeRecapOpen, selectedGameId, selectedModGame } from "../../stores/navigation";
  import { pageTransitionDuration, reducedMotion } from "../../utils/motion";
  import { logApplicationEvent } from "../../services/application-log";

  import { animateForeground, type ForegroundAnimation } from "../../utils/foreground-transition";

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
    const duration = reducedMotion ? 0 : pageTransitionDuration / 2;
    const previous = page;
    const outgoing = previous ? animateForeground(previous, "out", duration) : undefined;
    transition = outgoing;
    await outgoing?.finished;
    if (!mounted || target !== next || navigationRequest !== request) return;
    logApplicationEvent("info", "navigation", `DOM update starting: ${pageName(next)}`);
    flushSync(() => { displayedTarget = next; });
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
      displayedTarget = next;
      return;
    }
    untrack(() => { void transitionTo(next, request); });
  });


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
        {:else if displayedTarget === recapTarget}
          {#await import("../../features/recap/PlaytimeRecapView.svelte") then { default: PlaytimeRecapView }}
            <PlaytimeRecapView />
          {/await}
        {:else if displayedTarget === "library"}
          <LibraryView />
        {:else if displayedTarget.startsWith(gamePrefix)}
          {#await import("../../features/library/LibraryGameDetail.svelte") then { default: LibraryGameDetail }}
            <LibraryGameDetail gameId={displayedTarget.slice(gamePrefix.length)} />
          {/await}
        {:else if displayedTarget === "store"}
          {#await import("../../features/store/StoreView.svelte") then { default: StoreView }}
            <StoreView />
          {/await}
        {:else if displayedTarget === "mods"}
          {#await import("../../features/modding/ModdingPage.svelte") then { default: ModdingPage }}
            <ModdingPage />
          {/await}
        {:else if displayedTarget.startsWith(modsPrefix)}
          {#await import("../../features/modding/GameModsView.svelte") then { default: GameModsView }}
            <GameModsView gameId={displayedTarget.slice(modsPrefix.length)} />
          {/await}
        {:else}
          {#await import("../../features/downloads/DownloadsView.svelte") then { default: DownloadsView }}
            <DownloadsView />
          {/await}
        {/if}
      </div>
    </ArtworkScope>
  {/key}
</main>

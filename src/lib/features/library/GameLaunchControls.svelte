<script lang="ts">
  import { onMount } from "svelte";
  import { t, language } from "../../i18n";
  import type { Game } from "../../services/local-state";
  import type { GameLaunchState } from "../../services/steam-accounts";
  import type { LaunchProfileChoice } from "../../services/launch";
  import Button from "../../components/ui/Button.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import { launchProfiles } from "../../stores/launch-profiles";
  import { findUpdateJob } from "../../services/game-updates";
  import { downloads } from "../../stores/downloads";
  import { gameUpdates, gameUpdatesByGameId } from "../../stores/game-updates";
  import GameUpdateButton from "./GameUpdateButton.svelte";
  import LaunchProfileSplit from "./LaunchProfileSplit.svelte";
  import { lastUsedProfileId, profileMenuOptions, profilesOf } from "./launch-profiles";

  let {
    game,
    launch,
    actionPending = false,
    cancelPending = false,
    variant = "secondary",
    playLabel = t("GIOCA", $language),
    shape = "rect",
    size = "md",
    revealOnHover = false,
    menuAbove = false,
    class: className = "",
    onPlay,
    onCancel,
    onStop,
  }: {
    game: Game;
    launch: GameLaunchState | undefined;
    actionPending?: boolean;
    cancelPending?: boolean;
    variant?: "primary" | "secondary";
    playLabel?: string;
    shape?: "rect" | "pill";
    size?: "md" | "hero";
    revealOnHover?: boolean;
    menuAbove?: boolean;
    class?: string;
    // A null profile is the game's base settings.
    onPlay: (game: Game, profile?: LaunchProfileChoice) => void | Promise<void>;
    onCancel: (game: Game) => void;
    onStop: (game: Game) => void;
  } = $props();

  const status = $derived(launch?.status ?? "idle");
  const iconSize = $derived(size === "hero" ? "xl" : "md");
  const launchingLabel = $derived(
    launch?.steamWait === "signing_in"
      ? t("ACCEDI A STEAM...", $language)
      : launch?.steamWait === "starting"
        ? t("ATTESA DI STEAM...", $language)
        : t("AVVIO...", $language),
  );
  const actionVariant = $derived(
    status === "launching" ? "launching" : status === "running" ? "running" : variant === "primary" ? "play" : "secondary",
  );
  const profiles = $derived(profilesOf($launchProfiles.data, game.id));
  const launchable = $derived(game.steamInstallPath !== null || game.executablePath !== null);

  const update = $derived($gameUpdatesByGameId.get(game.id));
  const updateJob = $derived(findUpdateJob($downloads.data, game.id, update));
  const hasUpdatePart = $derived(update !== undefined || updateJob !== undefined);
  const split = $derived(status === "idle" && profiles.length > 0 && !revealOnHover);

  onMount(() => { void gameUpdates.load(); });

  $effect(() => {
    if (launchable && $launchProfiles.status === "idle") void launchProfiles.load();
  });

  // The split button names the profile; a null choice is the base settings.
  async function play(profileId: string | null): Promise<void> {
    try {
      await onPlay(game, profileId === null ? { kind: "base" } : { kind: "profile", id: profileId });
    } finally {
      // The backend records the profile of a launch that started.
      await launchProfiles.reload();
    }
  }
</script>

{#snippet updatePart()}
  <GameUpdateButton gameId={game.id} {update} job={updateJob} running={status !== "idle"} alone={!launchable} />
{/snippet}

<!-- The width comes from the caller and stays the same in every state. -->
{#if launchable || hasUpdatePart}
  <div class="flex shrink-0 {className}">
    {#if !launchable}
      {@render updatePart()}
    {:else if split}
      <LaunchProfileSplit
        label={playLabel}
        options={profileMenuOptions(profiles, t("Predefinito", $language))}
        selectedId={lastUsedProfileId($launchProfiles.data, game.id)}
        {variant}
        {shape}
        {size}
        {menuAbove}
        disabled={actionPending}
        onPlay={(profileId) => void play(profileId)}
        trailing={hasUpdatePart ? updatePart : undefined}
      />
    {:else}
      <!-- One button for every state, so the color transitions instead of switching. -->
      <Button
        label={status === "idle" ? playLabel : status === "launching" ? (cancelPending ? t("ANNULLAMENTO...", $language) : launchingLabel) : t("FERMA", $language)}
        variant={actionVariant}
        {shape}
        {size}
        class="relative min-w-0 flex-1 leading-tight duration-(--legio-motion-slow) focus-visible:z-10 {hasUpdatePart ? 'rounded-e-none px-2!' : ''} {hasUpdatePart && status === 'launching' ? 'text-sm!' : ''} {status === 'idle' && revealOnHover ? 'opacity-0 group-hover:opacity-100 group-focus-within:opacity-100' : ''}"
        disabled={status === "idle" ? actionPending : status === "launching" ? cancelPending : actionPending}
        onClick={() => (status === "idle" ? void onPlay(game) : status === "launching" ? onCancel(game) : onStop(game))}
      >
        <Icon name={status === "idle" ? "play" : status === "launching" ? "close" : "stop"} size={iconSize} />
      </Button>
      {#if hasUpdatePart}{@render updatePart()}{/if}
    {/if}
  </div>
{/if}

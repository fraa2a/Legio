<script lang="ts">
  import { gameUpdatesByGameId, gameUpdatesBySteamAppId } from "../../stores/game-updates";
  import { t, language } from "../../i18n";
  import { formatDate } from "../../utils/format";
  import type { Game } from "../../services/local-state";
  import type { GameLaunchState } from "../../services/steam-accounts";
  import type { SteamAssetKind } from "../../services/steam-details";
  import GameTile from "../../components/ui/GameTile.svelte";
  import Badge from "../../components/ui/Badge.svelte";
  import Button from "../../components/ui/Button.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import { formatPlaytimeShort } from "./library-labels";
  import GameLogo from "./GameLogo.svelte";

  let {
    game,
    portrait = false,
    showLogo = true,
    artworkAsset = null,
    playtimeMilliseconds = 0,
    lastPlayedAt = null,
    launch,
    favorite = false,
    onToggleFavorite,
    onOrganize,
    onOpen,
    class: className = "",
  }: {
    game: Game;
    portrait?: boolean;
    showLogo?: boolean;
    artworkAsset?: SteamAssetKind | null;
    playtimeMilliseconds?: number;
    lastPlayedAt?: number | null;
    launch: GameLaunchState | undefined;
    favorite?: boolean;
    onToggleFavorite?: () => void;
    onOrganize?: () => void;
    onOpen: () => void;
    class?: string;
  } = $props();

  const steamAppId = $derived(game.steamAppId);
  const showTitle = $derived(showLogo && (!portrait || steamAppId === null));
  const status = $derived(launch?.status ?? "idle");
  const hasUpdate = $derived($gameUpdatesByGameId.has(game.id) || (steamAppId !== null && $gameUpdatesBySteamAppId.has(steamAppId)));
  const statusLabel = $derived(status === "idle" ? null : status === "running" ? t("In esecuzione", $language) : t("Avvio in corso", $language));
  const fallbackTitle = $derived(showTitle ? "" : game.name);
  const lastPlayedLabel = $derived(
    lastPlayedAt === null
      ? null
      : formatDate(lastPlayedAt, $language, { day: "numeric", month: "short" }),
  );

  const playtimeLabel = $derived(formatPlaytimeShort(playtimeMilliseconds));
</script>

<GameTile gameId={game.id} {steamAppId} fallbackTitle={fallbackTitle} {portrait} asset={artworkAsset} class={className}
  label={t("Dettagli di {0}", $language, [game.name])}
  description={[statusLabel, hasUpdate ? t("Aggiornamento disponibile", $language) : null, t("{0} giocati", $language, [playtimeLabel])].filter(Boolean).join(". ")}
  {onOpen}
>
  {#snippet children(visible)}
    {#if lastPlayedLabel || hasUpdate || statusLabel || playtimeMilliseconds > 0}
      <div class="relative flex w-full flex-wrap items-center gap-1.5 px-2 pt-2">
        {#if lastPlayedLabel !== null}
          <span
            class="rounded-full bg-black/75 px-2 py-0.5 text-xs font-medium text-white"
            title={t("Ultima partita: {0}", $language, [lastPlayedLabel])}
          >
            {lastPlayedLabel}
          </span>
        {/if}
        <div class="ms-auto flex min-w-0 flex-wrap justify-end items-center gap-1.5">
          {#if hasUpdate}<span class="rounded-full bg-black/80 px-2 py-0.5 text-xs font-medium text-white" title={t("Aggiornamento disponibile", $language)}><Icon name="download" size="sm" /></span>{/if}
          {#if statusLabel}
            <Badge overlay tone={status === "running" ? "success" : "warning"} title={statusLabel} />
          {/if}
          {#if playtimeMilliseconds > 0}
            <span
              class="flex items-center gap-1 rounded-full bg-black/75 px-2 py-0.5 text-xs font-medium tabular-nums text-white"
              title={t("{0} giocati", $language, [playtimeLabel])}
            >
              <Icon name="clock" size="sm" />
              {playtimeLabel}
            </span>
          {/if}
        </div>
      </div>
      {/if}

    {#if showTitle}
      <div class="relative max-w-full px-3 {onOrganize || onToggleFavorite ? 'pt-2 pb-10' : 'py-2'} {portrait ? 'mt-auto' : 'm-auto'}">
        <div class="flex w-full min-w-0 max-w-full flex-col items-center">
          <GameLogo {game} {visible} />
        </div>
      </div>
    {/if}
  {/snippet}
  {#snippet actions()}
    {#if onOrganize}
      <Button label={t("Organizza {0}", $language, [game.name])} variant="overlay" shape="circle" size="sm" class="opacity-0 group-hover:opacity-100 focus-visible:opacity-100 group-focus-within:opacity-100" onClick={onOrganize}>
        <Icon name="collection" />
      </Button>
    {/if}
    {#if onToggleFavorite}
      <Button
        label={favorite ? t("Rimuovi dai preferiti", $language) : t("Aggiungi ai preferiti", $language)}
        variant="overlay"
        shape="circle"
        size="sm"
        pressed={favorite}
        class={favorite ? "" : "opacity-0 group-hover:opacity-100 focus-visible:opacity-100 group-focus-within:opacity-100"}
        onClick={onToggleFavorite}
      >
        <Icon name="star" class={favorite ? "fill-current text-legio-warning" : ""} />
      </Button>
    {/if}
  {/snippet}
</GameTile>


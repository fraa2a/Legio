<script lang="ts">
  import { t, language } from "../../i18n";
  import GameTile from "../../components/ui/GameTile.svelte";
  import Badge from "../../components/ui/Badge.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import type { ModdableGame } from "../../services/modding";
  import { games } from "../../stores/games";
  import { loadOnce, moddableGames, modProfiles, profileMods } from "../../stores/modding";
  import { hasDuplicateName, instanceLocation } from "../library/instance-options";
  import { activeProfile, moddableGameState } from "./modding-model";

  let { game, onOpen }: { game: ModdableGame; onOpen: () => void } = $props();

  const modState = $derived(moddableGameState(game));
  const interactive = $derived(modState === "ready" || game.canChooseEcosystem);
  const bound = $derived(game.binding !== null);
  const profiles = $derived(modProfiles(game.gameId));
  const profile = $derived(activeProfile(game, $profiles.data));
  const mods = $derived(profile === null ? null : profileMods(profile.id));
  const modCount = $derived(mods === null ? 0 : ($mods?.data.filter((mod) => !mod.isLoader).length ?? 0));
  const profileCount = $derived($profiles.data.length);
  const location = $derived(hasDuplicateName(game, $moddableGames.data) ? instanceLocation($games.data.find((entry) => entry.id === game.gameId)) : null);
  const monogram = $derived(game.name.trim().charAt(0).toUpperCase() || "?");

  $effect(() => {
    if (bound) loadOnce(profiles);
  });

  $effect(() => {
    if (mods !== null) loadOnce(mods);
  });

  const summary = $derived.by(() => {
    if (modState === "unmatched") return t("Nessuna corrispondenza su Thunderstore", $language);
    if (modState === "unsupported") return t("Il loader di {0} non è ancora supportato", $language, [game.displayName ?? game.name]);
    if (!bound) return t("Pronto per le mod", $language);
    if (profile === null) {
      const count = $profiles.data.length;
      if (count === 0) return t("Nessun profilo mod", $language);
      return count === 1 ? t("1 profilo mod, non attivo", $language) : t("{0} profili mod, nessuno attivo", $language, [count]);
    }
    return modCount === 1 ? t("{0} · 1 mod", $language, [profile.name]) : t("{0} · {1} mod", $language, [profile.name, modCount]);
  });
</script>

<GameTile steamAppId={game.steamAppId} {monogram} asset="header"
  {onOpen}
  disabled={!interactive}
  description={[location, summary].filter(Boolean).join(". ")}
  label={modState === "ready" ? t("Gestisci le mod di {0}", $language, [game.name]) : t("Collega {0} a Thunderstore", $language, [game.name])}
>
  <div class="relative flex w-full items-center px-2 pt-2 justify-end gap-1.5">
      {#if modState === "unsupported"}
        <Badge overlay tone="warning" title={t("Loader non supportato", $language)} />
      {:else if modState === "unmatched"}
        <Badge overlay title={t("Non disponibile per le mod", $language)} />
      {:else if profileCount > 0}
        <span
          class="flex items-center gap-1 rounded-full bg-black/75 px-2 py-0.5 text-xs font-medium tabular-nums text-white"
          title={profileCount === 1 ? t("1 profilo mod", $language) : t("{0} profili mod", $language, [profileCount])}
        >
          <Icon name="mods" size="sm" />
          {profileCount}
        </span>
      {/if}
  </div>
  <div class="mt-auto w-full min-w-0 bg-black/75 p-3 text-white">
      <p class="truncate font-medium">{game.name}</p>
      {#if location !== null}<p class="truncate text-xs text-white/85" title={location}>{location}</p>{/if}
      <p class="truncate text-xs">{summary}</p>
  </div>
</GameTile>

<script lang="ts" module>
  const loadFailureScope = {};
</script>

<script lang="ts">
  import { t, language } from "../../i18n";
  import { notifyResourceErrors } from "../../stores/resource-notifications";
  import { onMount } from "svelte";
  import { get } from "svelte/store";
  import { hasRunningGame } from "../../stores/launch";
  import { windowActive } from "../../stores/window-activity";
  import Button from "../../components/ui/Button.svelte";
  import Icon from "../../components/ui/Icon.svelte";
  import Panel from "../../components/ui/Panel.svelte";
  import StateBlock from "../../components/ui/StateBlock.svelte";
  import { openPlaytimeRecap } from "../../stores/navigation";
  import { getPlaytimeActivity } from "../../services/playtime";
  import { createResource } from "../../stores/resource";
  import { formatDate } from "../../utils/format";
  import { activityIntensity, formatPlaytime, monthCalendar } from "./home-model";

  let now = $state(new Date());
  let monthOffset = $state(0);
  const currentMonth = $derived(`${now.getFullYear()}-${now.getMonth()}`);
  const calendar = $derived.by(() => {
    const [year, month] = currentMonth.split("-").map(Number);
    return monthCalendar(year, month + monthOffset);
  });
  const activity = $derived.by(() => {
    const boundaries = calendar.boundaries;
    return createResource<number[] | null>(null, () => getPlaytimeActivity(boundaries));
  });
  const monthLabel = $derived(formatDate(calendar.first, $language, { month: "long", year: "numeric" }));

  $effect(() => {
    const current = activity;
    const stop = notifyResourceErrors(current, "Impossibile caricare l’attività di gioco.", loadFailureScope);
    void current.load();
    return stop;
  });
  onMount(() => {
    let midnightTimer: ReturnType<typeof setTimeout> | null = null;
    let pollTimer: ReturnType<typeof setInterval> | null = null;
    let wasRunning = get(hasRunningGame);

    const scheduleMidnight = (): void => {
      if (midnightTimer !== null) clearTimeout(midnightTimer);
      const current = new Date();
      const nextMidnight = new Date(current.getFullYear(), current.getMonth(), current.getDate() + 1).getTime();
      midnightTimer = setTimeout(() => {
        now = new Date();
        if (monthOffset === 0) void activity.load();
        scheduleMidnight();
      }, Math.max(1000, nextMidnight - current.getTime() + 50));
    };

    const syncRunningPoll = (): void => {
      if (pollTimer !== null) {
        clearInterval(pollTimer);
        pollTimer = null;
      }
      if (get(windowActive) && get(hasRunningGame)) {
        pollTimer = setInterval(() => {
          if (monthOffset === 0) void activity.load();
        }, 60000);
      }
    };

    scheduleMidnight();
    syncRunningPoll();

    const stopActive = windowActive.subscribe((active) => {
      if (active) {
        const current = new Date();
        if (current.toDateString() !== now.toDateString()) {
          now = current;
          if (monthOffset === 0) void activity.load();
          scheduleMidnight();
        }
      }
      syncRunningPoll();
    });

    const stopRunning = hasRunningGame.subscribe((running) => {
      if (running !== wasRunning) {
        wasRunning = running;
        if (monthOffset === 0) void activity.load();
      }
      syncRunningPoll();
    });

    return () => {
      stopActive();
      stopRunning();
      if (midnightTimer !== null) clearTimeout(midnightTimer);
      if (pollTimer !== null) clearInterval(pollTimer);
    };
  });
</script>

<Panel title={t("Attività di gioco", $language)} description={monthLabel.charAt(0).toLocaleUpperCase() + monthLabel.slice(1)}>
  {#snippet actions()}
    <div class="flex items-center gap-1">
      <Button label={t("Annata di gioco", $language)} variant="secondary" size="sm" onClick={openPlaytimeRecap} />
      <Button label={t("Mese precedente", $language)} variant="secondary" size="sm" iconOnly onClick={() => monthOffset--}><Icon name="previous" /></Button>
      <Button label={t("Mese successivo", $language)} variant="secondary" size="sm" iconOnly disabled={monthOffset >= 0} onClick={() => monthOffset++}><Icon name="next" /></Button>
    </div>
  {/snippet}

  <StateBlock status={$activity.status} hasData={$activity.data !== null} loadingMessage={t("Caricamento attività...", $language)} />

  {#if $activity.status === "error" && $activity.data === null}
    <Button label={t("Riprova", $language)} variant="secondary" onClick={() => void activity.load()} />
  {/if}

  {#if $activity.data !== null}
    <div class="flex shrink-0 items-center gap-3 text-xs text-legio-fg-muted" role="img" aria-label={t("Intensità proporzionale alle ore giocate, da 0 a 8 ore o più", $language)}>
      <span>0 h</span>
      <span class="activity-scale block h-2 flex-1 rounded-full" aria-hidden="true"></span>
      <span>{t("8 h o più", $language)}</span>
    </div>
    <div class="grid shrink-0 grid-cols-7 gap-1.5" aria-hidden="true">
      {#each Array.from({ length: 7 }, (_, day) => formatDate(new Date(2026, 0, 5 + day), $language, { weekday: "short" })) as weekday (weekday)}
        <span class="pb-1 text-center text-xs text-legio-fg-muted">{weekday}</span>
      {/each}
    </div>
    <div class="grid shrink-0 grid-cols-7 gap-1.5" role="group" aria-label={t("Calendario di {0}", $language, [monthLabel])}>
      {#each calendar.cells as day, index (index)}
        {#if day === null}
          <span class="aspect-square" aria-hidden="true"></span>
        {:else}
          {@const milliseconds = $activity.data[day - 1] ?? 0}
          {@const future = calendar.boundaries[day - 1] > now.getTime()}
          {@const today = new Date(calendar.boundaries[day - 1]).toDateString() === now.toDateString()}
          {@const label = `${day} ${monthLabel}: ${future ? t("giorno futuro", $language) : t("{0} giocati", $language, [formatPlaytime(milliseconds)])}`}
          <span
            class="activity-cell flex aspect-square items-center justify-center rounded-control text-xs font-medium tabular-nums text-legio-fg"
            class:future
            class:today
            class:active={milliseconds >= 3 * 3600000}
            style={`--intensity: ${activityIntensity(milliseconds) * 100}%`}
            title={label}
            role="img"
            aria-label={label}
          >{day}</span>
        {/if}
      {/each}
    </div>
  {/if}
</Panel>

<style>
  .activity-cell {
    background-color: color-mix(in srgb, var(--color-legio-activity) var(--intensity), var(--activity-base, #3f3f46));
  }
  .activity-scale {
    background: linear-gradient(to right, var(--activity-base, #3f3f46), var(--color-legio-activity));
  }
  .active { color: var(--legio-accent-text); }
  .future { color: var(--legio-fg-muted); }
  .today { outline: 2px solid var(--color-legio-activity); outline-offset: 2px; }
  :global([data-theme="light"]) .activity-cell,
  :global([data-theme="light"]) .activity-scale { --activity-base: #d4d4d8; }
</style>

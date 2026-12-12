import type { IconName } from "../../components/ui/Icon.svelte";
import type { Section } from "../../stores/navigation";
import type { SettingsCategory } from "../settings/settings-categories";

export type PaletteKind = "section" | "game" | "setting" | "action";

export interface PaletteItem {
  id: string;
  kind: PaletteKind;
  label: string;
  hint?: string;
  keywords?: string;
}

const fold = (value: string): string => value.normalize("NFD").replace(/[\u0300-\u036f]/g, "").toLowerCase().trim();

interface IndexedPaletteItem<T extends PaletteItem> {
  readonly item: T;
  readonly foldedLabel: string;
  readonly words: readonly string[];
  readonly foldedKeywords: string | undefined;
}

export type PaletteIndex<T extends PaletteItem> = readonly IndexedPaletteItem<T>[];

export function createPaletteIndex<T extends PaletteItem>(items: readonly T[]): PaletteIndex<T> {
  return items.map((item) => {
    const foldedLabel = fold(item.label);
    return { item, foldedLabel, words: foldedLabel.split(/[\s\-_:.]+/), foldedKeywords: item.keywords === undefined ? undefined : fold(item.keywords) };
  });
}

// Lower is better; null means the query does not match.
function score({ foldedLabel, words, foldedKeywords }: IndexedPaletteItem<PaletteItem>, query: string): 0 | 1 | 2 | 3 | 4 | null {
  if (foldedLabel.startsWith(query)) return 0;
  if (words.some((word) => word.startsWith(query))) return 1;
  if (foldedLabel.includes(query)) return 2;
  if (foldedKeywords?.includes(query)) return 3;
  let position = 0;
  for (const character of foldedLabel) if (character === query[position]) position += 1;
  return position === query.length ? 4 : null;
}

// Items keep their given order inside a score, so callers list the likeliest targets first.
export function rankIndexedPaletteItems<T extends PaletteItem>(index: PaletteIndex<T>, query: string, limit = 12): T[] {
  limit = Math.trunc(limit);
  if (!(limit > 0)) return [];
  const needle = fold(query);
  if (needle === "") return index.slice(0, limit).map(({ item }) => item);

  const buckets: T[][] = [[], [], [], [], []];
  for (const entry of index) {
    const rank = score(entry, needle);
    if (rank === null) continue;
    const bucket = buckets[rank];
    if (bucket.length < limit) bucket.push(entry.item);
    if (rank === 0 && bucket.length === limit) break;
  }

  const ranked: T[] = [];
  for (const bucket of buckets) {
    for (const item of bucket) {
      ranked.push(item);
      if (ranked.length === limit) return ranked;
    }
  }
  return ranked;
}

export function rankPaletteItems<T extends PaletteItem>(items: readonly T[], query: string, limit = 12): T[] {
  return rankIndexedPaletteItems(createPaletteIndex(items), query, limit);
}

export interface PaletteEntry extends PaletteItem {
  icon: IconName;
  run: () => void;
}

// What choosing an entry does; PaletteSearch wires these to the app stores.
export interface PaletteActions {
  selectSection(section: Section): void;
  openGame(gameId: string): void;
  addGame(): void;
  openDiskUsage(): void;
  openPlaytimeRecap(): void;
  openShortcuts(): void;
  openSettings(categoryId: string): void;
  searchStore(query: string): void;
}

export interface PaletteSources {
  sections: readonly Section[];
  sectionLabels: Record<Section, string>;
  games: readonly { id: string; name: string }[];
  settings: readonly SettingsCategory[];
  translate: (message: string, values?: unknown[]) => string;
}

const sectionIcons: Record<Section, IconName> = { home: "home", library: "library", store: "store", mods: "mods", downloads: "downloads" };

export function paletteEntries({ sections, sectionLabels, games, settings, translate }: PaletteSources, actions: PaletteActions): PaletteEntry[] {
  const libraryHint = translate("Libreria");
  return [
    ...sections.map((section): PaletteEntry => ({
      id: `section:${section}`,
      kind: "section",
      label: translate(sectionLabels[section]),
      hint: translate("Pagina"),
      icon: sectionIcons[section],
      run: () => actions.selectSection(section),
    })),
    ...games.map((game): PaletteEntry => ({
      id: `game:${game.id}`,
      kind: "game",
      label: game.name,
      hint: libraryHint,
      icon: "play",
      run: () => actions.openGame(game.id),
    })),
    { id: "action:add-game", kind: "action", label: translate("Aggiungi gioco"), hint: libraryHint, icon: "plus", run: actions.addGame },
    {
      id: "action:disk-usage",
      kind: "action",
      label: translate("Cosa occupa spazio"),
      hint: libraryHint,
      icon: "folder",
      keywords: "disco spazio dimensione pulizia disk space size cleanup",
      run: actions.openDiskUsage,
    },
    {
      id: "action:playtime-recap",
      kind: "action",
      label: translate("Annata di gioco"),
      hint: translate(sectionLabels.home),
      icon: "calendar",
      keywords: "recap statistiche tempo di gioco",
      run: actions.openPlaytimeRecap,
    },
    { id: "action:shortcuts", kind: "action", label: translate("Scorciatoie"), hint: translate("Aiuto"), icon: "keyboard", keywords: "tastiera shortcuts keyboard", run: actions.openShortcuts },
    ...settings.map((category): PaletteEntry => ({
      id: `setting:${category.id}`,
      kind: "setting",
      label: translate(category.label),
      hint: translate("Impostazioni"),
      icon: category.icon,
      run: () => actions.openSettings(category.id),
    })),
  ];
}

// The ranked entries, then a store search for whatever was typed.
export function paletteResults(entries: readonly PaletteEntry[], query: string, translate: PaletteSources["translate"], actions: PaletteActions): PaletteEntry[] {
  return indexedPaletteResults(createPaletteIndex(entries), query, translate, actions);
}

export function indexedPaletteResults(index: PaletteIndex<PaletteEntry>, query: string, translate: PaletteSources["translate"], actions: PaletteActions): PaletteEntry[] {
  const ranked = rankIndexedPaletteItems(index, query);
  const search = query.trim();
  if (search === "") return ranked;
  return [
    ...ranked,
    { id: "action:store-search", kind: "action", label: translate("Cerca nello Store: {0}", [search]), hint: translate("Store"), icon: "search", run: () => actions.searchStore(search) },
  ];
}

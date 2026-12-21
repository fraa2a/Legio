// Benchmarks library grouping, filtering, sorting, and Ctrl+K search across 100..10,000 games.
import { performance } from "node:perf_hooks";
import { filterLibraryGroups, groupLibraryGames, libraryItemsUnsorted } from "../src/lib/features/library/library-model.ts";
import { collectionMembership, filterEntries, libraryEntries, sortEntries } from "../src/lib/features/library/library-organize.ts";
import { createPaletteIndex, rankIndexedPaletteItems } from "../src/lib/features/palette/palette-model.ts";

const SIZES = [100, 1000, 5000, 10000];

function buildDataset(count) {
  const games = [];
  const summaries = new Map();
  const launches = new Map();
  const organization = new Map();
  const collections = [{ id: "fav-pack", name: "Favorites", gameIds: [] }];

  for (let i = 0; i < count; i += 1) {
    const id = `game-${i}`;
    const steamAppId = i % 5 === 0 ? null : 1000 + Math.floor(i / 1.2);
    const name = i % 7 === 0 ? `Pokémon Quest ${i}` : i % 3 === 0 ? `Hollow Knight Edition ${i}` : `Game Title ${i}`;
    games.push({
      id,
      name,
      steamAppId,
      steamInstallPath: i % 2 === 0 ? `/steam/game-${i}` : null,
      executablePath: null,
      installationRoot: null,
    });
    summaries.set(id, {
      gameId: id,
      totalMilliseconds: (i * 137_000) % 50_000_000,
      activeSessions: 0,
      lastPlayedAt: 1_700_000_000_000 + i * 1000,
    });
    organization.set(id, {
      gameId: id,
      favorite: i % 10 === 0,
      playStatus: i % 4 === 0 ? "playing" : "none",
      addedAt: 1_700_000_000_000 + i * 500,
    });
    if (i % 10 === 0) collections[0].gameIds.push(id);
  }
  return { games, summaries, launches, organization, collections };
}

function measure(fn) {
  const start = performance.now();
  const result = fn();
  return { ms: Number((performance.now() - start).toFixed(2)), result };
}

const view = { sort: "name", descending: false, origin: "all", favoritesOnly: false, playStatus: "all" };

for (const size of SIZES) {
  const { games, summaries, launches, organization, collections } = buildDataset(size);
  const grouped = measure(() => groupLibraryGames(games));
  const filtered = measure(() => filterLibraryGroups(grouped.result, "pokemon"));
  const membership = collectionMembership(collections);
  const items = measure(() => libraryItemsUnsorted(grouped.result, "", summaries, launches));
  const entries = measure(() => libraryEntries(items.result, summaries, organization, membership));
  const sorted = measure(() => sortEntries(filterEntries(entries.result, view, null), "playtime", true));
  const paletteItems = games.map((g) => ({ id: `game:${g.id}`, kind: "game", label: g.name }));
  const paletteIdx = measure(() => createPaletteIndex(paletteItems));
  const paletteSearch = measure(() => rankIndexedPaletteItems(paletteIdx.result, "hk"));

  console.log(
    `[bench] games=${size} group=${grouped.ms}ms filter=${filtered.ms}ms items=${items.ms}ms entries=${entries.ms}ms sort=${sorted.ms}ms paletteIndex=${paletteIdx.ms}ms paletteSearch=${paletteSearch.ms}ms (matches=${filtered.result.length}/${paletteSearch.result.length})`,
  );
}

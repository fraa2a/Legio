import assert from "node:assert/strict";
import { test } from "node:test";
import {
  filterLibraryGroups,
  groupLibraryGames,
  libraryGroups,
  libraryItems,
  libraryItemsUnsorted,
} from "../src/lib/features/library/library-model.ts";
import {
  collectionMembership,
  libraryEntries,
  libraryShelves,
  sortEntries,
} from "../src/lib/features/library/library-organize.ts";

const game = (id, name, extra = {}) => ({ id, name, steamAppId: null, steamInstallPath: null, ...extra });
const portalSteam = game("portal-steam", "Portal", { steamAppId: 400, steamInstallPath: "/steam/Portal" });
const portalMod = game("portal-mod", "Portal modded", { steamAppId: 400 });
const doom = game("doom", "doom");
const braid = game("braid", "Braid");
const collections = [
  { id: "coop", name: "Co-op", gameIds: ["portal-mod", "doom"] },
  { id: "empty", name: "Empty", gameIds: [] },
];
const organization = new Map([
  ["portal-steam", { gameId: "portal-steam", favorite: false, playStatus: "none", addedAt: 300 }],
  ["portal-mod", { gameId: "portal-mod", favorite: true, playStatus: "playing", addedAt: 100 }],
  ["doom", { gameId: "doom", favorite: false, playStatus: "completed", addedAt: 200 }],
  ["braid", { gameId: "braid", favorite: false, playStatus: "none", addedAt: null }],
]);
const summaries = new Map([
  ["portal-steam", { totalMilliseconds: 10, lastPlayedAt: 50 }],
  ["portal-mod", { totalMilliseconds: 20, lastPlayedAt: 90 }],
  ["doom", { totalMilliseconds: 500, lastPlayedAt: 10 }],
]);
const entries = libraryEntries(
  [
    { game: portalSteam, group: [portalSteam, portalMod], totalMilliseconds: 30 },
    { game: doom, group: [doom], totalMilliseconds: 500 },
    { game: braid, group: [braid], totalMilliseconds: 0 },
  ],
  summaries,
  organization,
  collectionMembership(collections),
);
const names = (list) => list.map((entry) => entry.game.name);

test("versions of a game share favorite, status, membership and dates", () => {
  const [portal] = entries;
  assert.deepEqual(portal.gameIds, ["portal-steam", "portal-mod"]);
  assert.equal(portal.favorite, true);
  assert.equal(portal.playStatus, "playing", "the shown version has no status, so a set one is used");
  assert.deepEqual([...portal.collectionIds], ["coop"]);
  assert.equal(portal.lastPlayedAt, 90);
  assert.equal(portal.addedAt, 100, "the group counts from its first addition");
  assert.equal(portal.origin, "steam");
  assert.equal(entries[1].origin, "local");
  assert.equal(entries[2].addedAt, null);
});

test("sorts by each key with unknown dates last in both directions", () => {
  assert.deepEqual(names(sortEntries(entries, "name", false)), ["Braid", "doom", "Portal"]);
  assert.deepEqual(names(sortEntries(entries, "name", true)), ["Portal", "doom", "Braid"]);
  assert.deepEqual(names(sortEntries(entries, "playtime", true)), ["doom", "Portal", "Braid"]);
  assert.deepEqual(names(sortEntries(entries, "lastPlayed", true)), ["Portal", "doom", "Braid"]);
  assert.deepEqual(names(sortEntries(entries, "lastPlayed", false)), ["doom", "Portal", "Braid"]);
  assert.deepEqual(names(sortEntries(entries, "added", true)), ["doom", "Portal", "Braid"]);
  assert.deepEqual(names(sortEntries(entries, "added", false)), ["Portal", "doom", "Braid"]);
  assert.deepEqual(names(sortEntries(entries, "origin", false)), ["Portal", "Braid", "doom"], "ties fall back to the name");
  assert.deepEqual(names(entries), ["Portal", "doom", "Braid"], "sorting returns a copy");
});

const shelfCollections = [
  { id: "steam", name: "Steam", gameIds: [portalSteam.id] },
  ...collections,
  { id: "backlog", name: "Backlog", gameIds: [] },
];
const deleted = game("deleted", "Deleted");
const shelfEntries = libraryEntries(
  libraryItemsUnsorted(groupLibraryGames([portalMod, doom, braid, portalSteam, deleted]), "", summaries, new Map()),
  summaries,
  organization,
  collectionMembership([
    ...shelfCollections,
    { id: "removed", name: "Removed", gameIds: [deleted.id, doom.id] },
  ]),
);

test("keeps shelf membership and sort order", () => {
  const sorted = sortEntries(shelfEntries, "name", false);
  const shelves = libraryShelves(sorted, shelfCollections, "Uncollected");
  assert.deepEqual(shelves.map(({ id, name, entries: members }) => [id, name, names(members)]), [
    ["steam", "Steam", ["Portal"]],
    ["coop", "Co-op", ["doom", "Portal"]],
    [null, "Uncollected", ["Braid"]],
  ]);
  assert.deepEqual(shelves[0].entries[0].gameIds, [portalMod.id, portalSteam.id]);
  assert.equal(shelves[0].entries[0], shelves[1].entries[1]);
});

test("matches filters across the shelf threshold", () => {
  // Four collections put 625 entries exactly at the threshold.
  for (const count of [624, 625, 1_000]) {
    const filler = Array.from({ length: count - shelfEntries.length }, (_, i) => {
      const id = `game-${i}`;
      return {
        ...shelfEntries[0],
        game: game(id, `Game ${i}`),
        gameIds: [id],
        collectionIds: new Set(i % 2 === 0 ? ["backlog", "coop"] : []),
      };
    });
    const sorted = sortEntries([...shelfEntries, ...filler], "name", true);
    const expected = [
      ...shelfCollections.map(({ id, name }) => ({
        id, name, entries: sorted.filter((entry) => entry.collectionIds.has(id)),
      })),
      { id: null, name: "Uncollected", entries: sorted.filter((entry) => entry.collectionIds.size === 0) },
    ].filter((shelf) => shelf.entries.length > 0);
    assert.deepEqual(libraryShelves(sorted, shelfCollections, "Uncollected"), expected, `entry count: ${count}`);
  }
});

test("keeps group order and picks a representative", () => {
  const groups = groupLibraryGames([portalMod, doom, portalSteam, braid]);
  assert.deepEqual(groups, [[portalMod, portalSteam], [doom], [braid]]);
  assert.deepEqual(filterLibraryGroups(groups, "  MODDED "), [[portalMod, portalSteam]]);
  assert.deepEqual(filterLibraryGroups(groups, "missing"), []);

  const idle = new Map();
  const running = new Map([[portalSteam.id, { status: "running" }]]);
  assert.deepEqual(names(libraryItemsUnsorted(groups, "  ", summaries, idle)), ["Portal", "doom", "Braid"]);
  assert.deepEqual(names(libraryItems(groups, "  ", summaries, idle)), ["Braid", "doom", "Portal"]);
  for (const [query, launches, expected] of [
    ["portal", running, portalSteam],
    ["  MODDED ", running, portalMod],
    ["portal", idle, portalMod],
  ]) {
    const [item] = libraryItemsUnsorted(filterLibraryGroups(groups, query), query, summaries, launches);
    assert.equal(item.game, expected);
    assert.equal(item.totalMilliseconds, 30);
  }
});

test("single sort matches legacy ordering", () => {
  const sequel = game("sequel", "Portal 2", { steamAppId: 620 });
  const sequelMod = game("sequel-mod", "Portal 2 modded", { steamAppId: 620 });
  const paddedSequel = game("padded-sequel", "Portal 02");
  const games = [portalMod, doom, sequel, portalSteam, braid, paddedSequel, sequelMod];
  const allGroups = groupLibraryGames(games);
  const membership = collectionMembership(collections);
  for (const query of ["", "  ", "  PORTAL ", "modded", "doom", "missing"]) {
    for (const launches of [new Map(), new Map([[portalMod.id, { status: "running" }]])]) {
      const unsorted = libraryItemsUnsorted(filterLibraryGroups(allGroups, query), query, summaries, launches);
      const legacy = libraryItems(libraryGroups(games, query), query, summaries, launches);
      const actual = libraryEntries(unsorted, summaries, organization, membership);
      const expected = libraryEntries(legacy, summaries, organization, membership);
      for (const key of ["name", "playtime", "lastPlayed", "added", "origin"]) {
        for (const descending of [false, true]) {
          assert.deepEqual(sortEntries(actual, key, descending), sortEntries(expected, key, descending),
            `${key}, descending=${descending}, query=${JSON.stringify(query)}, running=${launches.size > 0}`);
        }
      }
    }
  }
});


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


import assert from "node:assert/strict";
import { test } from "node:test";
import { createPaletteIndex, indexedPaletteResults, paletteResults, rankIndexedPaletteItems, rankPaletteItems } from "../src/lib/features/palette/palette-model.ts";

const item = (id, label, extra = {}) => ({ id, kind: "game", label, ...extra });
const items = [
  item("a", "Hollow Knight"),
  item("b", "Knight's Quest"),
  item("c", "Portal 2"),
  item("d", "Aspetto", { kind: "setting", keywords: "tema palétte colori" }),
  item("e", "Città dei Giochi"),
];

test("prefix matches beat word starts, which beat substrings", () => {
  assert.deepEqual(rankPaletteItems(items, "knight").map((entry) => entry.id), ["b", "a"]);
  assert.deepEqual(rankPaletteItems(items, "ollow").map((entry) => entry.id), ["a"]);
  assert.deepEqual(rankPaletteItems([item("x", "Subnautica"), item("y", "Nautical Sub")], "sub").map((entry) => entry.id), ["x", "y"]);
});

test("folds accents and case", () => {
  const index = createPaletteIndex(items);
  assert.deepEqual(rankIndexedPaletteItems(index, "CITTA"), [items[4]]);
  assert.deepEqual(rankIndexedPaletteItems(index, "  CITTA\u0300  "), [items[4]]);
  assert.deepEqual(rankIndexedPaletteItems(index, "PALETTE"), [items[3]]);
});

test("matches subsequences in order", () => {
  const index = createPaletteIndex(items);
  assert.deepEqual(rankIndexedPaletteItems(index, "hkn"), [items[0]]);
  assert.deepEqual(rankIndexedPaletteItems(index, "nkh"), []);
  assert.deepEqual(rankIndexedPaletteItems(index, "zzz"), []);
});

test("preserves ties in each rank", () => {
  const candidates = [
    item("s1", "A blue"),
    item("k1", "Studio", { keywords: "cabin" }),
    item("m1", "Crab"),
    item("w1", "City:Abbey"),
    item("p1", "Abacus"),
    item("s2", "A big"),
    item("k2", "Studio", { keywords: "table" }),
    item("m2", "Cabin"),
    item("w2", "Old-Abbey"),
    item("p2", "AB"),
  ];
  const expected = ["p1", "p2", "w1", "w2", "m1", "m2", "k1", "k2", "s1", "s2"];
  assert.deepEqual(rankIndexedPaletteItems(createPaletteIndex(candidates), "ab").map((entry) => entry.id), expected);
  assert.deepEqual(rankPaletteItems(candidates, "ab").map((entry) => entry.id), expected);
});

test("reindexes edited labels", () => {
  const entry = item("game", "Old title");
  const candidates = [entry];
  const oldIndex = createPaletteIndex(candidates);
  entry.label = "New title";
  const newIndex = createPaletteIndex(candidates);
  assert.deepEqual(rankIndexedPaletteItems(oldIndex, "new"), []);
  assert.deepEqual(rankIndexedPaletteItems(newIndex, "old"), []);
  assert.equal(rankIndexedPaletteItems(newIndex, "new")[0], entry);
  assert.equal(rankPaletteItems(candidates, "new")[0], entry);
});

test("returns the first items for empty queries", () => {
  const index = createPaletteIndex(items);
  assert.deepEqual(rankIndexedPaletteItems(index, ""), items);
  assert.deepEqual(rankIndexedPaletteItems(index, " \u0301 ", 2), items.slice(0, 2));
  assert.deepEqual(rankPaletteItems(items, "", 1), items.slice(0, 1));
});

test("handles nonpositive and fractional limits", () => {
  const index = createPaletteIndex(items);
  assert.deepEqual(rankIndexedPaletteItems(index, "", 0), []);
  assert.deepEqual(rankIndexedPaletteItems(index, "knight", -1), []);
  assert.deepEqual(rankIndexedPaletteItems(index, "knight", 1.5), [items[1]]);
});

test("limits each rank without losing later higher ranks", () => {
  const groups = ["Abacus", "City_Abbey", "Crab", "Studio", "A blue"].map((label, rank) =>
    Array.from({ length: 15 }, (_, n) => item(`${rank}:${n}`, label, rank === 3 ? { keywords: "table" } : {})),
  );
  for (const [rank, group] of groups.entries()) {
    const candidates = group.flatMap((_, n) => groups.slice(rank).map((bucket) => bucket[n]).reverse());
    const index = createPaletteIndex(candidates);
    assert.deepEqual(rankIndexedPaletteItems(index, "ab"), group.slice(0, 12));
    assert.deepEqual(rankIndexedPaletteItems(index, "ab", 2), group.slice(0, 2));
    assert.deepEqual(rankIndexedPaletteItems(index, "ab", 13), group.slice(0, 13));
    assert.deepEqual(rankIndexedPaletteItems(index, "ab", 17), groups.slice(rank).flat().slice(0, 17));
  }
});

test("appends the trimmed store search", () => {
  const entries = [{ ...items[2], icon: "play", run: () => {} }];
  const index = createPaletteIndex(entries);
  const translate = (message, [value] = []) => message.replace("{0}", value);
  const searches = [];
  const actions = { searchStore: (query) => searches.push(query) };
  const query = "  PORTAL  ";
  for (const results of [paletteResults(entries, query, translate, actions), indexedPaletteResults(index, query, translate, actions)]) {
    assert.deepEqual(results.map(({ id }) => id), ["c", "action:store-search"]);
    assert.equal(results[1].label, "Cerca nello Store: PORTAL");
    results[1].run();
  }
  assert.deepEqual(searches, ["PORTAL", "PORTAL"]);
  assert.deepEqual(indexedPaletteResults(index, "  ", translate, actions), entries);
});

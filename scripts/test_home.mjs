import assert from "node:assert/strict";
import { test } from "node:test";
import { monthCalendar, recentGames } from "../src/lib/features/home/home-model.ts";

test("recentGames aggregates playtime across installations sharing a steamAppId", () => {
  const games = [
    { id: "a", name: "Portal", steamAppId: 400 },
    { id: "b", name: "Portal Modded", steamAppId: 400 },
    { id: "c", name: "Solo", steamAppId: null },
  ];
  const summaries = [
    { gameId: "a", totalMilliseconds: 1000, activeSessions: 0, lastPlayedAt: 10 },
    { gameId: "b", totalMilliseconds: 2500, activeSessions: 1, lastPlayedAt: 20 },
    { gameId: "c", totalMilliseconds: 500, activeSessions: 0, lastPlayedAt: 5 },
  ];
  const recent = recentGames(games, summaries, ["a", "c"]);
  assert.equal(recent.length, 2);
  assert.deepEqual(recent[0].summary, {
    gameId: "a",
    totalMilliseconds: 3500,
    activeSessions: 1,
    lastPlayedAt: 20,
  });
  assert.equal(recent[1].summary.totalMilliseconds, 500);
});

test("calendar leaves days outside the month blank and expands to six weeks", () => {
  const october = monthCalendar(2026, 9);
  assert.deepEqual(october.cells.slice(0, 4), [null, null, null, 1]);
  assert.equal(october.cells.length, 35);
  assert.equal(october.cells[34], null);
  const august = monthCalendar(2026, 7);
  assert.equal(august.cells.length, 42);
  assert.equal(august.cells[35], 31);
  assert.deepEqual(august.cells.slice(36), Array(6).fill(null));
  assert.equal(monthCalendar(2024, 1).boundaries.length, 30);
});

test("calendar uses local midnights across daylight saving changes", () => {
  const previousTimezone = process.env.TZ;
  process.env.TZ = "Europe/Rome";
  try {
    const march = monthCalendar(2026, 2);
    assert.equal(march.boundaries[29] - march.boundaries[28], 23 * 3600000);
    const october = monthCalendar(2026, 9);
    assert.equal(october.boundaries[25] - october.boundaries[24], 25 * 3600000);
  } finally {
    if (previousTimezone === undefined) delete process.env.TZ;
    else process.env.TZ = previousTimezone;
  }
});

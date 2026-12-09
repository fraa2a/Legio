import assert from "node:assert/strict";
import { test } from "node:test";
import { formatRecapDate, recapBoundaries } from "../src/lib/features/recap/recap-model.ts";

function withTimezone(zone, run) {
  const previous = process.env.TZ;
  process.env.TZ = zone;
  try {
    run();
  } finally {
    if (previous === undefined) delete process.env.TZ;
    else process.env.TZ = previous;
  }
}

test("boundaries cover every local day of a year or month", () => {
  assert.equal(recapBoundaries({ mode: "year", year: 2024, month: 1 }).length, 367);
  assert.equal(recapBoundaries({ mode: "year", year: 2025, month: 1 }).length, 366);
  assert.equal(recapBoundaries({ mode: "month", year: 2024, month: 2 }).length, 30);
  assert.equal(recapBoundaries({ mode: "month", year: 2025, month: 12 }).length, 32);
});

test("boundaries follow local midnights across daylight saving", () => {
  withTimezone("Europe/Rome", () => {
    const march = recapBoundaries({ mode: "month", year: 2026, month: 3 });
    assert.equal(march[29] - march[28], 23 * 3600000);
    const year = recapBoundaries({ mode: "year", year: 2026, month: 1 });
    assert.equal(year.length, 366);
    assert.ok(year.slice(1).every((boundary, index) => boundary - year[index] >= 23 * 3600000 && boundary - year[index] <= 25 * 3600000));
  });
});

test("calendar dates are formatted without a time zone shift", () => {
  withTimezone("America/Los_Angeles", () => {
    assert.equal(formatRecapDate("2024-03-01", "en", { day: "numeric", month: "long" }), "March 1");
    assert.equal(formatRecapDate("2024-12-31", "it", { day: "numeric", month: "long", year: "numeric" }), "31 dicembre 2024");
  });
});

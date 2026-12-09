import assert from "node:assert/strict";
import { test } from "node:test";
import { monthCalendar } from "../src/lib/features/home/home-model.ts";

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

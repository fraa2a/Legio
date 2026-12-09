import assert from "node:assert/strict";
import { test } from "node:test";
import { buildSizeRows } from "../src/lib/features/settings/disk-usage-model.ts";

const game = (id, name, extra = {}) => ({ id, name, steamAppId: null, steamInstallPath: null, executablePath: `/games/${name}/run`, installationRoot: `/games/${name}`, ...extra });

// Uninstalling deletes files, so Steam games and games without an executable are never offered.
test("only games Legio installed can be uninstalled", () => {
  const rows = buildSizeRows(
    [game("a", "Alpha"), game("s", "Steam", { steamInstallPath: "/steam/Steam" }), game("n", "Manual", { executablePath: null })],
    [],
    [],
    [],
  );
  const removable = Object.fromEntries(rows.map((row) => [row.game.id, row.removable]));
  assert.deepEqual(removable, { a: true, s: false, n: false });
});

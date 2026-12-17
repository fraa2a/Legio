import assert from "node:assert/strict";
import { test } from "node:test";
import { createModuleLoader } from "./test_module_loader.mjs";

test("source-distinct versions retain names and stable selection IDs", async () => {
  const { load } = createModuleLoader({});
  const model = await import(await load("src/lib/features/store/source-status.ts"));
  const entries = ["one", "two", "three"].map((sourceId, index) => ({
    id: "release", sourceId, steamAppId: 400, name: "Portal", release: { version: String(index) },
    download: { url: "https://example.test/file.zip", sizeBytes: null },
  }));
  const manifest = { verified: [], unverified: entries };
  assert.equal(model.sourceReleasesFor(manifest, 400).length, 3);
  assert.equal(new Set(entries.map(model.sourceReleaseId)).size, 3);
  const sources = [{ id: "one", name: "SteamGG" }, { id: "two", name: "Other" }, { id: "three", name: "SteamGG" }];
  assert.deepEqual(entries.map(entry => model.sourceNameFor(entry, sources)), ["SteamGG", "Other", "SteamGG"]);
  const links = [{ sourceId: "two", url: "https://example.test/file.zip", version: "1", sizeBytes: 5, uris: ["https://mirror.test/b"] }];
  assert.deepEqual(entries.map(entry => model.releaseLinksFor(entry, links)?.uris), [undefined, ["https://mirror.test/b"], undefined]);
});

test("releases sharing a source URL keep separate link results", async () => {
  const { load } = createModuleLoader({});
  const { releaseLinksFor } = await import(await load("src/lib/features/store/source-status.ts"));
  const shared = { sourceId: "source", url: "https://example.test/game.zip", version: "1" };
  const entry = { id: "second", sourceId: shared.sourceId, download: { url: shared.url }, release: { version: shared.version } };
  const links = [
    { ...shared, releaseId: "first", uris: [] },
    { ...shared, releaseId: "second", uris: ["https://example.test/fallback.zip"] },
  ];
  assert.deepEqual(releaseLinksFor(entry, links)?.uris, links[1].uris);
});

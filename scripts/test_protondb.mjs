import assert from "node:assert/strict";
import { test } from "node:test";
import { createModuleLoader } from "./test_module_loader.mjs";

const { load } = createModuleLoader({});
const links = await import(await load("src/lib/features/library/game-links.ts"));

const sources = (overrides = {}) => ({ steamAppId: 620, thunderstoreCommunity: null, linux: false, ...overrides });
const urls = (list) => Object.fromEntries(list.map((link) => [link.kind, link.url]));

test("builds links from the Steam App ID", () => {
  assert.deepEqual(urls(links.gameLinks(sources())), {
    pcgamingwiki: "https://www.pcgamingwiki.com/api/appid.php?appid=620",
    steam: "https://store.steampowered.com/app/620",
  });
});

test("shows no links without usable identifiers", () => {
  assert.deepEqual(links.gameLinks(sources({ steamAppId: null, linux: true })), []);
  for (const steamAppId of [0, -5, 1.5, Number.NaN, Number.MAX_SAFE_INTEGER + 2]) {
    assert.deepEqual(links.gameLinks(sources({ steamAppId, linux: true })), [], String(steamAppId));
  }
});

test("rejects a malformed community identifier", () => {
  for (const thunderstoreCommunity of ["", "../x", "a/b", "a b", "https://evil.test", "a?b=1", "-start", "x".repeat(65)]) {
    assert.deepEqual(links.gameLinks(sources({ steamAppId: null, thunderstoreCommunity })), [], thunderstoreCommunity);
  }
});


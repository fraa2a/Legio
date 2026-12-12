import assert from "node:assert/strict";
import { test } from "node:test";
import { artworkPacket, createModuleLoader, dataModule } from "./test_module_loader.mjs";

const { load } = createModuleLoader({
  "@tauri-apps/api/core": dataModule("export const invoke = (...args) => globalThis.cacheInvoke(...args);"),
  "src/lib/i18n": dataModule(`import { writable } from "${import.meta.resolve("svelte/store")}"; export const language = writable("en"); export const t = s => s;`),
});
const images = await import(await load("src/lib/services/steam-details.ts"));
const logging = await import(await load("src/lib/services/application-log.ts"));
logging.setApplicationLoggingEnabled(false);
const request = (steamAppId, asset, fallbackAsset = null) => ({ steamAppId, asset, fallbackAsset, index: null, version: null, full: false });
const packet = (refreshAfter = Date.now() + 60_000) => artworkPacket({ bytes: [1, 2], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter });

test("identical assets share an in-flight download and object URL across fallback policies", async () => {
  const completions = [];
  globalThis.cacheInvoke = () => new Promise(resolve => completions.push(resolve));
  const a = images.loadSteamImage(request(903, "hero"));
  const b = images.loadSteamImage(request(903, "hero", "header"));
  assert.equal(completions.length, 1, "fallback choice must not duplicate the primary request");
  completions[0](packet());
  const [first, second] = await Promise.all([a, b]);
  assert.equal(first.url, second.url);
});

test("a fallback reuses the header cache without substituting it for a caller requiring a hero", async () => {
  const calls = [];
  globalThis.cacheInvoke = (_command, args) => {
    if (_command === "cancel_artwork_request") return Promise.resolve();
    calls.push(args.asset);
    return args.asset === "hero" ? Promise.reject(new Error("missing hero")) : Promise.resolve(packet());
  };
  const header = await images.loadSteamImage(request(904, "header"));
  const fallback = await images.loadSteamImage(request(904, "hero", "header"));
  assert.equal(fallback.url, header.url);
  assert.deepEqual(calls, ["header", "hero"]);
  assert.equal(images.peekSteamImage(request(904, "hero")), undefined);
  assert.equal(images.peekSteamImage(request(904, "hero", "header")).url, header.url);
  await assert.rejects(images.loadSteamImage(request(904, "hero")), /missing hero/);
});

test("manual refresh retries the original asset after a fallback was displayed", async () => {
  let missing = true;
  globalThis.cacheInvoke = (command, args) => {
    if (command === "cancel_artwork_request") return Promise.resolve();
    if (args.policy === "force_refresh") missing = false;
    if (args.asset === "hero" && missing) return Promise.reject(new Error("missing hero"));
    return Promise.resolve(packet());
  };
  const heroRequest = request(905, "hero", "header");
  const previous = await images.loadSteamImage(heroRequest);
  const retained = images.retainSteamImage(heroRequest);
  await images.refreshSteamImages(905);
  assert.ok(images.peekSteamImage(request(905, "hero")), "manual refresh must retry the original hero");
  assert.notEqual(images.peekSteamImage(heroRequest).url, previous.url);
  retained.release();
});

test("manual refresh keeps a missing hero fallback in the shared header cache", async () => {
  globalThis.cacheInvoke = (command, args) => {
    if (command === "cancel_artwork_request") return Promise.resolve();
    return args.asset === "hero" ? Promise.reject(new Error("missing hero")) : Promise.resolve(packet());
  };
  const heroRequest = request(906, "hero", "header");
  await images.loadSteamImage(heroRequest);
  await images.refreshSteamImages(906);
  assert.equal(images.peekSteamImage(request(906, "hero")), undefined);
  assert.equal(images.peekSteamImage(heroRequest).url, images.peekSteamImage(request(906, "header")).url);
});

test("manual refresh does not put current-monitor bytes in an old fallback profile", async () => {
  const { artworkDisplayWidth } = await import(await load("src/lib/stores/artwork-display.ts"));
  const calls = [];
  globalThis.cacheInvoke = (command, args) => {
    if (command === "cancel_artwork_request") return Promise.resolve();
    calls.push(args.asset);
    return args.asset === "hero" ? Promise.reject(new Error("missing hero")) : Promise.resolve(packet());
  };
  await images.loadSteamImage({ ...request(908, "hero", "header"), displayWidth: 1920 });
  calls.length = 0;
  artworkDisplayWidth.set(2560);
  try {
    await images.refreshSteamImages(908);
    assert.deepEqual(calls, ["header"]);
  } finally { artworkDisplayWidth.set(1920); }
});

test("page opening with an expired fallback retries the original asset and publishes its recovered image", async () => {
  let missing = true;
  const calls = [];
  globalThis.cacheInvoke = (_command, args) => {
    if (_command === "cancel_artwork_request") return Promise.resolve();
    calls.push(args.asset);
    if (args.asset === "hero" && missing) return Promise.reject(new Error("missing hero"));
    return Promise.resolve(packet());
  };
  const heroRequest = request(909, "hero", "header");
  await images.loadSteamImage(heroRequest);
  missing = false;
  const now = Date.now;
  Date.now = () => now() + 61_000;
  try {
    await images.refreshSteamImagesOnOpen(909, { requestId: "open-909", origin: "visible", release() {} });
    assert.ok(images.peekSteamImage(request(909, "hero")));
    assert.deepEqual(calls, ["hero", "header", "header", "hero"]);
  } finally { Date.now = now; }
});

test("releasing a recovered primary does not evict a fallback still used by another consumer", async () => {
  let missing = true;
  const revoked = [];
  const revoke = URL.revokeObjectURL;
  URL.revokeObjectURL = url => { revoked.push(url); revoke(url); };
  globalThis.cacheInvoke = (_command, args) => args.asset === "hero" && missing
    ? Promise.reject(new Error("missing hero")) : Promise.resolve(packet());
  const aRequest = request(910, "hero", "header");
  const bRequest = request(910, "hero", "header");
  try {
    await images.loadSteamImage(aRequest);
    const a = images.retainSteamImage(aRequest);
    missing = false;
    await images.loadSteamImage(request(910, "hero"));
    const b = images.retainSteamImage(bRequest);
    b.release();
    for (let i = 0; i < 130; i++) await images.loadSteamImage(request(10000 + i, "header"));
    assert.equal(revoked.includes(a.url), false, "the live fallback must remain retained");
    a.release();
  } finally { URL.revokeObjectURL = revoke; }
});


test("failed page-open refresh preserves the fallback successful-fetch age", async () => {
  let offline = false;
  const now = Date.now;
  globalThis.cacheInvoke = (_command, args) => args.asset === "hero" || offline
    ? Promise.reject(new Error("offline")) : Promise.resolve(packet());
  const heroRequest = request(912, "hero", "header");
  await images.loadSteamImage(heroRequest);
  const previousAge = images.peekSteamImage(heroRequest).refreshAt;
  const expired = now() + 61_000;
  Date.now = () => expired;
  offline = true;
  try {
    await assert.rejects(images.refreshSteamImagesOnOpen(912, { requestId: "open-912", origin: "visible", release() {} }));
    const retained = images.retainSteamImage(heroRequest);
    try { assert.equal(retained.refreshAt, previousAge); }
    finally { retained.release(); }
  } finally { Date.now = now; }
});

const settle = () => new Promise(resolve => setImmediate(resolve));
const stagedPacket = token => artworkPacket({ bytes: [1, 2], contentType: "image/webp", stale: false, cacheWarning: null, refreshAfter: Date.now() + 432_000_000, replacementToken: token });
test("cached_image_survives_pending_refresh", async () => {
  const imageRequest = request(930, "hero"); const calls = []; let complete;
  globalThis.cacheInvoke = (command, args) => {
    calls.push(command);
    if (command === "get_steam_asset" && args.policy === "force_refresh") return new Promise(resolve => { complete = resolve; });
    return Promise.resolve(packet());
  };
  const old = await images.loadSteamImage(imageRequest);
  const refresh = images.refreshSteamImages(930); await settle();
  assert.equal(images.peekSteamImage(imageRequest).url, old.url);
  complete(packet()); await refresh;
});
test("replacement_waits_for_display_decode", async () => {
  const imageRequest = request(931, "hero"); const old = await images.loadSteamImage(imageRequest);
  let decode; const acknowledgements = [];
  globalThis.Image = class { decode() { return new Promise(resolve => { decode = resolve; }); } };
  globalThis.cacheInvoke = async (command, args) => {
    if (command === "get_steam_asset") return stagedPacket("candidate-931");
    if (command === "finish_steam_asset_update") { acknowledgements.push(args); return { cacheWarning: null }; }
  };
  try {
    const refresh = images.refreshSteamImages(931); await settle();
    assert.equal(images.peekSteamImage(imageRequest).url, old.url);
    assert.equal(acknowledgements.length, 0);
    decode(); await refresh;
    assert.notEqual(images.peekSteamImage(imageRequest).url, old.url);
    assert.deepEqual(acknowledgements, [{ token: "candidate-931", outcome: "displayed" }]);
  } finally { delete globalThis.Image; }
});
test("releasing_old_generation_does_not_revoke_another_consumer", async () => {
  globalThis.cacheInvoke = async command => command === "finish_steam_asset_update" ? { cacheWarning: null } : packet();
  const imageRequest = request(932, "header"); const old = await images.loadSteamImage(imageRequest);
  const a = images.retainSteamImage(imageRequest); const b = images.retainSteamImage(imageRequest);
  const revoked = []; const original = URL.revokeObjectURL; URL.revokeObjectURL = url => { revoked.push(url); original(url); };
  try {
    await images.refreshSteamImages(932); a.release(); assert.ok(!revoked.includes(old.url));
    b.release(); assert.ok(revoked.includes(old.url));
  } finally { URL.revokeObjectURL = original; }
});
test("consumerless_request_cancels_native_work", async () => {
  const calls = []; let complete;
  globalThis.cacheInvoke = (command, args) => { calls.push([command, args]); if (command === "get_steam_asset") return new Promise(resolve => { complete = resolve; }); return Promise.resolve({ cacheWarning: null }); };
  const a = images.acquireSteamImage(request(935, "hero"), "visible"); const b = images.acquireSteamImage(request(935, "hero"), "visible");
  a.release(); assert.equal(calls.filter(([cmd]) => cmd === "cancel_artwork_request").length, 0);
  b.release(); assert.equal(calls.filter(([cmd]) => cmd === "cancel_artwork_request").length, 1);
  complete(stagedPacket("abandoned-935")); await Promise.allSettled([a.promise, b.promise]);
  assert.ok(calls.some(([cmd, args]) => cmd === "finish_steam_asset_update" && args.outcome === "abandoned"));
});
test("rejected replacement retains the decoded previous image", async () => {
  globalThis.cacheInvoke = async () => packet(); const imageRequest = request(936, "hero"); const old = await images.loadSteamImage(imageRequest);
  const outcomes = []; globalThis.Image = class { async decode() { throw new Error("decode failed"); } };
  globalThis.cacheInvoke = async (command, args) => { if (command === "get_steam_asset") return stagedPacket("rejected-936"); if (command === "finish_steam_asset_update") { outcomes.push(args.outcome); return { cacheWarning: null }; } };
  try { await assert.rejects(images.refreshSteamImages(936)); assert.equal(images.peekSteamImage(imageRequest).url, old.url); assert.deepEqual(outcomes, ["rejected"]); } finally { delete globalThis.Image; }
});
test("an opened game checks assets that finish their initial cached read later", async () => {
  const policies = []; let update; const controller = new AbortController();
  globalThis.cacheInvoke = async (command, args) => {
    if (command !== "get_steam_asset") return { cacheWarning: null };
    policies.push(args.policy);
    if (args.policy === "refresh_if_expired") return new Promise(resolve => { update = resolve; });
    return artworkPacket({ bytes: [1, 2], contentType: "image/png", stale: true, cacheWarning: null, refreshAfter: 0 });
  };
  await images.refreshSteamImagesOnOpen(941, { requestId: "open-941", origin: "visible", signal: controller.signal, release() {} });
  const consumer = images.acquireSteamImage(request(941, "hero"), "visible");
  const old = await consumer.promise; await settle();
  assert.deepEqual(policies, ["cache_or_fetch", "refresh_if_expired"]);
  assert.equal(images.peekSteamImage(request(941, "hero")).url, old.url);
  update(packet()); await settle(); consumer.release(); controller.abort();
});

test("artwork phase logging is opt-in and cannot delay image publication", async () => {
  const records = [];
  globalThis.cacheInvoke = (command, args) => {
    if (command === "report_application_event") { records.push(args); return new Promise(() => {}); }
    return Promise.resolve(packet());
  };
  logging.setApplicationLoggingEnabled(false);
  await images.loadSteamImage(request(996, "hero"));
  assert.equal(records.length, 0);
  logging.setApplicationLoggingEnabled(true);
  try {
    const image = await images.loadSteamImage(request(997, "hero"));
    assert.ok(image.url); assert.equal(records.length, 1);
    assert.equal(records[0].event, "artwork");
    assert.match(records[0].message, /publication_ms=/);
    // request_id is a random UUID that can contain the digits 997 by chance.
    const message = records[0].message.replace(/request_id=\S+/, "");
    assert.ok(!message.includes("blob:") && !message.includes("https:") && !message.includes("997"));
  } finally { logging.setApplicationLoggingEnabled(false); }
});

test("reopening a game replaces cancelled refresh demand", async () => {
  const { createArtworkWork } = await import(await load("src/lib/services/artwork-work.ts"));
  const waiting = [];
  globalThis.cacheInvoke = (command, args) => {
    if (command !== "get_steam_asset") return Promise.resolve();
    return args.policy === "cache_or_fetch" ? Promise.resolve(packet()) : new Promise(resolve => waiting.push(resolve));
  };
  await images.loadSteamImage(request(998, "hero"));
  const oldWork = createArtworkWork(998, "visible"); const old = images.refreshSteamImagesOnOpen(998, oldWork);
  oldWork.release();
  const work = createArtworkWork(998, "visible"); const current = images.refreshSteamImagesOnOpen(998, work);
  try {
    for (let i=0;i<10;i++) await Promise.resolve();
    assert.equal(waiting.length, 2, "a new opening must not inherit abandoned refresh work");
    waiting[1](packet()); await current;
    waiting[0](packet()); await old;
  } finally { work.release(); }
});

test("explicit refresh waits for an opening check then performs a force fetch", async () => {
  const policies = []; let finish;
  globalThis.cacheInvoke = (command, args) => {
    if (command !== "get_steam_asset") return Promise.resolve();
    policies.push(args.policy);
    return args.policy === "refresh_if_expired" ? new Promise(resolve => { finish = resolve; }) : Promise.resolve(packet());
  };
  await images.loadSteamImage(request(995, "hero"));
  const opening = images.refreshSteamImagesOnOpen(995, { requestId: "open-force", origin: "visible", release() {} });
  const explicit = images.refreshSteamImages(995);
  finish(packet()); await Promise.all([opening, explicit]);
  assert.deepEqual(policies, ["cache_or_fetch", "refresh_if_expired", "force_refresh"]);
});


test("opening details never refreshes permanent Library card artwork or icons", async () => {
  const calls = [];
  globalThis.cacheInvoke = (command, args) => {
    if (command === "cancel_artwork_request") return Promise.resolve();
    calls.push(args);
    return Promise.resolve(packet());
  };
  for (const asset of ["hero_blur", "client_icon", "library_capsule", "library_header", "logo"]) await images.loadSteamImage(request(7991, asset));
  calls.length = 0;
  await images.refreshSteamImagesOnOpen(7991, { requestId: "opening-permanent", origin: "visible", release() {} });
  assert.equal(calls.length, 0);
  await images.refreshSteamImages(7991);
  assert.equal(calls.filter(args => args.policy === "force_refresh").length, 5);
});


test("cancelled page refresh never starts a fallback after a late failure", async () => {
  const req = request(8088, "hero", "header");
  const calls = [];
  let rejectHero;
  globalThis.cacheInvoke = (command, args) => {
    if (command !== "get_steam_asset") return Promise.resolve();
    calls.push(args.asset);
    if (args.asset === "hero" && args.policy === "refresh_if_expired") return new Promise((_resolve, reject) => { rejectHero = reject; });
    return Promise.resolve(packet());
  };
  await images.loadSteamImage(req);
  const controller = new AbortController();
  const refresh = images.refreshSteamImagesOnOpen(8088, { requestId: "cancel-refresh", origin: "visible", signal: controller.signal, release() {} });
  controller.abort();
  rejectHero(new Error("late failure"));
  await refresh;
  assert.deepEqual(calls, ["hero", "hero"]);
});

test("per-asset subscriptions notify only affected keys and active fallback aliases", async () => {
  let heroMissing = true;
  const heroRefreshAfter = Date.now() + 60_000;
  let headerRefreshAfter = heroRefreshAfter;
  globalThis.cacheInvoke = (command, args) => {
    if (command === "cancel_artwork_request") return Promise.resolve();
    if (args.steamAppId === 9103 && args.asset === "hero") {
      if (heroMissing) return Promise.reject(new Error("missing hero"));
      return Promise.resolve(artworkPacket({ bytes: [3, 4], contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: heroRefreshAfter }));
    }
    return Promise.resolve(packet(headerRefreshAfter));
  };
  const reqA = request(9101, "hero");
  const reqB = request(9102, "hero");
  const reqFallback = request(9103, "hero", "header");
  const reqPrimaryOnly = request(9103, "hero");
  const reqHeader = request(9103, "header");
  const counts = { a: 0, b: 0, fallback: 0, primaryOnly: 0, header: 0 };
  const unsubscribes = [
    images.subscribeSteamImage(reqA, () => { counts.a++; }),
    images.subscribeSteamImage(reqB, () => { counts.b++; }),
    images.subscribeSteamImage(reqFallback, () => { counts.fallback++; }),
    images.subscribeSteamImage(reqPrimaryOnly, () => { counts.primaryOnly++; }),
    images.subscribeSteamImage(reqHeader, () => { counts.header++; }),
  ];
  try {
    await images.loadSteamImage(reqA);
    assert.deepEqual(counts, { a: 1, b: 0, fallback: 0, primaryOnly: 0, header: 0 });
    await images.loadSteamImage(reqB);
    assert.deepEqual(counts, { a: 1, b: 1, fallback: 0, primaryOnly: 0, header: 0 });
    await images.loadSteamImage(reqHeader);
    assert.deepEqual(counts, { a: 1, b: 1, fallback: 0, primaryOnly: 0, header: 1 });
    await images.loadSteamImage(reqFallback);
    assert.deepEqual(counts, { a: 1, b: 1, fallback: 1, primaryOnly: 0, header: 1 });
    await images.refreshSteamImages(9103);
    assert.ok(counts.header > 1, "refreshing header must notify direct header subscribers");
    assert.equal(counts.fallback, counts.header, "each header publish must notify active fallback aliases");
    assert.equal(counts.primaryOnly, 0, "header refresh must not notify callers without a header fallback");
    assert.equal(counts.a, 1);
    assert.equal(counts.b, 1);
    const headerBeforeRecovery = counts.header;
    const fallbackBeforeRecovery = counts.fallback;
    heroMissing = false;
    const recoveredHero = await images.loadSteamImage(reqPrimaryOnly);
    assert.equal(counts.primaryOnly, 1);
    assert.equal(counts.fallback, fallbackBeforeRecovery + 1, "primary recovery must notify the fallback caller once");
    assert.equal(counts.header, headerBeforeRecovery, "primary recovery must not notify the old fallback target");
    assert.equal(images.peekSteamImage(reqFallback).url, recoveredHero.url);
    const open = () => images.refreshSteamImagesOnOpen(9103, { requestId: "open-9103", origin: "visible", release() {} });
    await open();
    assert.equal(counts.header, headerBeforeRecovery, "an unchanged header must not publish");
    headerRefreshAfter += 60_000;
    await open();
    assert.equal(counts.header, headerBeforeRecovery + 1);
    assert.equal(counts.fallback, fallbackBeforeRecovery + 1, "header refresh after primary recovery must not notify the invalidated alias");
    assert.equal(counts.primaryOnly, 1);
  } finally {
    for (const unsubscribe of unsubscribes) unsubscribe();
  }
});

test("reverse-order consumer close revokes retired generation only on last release without skewing idle count", async () => {
  globalThis.cacheInvoke = async command => command === "finish_steam_asset_update" ? { cacheWarning: null } : packet();
  const req = request(9110, "header");
  const gen1 = await images.loadSteamImage(req);
  const first = images.retainSteamImage(req);
  const second = images.retainSteamImage(req);
  const revoked = [];
  const original = URL.revokeObjectURL;
  URL.revokeObjectURL = url => { revoked.push(url); original(url); };
  try {
    await images.refreshSteamImages(9110);
    second.release();
    assert.equal(revoked.includes(gen1.url), false, "closing the second consumer first must not revoke while the first holds a lease");
    first.release();
    assert.equal(revoked.includes(gen1.url), true, "closing the remaining consumer must revoke the retired generation");
    const batch = [];
    for (let i = 0; i < 128; i++) batch.push(await images.loadSteamImage(request(20000 + i, "header")));
    assert.equal(revoked.includes(batch[0].url), false, "releasing a retired generation must not inflate idle count");
    assert.equal(images.peekSteamImage(request(20000, "header"))?.url, batch[0].url);
  } finally { URL.revokeObjectURL = original; }
});

test("incremental idle pruning enforces count, byte budget, LRU order, and fallback cleanup", async () => {
  const revoked = [];
  const original = URL.revokeObjectURL;
  URL.revokeObjectURL = url => { revoked.push(url); original(url); };
  const tenMiB = new Uint8Array(10 * 1024 * 1024);
  globalThis.cacheInvoke = (command, args) => {
    if (command === "cancel_artwork_request") return Promise.resolve();
    if (args.steamAppId === 9120 && args.asset === "hero") return Promise.reject(new Error("missing hero"));
    if (args.steamAppId >= 22000 && args.steamAppId < 22010) {
      return Promise.resolve(artworkPacket({ bytes: tenMiB, contentType: "image/png", stale: false, cacheWarning: null, refreshAfter: Date.now() + 60_000 }));
    }
    return Promise.resolve(packet());
  };
  let pin;
  const retainedLarge = [];
  try {
    const fallbackReq = request(9120, "hero", "header");
    const fallbackHeader = await images.loadSteamImage(fallbackReq);
    const touchedReq = request(9122, "header");
    const touched = await images.loadSteamImage(touchedReq);
    const pinnedReq = request(9121, "header");
    await images.loadSteamImage(pinnedReq);
    pin = images.retainSteamImage(pinnedReq);
    for (let i = 0; i < 126; i++) await images.loadSteamImage(request(21000 + i, "header"));
    assert.equal(revoked.includes(fallbackHeader.url), false);
    assert.equal(images.peekSteamImage(touchedReq)?.url, touched.url);
    await images.loadSteamImage(request(21126, "header"));
    assert.equal(revoked.includes(fallbackHeader.url), true, "oldest idle entry must be evicted once idle count exceeds 128");
    assert.equal(images.peekSteamImage(request(9120, "header")), undefined);
    assert.equal(images.peekSteamImage(fallbackReq), undefined, "evicting a fallback target must remove its fallback alias");
    assert.equal(images.peekSteamImage(touchedReq)?.url, touched.url, "LRU touch must protect the touched entry from eviction");
    assert.equal(revoked.includes(pin.url), false, "retained entries must not be evicted or counted as idle");
    pin.release();
    pin = undefined;

    const large0 = await images.loadSteamImage(request(22000, "header"));
    const large1 = await images.loadSteamImage(request(22001, "header"));
    const large2 = await images.loadSteamImage(request(22002, "header"));
    assert.equal(revoked.includes(large0.url), false);
    assert.equal(revoked.includes(large1.url), false);
    assert.equal(revoked.includes(large2.url), false);
    const large3 = await images.loadSteamImage(request(22003, "header"));
    assert.equal(revoked.includes(large0.url), true, "exceeding the 32 MiB idle byte budget must evict the oldest idle image");
    assert.equal(revoked.includes(large1.url), false);
    assert.equal(revoked.includes(large3.url), false);

    retainedLarge.push(
      images.retainSteamImage(request(22001, "header")),
      images.retainSteamImage(request(22002, "header")),
      images.retainSteamImage(request(22003, "header")),
    );
    const large4 = await images.loadSteamImage(request(22004, "header"));
    const large5 = await images.loadSteamImage(request(22005, "header"));
    const large6 = await images.loadSteamImage(request(22006, "header"));
    assert.equal(revoked.includes(large4.url), false);
    assert.equal(revoked.includes(large5.url), false);
    assert.equal(revoked.includes(large6.url), false);

    retainedLarge.shift().release();
    assert.equal(revoked.includes(large1.url), false, "released key stays protected on its own release");
    assert.equal(revoked.includes(large4.url), true, "releasing a retained image back to idle must prune when idle bytes exceed 32 MiB");
  } finally {
    pin?.release();
    for (const item of retainedLarge) item?.release();
    URL.revokeObjectURL = original;
  }
});

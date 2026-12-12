import assert from "node:assert/strict";
import { test } from "node:test";
import { createModuleLoader, dataModule } from "./test_module_loader.mjs";
const mocks = {
  "src/lib/i18n": dataModule(`
    import { writable } from ${JSON.stringify(import.meta.resolve("svelte/store"))};
    export const language = writable("en");
    export const t = s => s;
  `),
};
const { load } = createModuleLoader(mocks);

test("formatters follow language and region", async (context) => {
  const { language } = await import(await load("src/lib/i18n"));
  const { regionalLocale, formatBytes, formatDate, formatRelativeTime, formatDateTime } =
    await import(await load("src/lib/utils/format.ts"));
  const navigator = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  context.after(() => {
    if (navigator) Object.defineProperty(globalThis, "navigator", navigator);
    else delete globalThis.navigator;
    language.set("en");
  });
  delete globalThis.navigator;

  const date = new Date("2026-10-26T12:00:00Z");
  const styles = { dateStyle: "short", timeStyle: "short" };
  const size = 1536 * 1024 * 1024;
  for (const [locale, bytes, yesterday] of [["en", "1.5 GB", "yesterday"], ["it", "1,5 GB", "ieri"], ["en", "1.5 GB", "yesterday"]]) {
    language.set(locale);
    assert.equal(regionalLocale(locale), locale);
    assert.equal(formatBytes(1023), "1023 B");
    assert.equal(formatBytes(size), bytes);
    assert.equal(formatDate(date), date.toLocaleDateString(locale));
    assert.equal(formatRelativeTime(0, 86400000), yesterday);
    assert.equal(formatDateTime(+date / 1000), date.toLocaleString(locale, styles));
  }
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { languages: ["it-IT", "en-GB"] } });
  assert.equal(regionalLocale("en"), "en-GB");
  assert.equal(formatDate(date), date.toLocaleDateString("en-GB"));
  language.set("it");
  assert.equal(regionalLocale("it"), "it-IT");
  assert.equal(formatDateTime(+date / 1000), date.toLocaleString("it-IT", styles));
});

test("date options keep native semantics", async () => {
  const { formatDate, formatDateTime } = await import(await load("src/lib/utils/format.ts"));
  const date = new Date("2026-10-26T12:00:00Z");
  for (const options of [
    {}, { month: "long", year: "numeric" }, { hour: "numeric", timeZone: "UTC" },
    Object.create({ dateStyle: "long", timeZone: "UTC" }), { get dateStyle() { return "full"; } },
  ]) {
    assert.equal(formatDate(date, "en", options), date.toLocaleDateString("en", options));
  }
  assert.throws(() => formatDate(date, "en", { timeStyle: "short" }), TypeError);
  assert.equal(formatDate("invalid", "en", { timeStyle: "short" }), "Invalid Date");
  assert.equal(formatDateTime(NaN, "en"), "Invalid Date");
});

test("dates follow zone and DST changes", async (context) => {
  const { formatDate, formatDateTime } = await import(await load("src/lib/utils/format.ts"));
  const previous = process.env.TZ;
  context.after(() => {
    if (previous === undefined) delete process.env.TZ;
    else process.env.TZ = previous;
  });
  const styles = { dateStyle: "short", timeStyle: "short" };
  const dates = [new Date("2026-01-15T04:30:00Z"), new Date("2026-07-15T04:30:00Z")];
  for (const zone of ["UTC", "America/New_York", "UTC"]) {
    process.env.TZ = zone;
    for (const date of dates) {
      assert.equal(formatDate(date, "en"), date.toLocaleDateString("en"));
      assert.equal(formatDateTime(+date / 1000, "en"), date.toLocaleString("en", styles));
    }
  }
  for (const timeZone of ["+02:00", "-05:00"]) {
    const options = { timeZone, dateStyle: "full" };
    assert.equal(formatDate(dates[0], "en", options), dates[0].toLocaleDateString("en", options));
  }
});

test("formatter caches reuse entries and evict", async (context) => {
  const { load } = createModuleLoader(mocks);
  const { formatBytes, formatDate, formatRelativeTime, formatDateTime } = await import(await load("src/lib/utils/format.ts"));
  const count = (name) => {
    const Format = Intl[name];
    const spy = context.mock.method(Intl, name, function (...args) { return new Format(...args); });
    // A no-argument date formatter is only a system zone probe.
    return () => spy.mock.calls.filter(({ arguments: args }) => args.length > 0).length;
  };
  const numberCalls = count("NumberFormat");
  const relativeCalls = count("RelativeTimeFormat");
  const dateCalls = count("DateTimeFormat");
  const options = { timeZone: "UTC", month: "long" };
  for (const dateOptions of [options, { month: "long", timeZone: "UTC" }]) {
    formatBytes(2048, "en");
    assert.equal(formatRelativeTime(0, 59000, "en"), "now");
    assert.equal(formatRelativeTime(3600000, 0, "en"), "in 1 hour");
    formatDate(0, "en");
    formatDate(0, "en", {});
    formatDate(0, "en", dateOptions);
    formatDateTime(0, "en");
  }
  assert.deepEqual([numberCalls(), relativeCalls(), dateCalls()], [1, 1, 3]);

  for (let minute = 0; minute < 32; minute++) {
    formatDate(0, "en", { ...options, timeZone: `+00:${String(minute).padStart(2, "0")}` });
  }
  assert.equal(dateCalls(), 35);
  formatDate(0, "en", options);
  assert.equal(dateCalls(), 36);
});

test("download progress stays finite and bounded for every consumer", async () => {
  const { downloadProgressPercent } = await import(await load("src/lib/services/downloads.ts"));
  for (const [downloadedBytes, sizeBytes, expected] of [
    [25, 100, 25], [120, 100, 100], [-1, 100, 0], [1, 0, 0],
    [1, -1, 0], [NaN, 100, 0], [Infinity, 100, 0], [1, Infinity, 0],
  ]) {
    assert.equal(downloadProgressPercent({ downloadedBytes, sizeBytes }), expected);
  }
});

test("environment maps preserve own properties and reject duplicate special keys", async () => {
  const { parseMap } = await import(await load("src/lib/services/launch-fields.ts"));
  const result = parseMap("__proto__=value\nconstructor=other", "Environment");
  assert.equal(Object.hasOwn(result, "__proto__"), true);
  assert.equal(result.__proto__, "value");
  assert.equal(result.constructor, "other");
  assert.throws(() => parseMap("__proto__=first\n__proto__=second", "Environment"));
});

test("closing a draft waits for its current save then flushes the latest revision", async () => {
  const { createSaveQueue } = await import(await load("src/lib/services/save-queue.ts"));
  const queue = createSaveQueue();
  const calls = [];
  let done;
  const pending = queue.run(async () => { calls.push("first"); await new Promise(resolve => { done = resolve; }); });
  assert.equal(queue.run(async () => { throw new Error("must coalesce"); }), pending);
  const closing = queue.flush(async () => { calls.push("latest"); });
  assert.deepEqual(calls, ["first"]);
  done();
  await closing;
  assert.deepEqual(calls, ["first", "latest"]);
  await assert.rejects(queue.run(async () => { throw new Error("failed"); }), /failed/);
  await queue.run(async () => { calls.push("retry"); });
  assert.equal(calls.at(-1), "retry");
});

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { test } from "node:test";
import { compareWithBudget, hasRegression, summaryMarkdown } from "../tools/app-smoke/budget.mjs";
import { descendants, parseKibibytes, parseProcStat } from "../tools/app-smoke/processes.mjs";
import { readStartupEntries, rendererStartup, startupPhases } from "../tools/app-smoke/startup-results.mjs";
import { markStartup, markStartupCover } from "../src/lib/utils/startup-metrics.ts";
import { runInNewContext } from "node:vm";

function readStartup(performance) {
  return runInNewContext(`(function () { ${readStartupEntries} })(phases)`, { performance, phases: startupPhases });
}

test("renderer and WebDriver clocks stay separate", () => {
  const perf = {
    getEntriesByName(name, type) {
      if (type === "mark" && name === "legio:entry") return [{ startTime: 50 }];
      if (type === "mark" && name === "legio:shell-mounted") return [{ startTime: 70 }];
      if (type === "measure" && name === "legio:entry-to-shell-mounted") return [{ duration: 20 }];
      return [];
    },
  };
  const result = JSON.parse(JSON.stringify({ metrics: { startupMs: 1800 }, rendererStartup: rendererStartup(readStartup(perf)) }));
  assert.deepEqual(result.metrics, { startupMs: 1800 });
  assert.deepEqual(result.rendererStartup.marksMs, {
    entryMs: 50, bootstrapInfoMs: null, shellMountedMs: 70, firstFrameMs: null, routeUsableMs: null,
    firstCoverDecodedMs: null, recoveryReadyMs: null, hydrateCompleteMs: null,
  });
  assert.deepEqual(result.rendererStartup.entryToPhaseMs, {
    bootstrapInfoMs: null, shellMountedMs: 20, firstFrameMs: null, routeUsableMs: null,
    firstCoverDecodedMs: null, recoveryReadyMs: null, hydrateCompleteMs: null,
  });
  assert.deepEqual(rendererStartup(readStartup(undefined)), rendererStartup());
});

test("first successful cover decode is recorded once", async () => {
  const timing = globalThis.performance;
  const mark = Object.getOwnPropertyDescriptor(timing, "mark");
  Object.defineProperty(timing, "mark", { value: undefined, configurable: true });
  try {
    markStartup("entry");
    assert.equal(timing.getEntriesByName("legio:entry").length, 0);
  } finally {
    if (mark === undefined) delete timing.mark;
    else Object.defineProperty(timing, "mark", mark);
  }
  markStartup("entry");
  markStartup("shell-mounted");
  markStartup("shell-mounted");
  assert.equal(timing.getEntriesByName("legio:shell-mounted", "mark").length, 1);
  assert.equal(timing.getEntriesByName("legio:entry-to-shell-mounted", "measure").length, 1);
  markStartupCover({ decode: () => Promise.reject(new Error("decode failed")) });
  await Promise.resolve();
  assert.equal(timing.getEntriesByName("legio:first-cover-decoded").length, 0);
  markStartupCover({ decode: () => Promise.resolve() });
  markStartupCover({ decode: () => Promise.resolve() });
  await Promise.resolve();
  assert.equal(timing.getEntriesByName("legio:first-cover-decoded", "mark").length, 1);
});

test("proc stat parsing survives spaces and parentheses in the command name", () => {
  // Fields: pid (comm) state ppid ... utime=14 stime=15.
  const line = "4242 (Web Content (x)) S 4200 4242 4200 0 -1 4194560 100 0 0 0 37 5 0 0 20 0 12 0 9000 1000 2000 0 0";
  assert.deepEqual(parseProcStat(line), { pid: 4242, ppid: 4200, cpuTicks: 42 });
});

test("memory fields are read in kibibytes", () => {
  const rollup = "Rss:              20480 kB\nPss:              10240 kB\nPss_Anon:          5000 kB\n";
  assert.equal(parseKibibytes(rollup, "Pss"), 10240);
  assert.equal(parseKibibytes(rollup, "Swap"), null);
});

test("descendants include grandchildren but not siblings", () => {
  const processes = [
    { pid: 10, ppid: 1 }, { pid: 11, ppid: 10 }, { pid: 12, ppid: 11 }, { pid: 20, ppid: 1 },
  ];
  assert.deepEqual(descendants(processes, 10).map(({ pid }) => pid).sort(), [11, 12]);
});

test("only measurements above the platform budget fail", () => {
  const budget = { platforms: { linux: { startupMs: { max: 1000 }, idleMemoryMiB: { max: 500 } } } };
  const rows = compareWithBudget({ startupMs: 1200, idleMemoryMiB: 400, hiddenCpuPercent: 1 }, budget, "linux");
  assert.deepEqual(rows.map(({ id, status }) => [id, status]), [
    ["startupMs", "over budget"], ["idleMemoryMiB", "ok"], ["hiddenCpuPercent", "no budget"],
  ]);
  assert.equal(hasRegression(rows), true);
  const unmeasured = compareWithBudget({ startupMs: 900 }, budget, "linux");
  assert.equal(unmeasured[1].status, "not measured");
  assert.equal(hasRegression(unmeasured), false);
  assert.equal(hasRegression(compareWithBudget({ startupMs: 9000 }, budget, "darwin")), false);
});

test("summary lists every metric and flags a provisional budget", () => {
  const rows = compareWithBudget({ startupMs: 1234 }, { platforms: { linux: { startupMs: { max: 2000 } } } }, "linux");
  const summary = summaryMarkdown(rows, { platform: "linux", build: "debug", provisional: true });
  assert.match(summary, /\| Cold start to first rendered window \| 1234 ms \| 2000 ms \| ok \|/);
  assert.match(summary, /not measured/);
  assert.match(summary, /provisional/);
});

test("checked-in budget covers every metric on Linux", async () => {
  const budget = JSON.parse(await readFile(new URL("../tools/app-smoke/performance-budget.json", import.meta.url), "utf8"));
  for (const row of compareWithBudget({ startupMs: 0, idleMemoryMiB: 0, hiddenCpuPercent: 0 }, budget, "linux")) {
    assert.equal(row.status, "ok", row.id);
  }
});

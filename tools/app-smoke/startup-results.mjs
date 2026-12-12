const phases = {
  entryMs: "entry",
  bootstrapInfoMs: "bootstrap-info",
  shellMountedMs: "shell-mounted",
  firstFrameMs: "first-frame",
  routeUsableMs: "route-usable",
  firstCoverDecodedMs: "first-cover-decoded",
  recoveryReadyMs: "recovery-ready",
  hydrateCompleteMs: "hydrate-complete",
};

// Runs in the WebView, not in Node. Send only the startup entries' numeric values.
export const readStartupEntries = `
const read = (type, prefix, field) => Object.fromEntries(arguments[0].map((phase) => [
  phase, globalThis.performance?.getEntriesByName?.(prefix + phase, type)[0]?.[field] ?? null,
]));
return { marks: read('mark', 'legio:', 'startTime'), measures: read('measure', 'legio:entry-to-', 'duration') };
`;

export const startupPhases = Object.values(phases);

export function rendererStartup({ marks, measures } = {}) {
  const fields = (values, keys) => Object.fromEntries(keys.map(([field, phase]) => [
    field, Number.isFinite(values?.[phase]) ? values[phase] : null,
  ]));
  const keys = Object.entries(phases);
  return {
    // WebView time origin; durations below are relative to the renderer entry mark.
    marksMs: fields(marks, keys),
    entryToPhaseMs: fields(measures, keys.filter(([field]) => field !== "entryMs")),
  };
}

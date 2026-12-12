type StartupPhase = "entry" | "bootstrap-info" | "shell-mounted" | "first-frame" | "route-usable"
  | "first-cover-decoded" | "recovery-ready" | "hydrate-complete";

const marked = new Set<StartupPhase>();

// Read marks and entry-relative measures through performance.getEntriesByType().
export function markStartup(phase: StartupPhase): void {
  const timing = globalThis.performance;
  if (typeof timing?.mark !== "function" || marked.has(phase)) return;
  timing.mark(`legio:${phase}`);
  marked.add(phase);
  if (!marked.has("entry") || typeof timing.measure !== "function") return;
  if (phase === "entry") return;
  timing.measure(`legio:entry-to-${phase}`, "legio:entry", `legio:${phase}`);
}

export function markStartupCover(image: HTMLImageElement): void {
  if (marked.has("first-cover-decoded") || typeof globalThis.performance?.mark !== "function"
    || typeof image.decode !== "function") return;
  void image.decode().then(() => markStartup("first-cover-decoded"), () => {
    // A failed or superseded decode is not a milestone. The next cover can still qualify.
  });
}

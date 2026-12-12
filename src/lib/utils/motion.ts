const preference = matchMedia("(prefers-reduced-motion: reduce)");
const tokens = typeof document === "undefined" ? null : document.defaultView?.getComputedStyle(document.documentElement);
const fast = Number.parseFloat(tokens?.getPropertyValue("--legio-motion-fast") ?? "") || 120;
const normal = Number.parseFloat(tokens?.getPropertyValue("--legio-motion") ?? "") || 200;

export let reducedMotion = preference.matches;
export let fadeDuration = 0;
export let pageTransitionDuration = 0;
export { pageTransitionDuration as popoverDuration };

function updateMotion(): void {
  reducedMotion = preference.matches;
  fadeDuration = reducedMotion ? 0 : fast;
  pageTransitionDuration = reducedMotion ? 0 : normal;
}

updateMotion();
preference.addEventListener?.("change", updateMotion);

if (import.meta.hot) import.meta.hot.dispose(() => preference.removeEventListener("change", updateMotion));

export const popoverEasing = tokens?.getPropertyValue("--legio-ease").trim() || "cubic-bezier(0.2, 0, 0, 1)";


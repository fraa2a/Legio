const preference = matchMedia("(prefers-reduced-motion: reduce)");
export let reducedMotion = preference.matches;
export let fadeDuration = 0;
export let pageTransitionDuration = 0;
export { pageTransitionDuration as popoverDuration };

function updateMotion(): void {
  reducedMotion = preference.matches;
  fadeDuration = reducedMotion ? 0 : 120;
  pageTransitionDuration = reducedMotion ? 0 : 200;
}

updateMotion();
preference.addEventListener?.("change", updateMotion);

// Matches --legio-ease in app.css.
export const popoverEasing = "cubic-bezier(0.2, 0, 0, 1)";


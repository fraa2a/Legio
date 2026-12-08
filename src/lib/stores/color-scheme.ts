import { readable } from "svelte/store";

const query = "(prefers-color-scheme: dark)";

/** Follows the system color scheme, which the "system" theme resolves against. */
export const prefersDark = readable(window.matchMedia(query).matches, (set) => {
  const media = window.matchMedia(query);
  const update = () => set(media.matches);
  media.addEventListener("change", update);
  update();
  return () => media.removeEventListener("change", update);
});

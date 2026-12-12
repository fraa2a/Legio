import { readable } from "svelte/store";
import { onWindowActivity } from "../services/window";

// Both stores use the shared monitor, but only active work requires focus.
export const windowActive = readable(false, (set) => onWindowActivity(set, { requireFocus: true }));

export const windowVisible = readable(false, (set) => onWindowActivity(set, { requireFocus: false }));

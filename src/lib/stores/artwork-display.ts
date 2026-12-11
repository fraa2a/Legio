import { writable } from "svelte/store";
import { setArtworkDisplayWidth } from "../services/steam-details";

export const artworkDisplayWidth = writable(1920);
artworkDisplayWidth.subscribe(setArtworkDisplayWidth);

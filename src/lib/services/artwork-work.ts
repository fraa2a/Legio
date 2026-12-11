import { describeApplicationError, logApplicationEvent } from "./application-log";
import { invoke, isArtworkCancelled } from "./invoke";

export { isArtworkCancelled };
export { startArtworkSelectionTracking } from "../stores/artwork-selection";

export type ArtworkWork = { requestId: string; origin: "visible" | "decorative" | "prefetch"; signal?: AbortSignal; release(): void };
export function createArtworkWork(origin: ArtworkWork["origin"]): ArtworkWork {
  const requestId = crypto.randomUUID();
  let released = false;
  const controller = new AbortController();
  return { requestId, origin, signal: controller.signal, release() {
    if (released) return;
    released = true;
    controller.abort();
    void invoke("cancel_artwork_request", { requestId }).catch((error: unknown) => logApplicationEvent("warn", "command_error", `Artwork cancellation unavailable: ${describeApplicationError(error)}`));
  } };
}

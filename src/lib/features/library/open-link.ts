import { openExternalLink } from "../../services/external-link";
import { showToast } from "../../stores/toast";
import { toMessage } from "../../utils/errors";

// Opens an address built by game-links.ts in the system browser.
export async function openGameLink(url: string): Promise<void> {
  try {
    await openExternalLink(url);
  } catch (cause) {
    showToast(toMessage(cause), "error");
  }
}

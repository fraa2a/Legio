import { showToast } from "../stores/toast";
import { toMessage } from "./errors";

// Shared pending/error execution state for modal dialogs.
export function createDialogAction(): { readonly pending: boolean; run: (task: () => Promise<void>) => Promise<boolean> } {
  let pending = $state(false);

  async function run(task: () => Promise<void>): Promise<boolean> {
    pending = true;
    try {
      await task();
      return true;
    } catch (cause) {
      showToast(toMessage(cause), "error", { persistent: true });
      return false;
    } finally {
      pending = false;
    }
  }

  return {
    get pending() { return pending; },
    run,
  };
}

import { t } from "../i18n";
import { showToast } from "./toast";

export function libraryLoadFailure(message: string, retry: () => Promise<unknown>): (detail: string | null) => void {
  let previous: string | null = null;
  return (detail) => {
    if (detail === previous) return;
    previous = detail;
    if (detail === null) return;
    const title = t(message);
    showToast(title, "error", {
      detail,
      retryLabel: t("Riprova"),
      onRetry: () => {
        previous = null;
        void retry();
      },
    });
  };
}

export function notifyLibraryLoad(
  resource: { subscribe: (run: (state: { status: string; error: string | null }) => void) => () => void; reload: () => Promise<void> },
  title: string,
): void {
  const reportFailure = libraryLoadFailure(title, resource.reload);
  resource.subscribe(({ status, error }) => {
    if (status !== "loading") reportFailure(error);
  });
}

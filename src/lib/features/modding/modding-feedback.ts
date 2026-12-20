import type { Language } from "../../i18n";
import { showToast } from "../../stores/toast";
import { toMessage } from "../../utils/errors";
import { classifyModdingError, type ResultNotice } from "./modding-model";

export function showModdingFailure(error: unknown, language: Language, onRetry?: () => void): void {
  const failure = classifyModdingError(error, language);
  if (failure.kind === "cancelled") showToast(failure.message, "info");
  else showToast(failure.message, "error", { detail: toMessage(error), onRetry });
}

export function showModdingResult(notice: ResultNotice): void {
  const detail = notice.items.length > 0 ? notice.items.join("\n") : undefined;
  showToast(notice.message, notice.tone, { detail });
}

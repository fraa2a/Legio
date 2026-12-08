import { t } from "../i18n";

// Throws a translated error, since the webview's own clipboard errors are not meant for users.
export async function copyToClipboard(text: string): Promise<void> {
  try {
    await navigator.clipboard.writeText(text);
  } catch {
    throw new Error(t("Impossibile copiare negli appunti."));
  }
}

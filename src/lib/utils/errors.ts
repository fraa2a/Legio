import { t } from "../i18n";

// Backend errors shown translated, keyed by their exact English text in Rust (checked by test:modding).
const knownErrors: Record<string, string> = {
  "This name is already used for this Steam game. Choose a different name": "Il nome è già usato per questo gioco Steam. Scegli un nome diverso.",
};

function translate(message: string): string {
  return t(knownErrors[message.trim().replace(/\.$/, "")] ?? message);
}

export function toMessage(error: unknown): string {
  if (typeof error === "string") return translate(error);
  if (error instanceof Error) return translate(error.message);
  if (error !== null && typeof error === "object" && "message" in error) {
    const message = (error as { message: unknown }).message;
    if (typeof message === "string") return translate(message);
  }
  return t("Errore sconosciuto", undefined);
}

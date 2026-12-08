import { invoke } from "./invoke";

// Opens a web address in the system browser; the webview never navigates away.
export const openExternalLink = (url: string) => invoke<void>("open_mod_external_link", { url });

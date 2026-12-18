import { invoke } from "./invoke";

export type SteamDiagnosticKind =
  | "missingRoots" | "installationAccess" | "invalidLibraryMetadata" | "libraryMetadataRead"
  | "libraryAccess" | "invalidAppTypeMetadata" | "appTypeMetadataRead" | "libraryScan"
  | "libraryEntryRead" | "appManifestRead" | "invalidAppManifest" | "mismatchedAppId"
  | "unavailableInstallDirectory" | "invalidInstallPath" | "unverifiedGameType";

export interface SteamDiagnostic {
  kind: SteamDiagnosticKind;
  appId: number | null;
  name: string | null;
  detail: string | null;
}

export interface SteamImportResult {
  detected: number;
  inserted: number;
  updated: number;
  unchanged: number;
  removed: number;
  diagnostics: SteamDiagnostic[];
}

export function importSteamInstallations(): Promise<SteamImportResult> {
  return invoke<SteamImportResult>("import_steam_installations");
}

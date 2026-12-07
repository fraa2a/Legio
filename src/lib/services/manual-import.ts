import { invoke } from "./invoke";
import type { Game } from "./local-state";

export interface ExecutableCandidate {
  path: string;
  score: number;
  signals: string[];
}

export interface ExecutableScan {
  candidates: ExecutableCandidate[];
  selectedPath: string | null;
}

export interface ManualImportInput {
  executablePath: string;
  name: string | null;
}

export interface GameActionResult {
  game: Game;
  shortcutWarning: string | null;
}

export interface SteamIdentityCandidate {
  steamAppId: number;
  name: string;
}

export interface SteamIdentificationPreview {
  status: "matched" | "no_match" | "ambiguous" | "unavailable";
  candidates: SteamIdentityCandidate[];
  message: string | null;
}

export function scanGameExecutables(
  directory: string,
  gameName: string | null,
): Promise<ExecutableScan> {
  return invoke<ExecutableScan>("scan_game_executables", { directory, gameName });
}

export function importManualGame(input: ManualImportInput): Promise<GameActionResult> {
  return invoke<GameActionResult>("import_manual_game", { input });
}

export function previewManualGameSteamAppId(executablePath: string): Promise<SteamIdentificationPreview> {
  return invoke<SteamIdentificationPreview>("preview_manual_game_steam_app_id", { executablePath });
}

export function setGameExecutable(gameId: string, executablePath: string): Promise<GameActionResult> {
  return invoke<GameActionResult>("set_game_executable", { gameId, executablePath });
}

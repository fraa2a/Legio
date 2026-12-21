import { compatibilityRunnerLabel, type CompatibilityRunner } from "../../services/game-settings";

export interface RunnerOption {
  value: string;
  label: string;
}

// Builds select options for detected runners, preserving a configured path even if not currently detected.
export function buildRunnerOptions(
  runners: readonly CompatibilityRunner[],
  configuredPath: string | null | undefined,
  automaticLabel?: string,
): RunnerOption[] {
  const options: RunnerOption[] = [];
  if (automaticLabel !== undefined) options.push({ value: "", label: automaticLabel });
  if (configuredPath && !runners.some((runner) => runner.path === configuredPath)) {
    options.push({ value: configuredPath, label: configuredPath });
  }
  for (const runner of runners) {
    options.push({ value: runner.path, label: compatibilityRunnerLabel(runner) });
  }
  return options;
}

export interface RunnerChoice {
  kind: string;
  name: string;
  version: string;
  path: string;
}

// Ensures a configured runner path appears as a selectable runner choice.
export function withConfiguredRunner(
  runners: readonly RunnerChoice[],
  selectedPath: string,
): RunnerChoice[] {
  if (selectedPath.length > 0 && !runners.some((runner) => runner.path === selectedPath)) {
    return [{ kind: "configured", name: selectedPath, version: "", path: selectedPath }, ...runners];
  }
  return [...runners];
}

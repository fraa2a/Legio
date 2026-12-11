import { invoke as nativeInvoke, type InvokeArgs, type InvokeOptions } from "@tauri-apps/api/core";
import { applicationErrorStack, describeApplicationError, logApplicationEvent } from "./application-log";

export function isArtworkCancelled(error: unknown): boolean {
  return error !== null && typeof error === "object" && "kind" in error && error.kind === "cancelled";
}

export async function invoke<T>(command: string, args?: InvokeArgs, options?: InvokeOptions): Promise<T> {
  try {
    return await (options === undefined
      ? (args === undefined ? nativeInvoke<T>(command) : nativeInvoke<T>(command, args))
      : nativeInvoke<T>(command, args, options));
  } catch (error) {
    if (!isArtworkCancelled(error)) logApplicationEvent("error", "command_error", `${command}: ${describeApplicationError(error)}`, applicationErrorStack(error));
    throw error;
  }
}

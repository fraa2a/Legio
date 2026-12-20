import type { Readable } from "svelte/store";
import { t } from "../i18n";
import type { LoadStatus } from "./resource";
import { showToast } from "./toast";

type Resource = Readable<{ status: LoadStatus; error: string | null }> & { load: () => Promise<void> };
type Failure = { detail: string; resource: Resource };

const failures = new WeakMap<object, Failure>();

// An optional scope keeps the notice when a view recreates its resource on navigation.
export function notifyResourceErrors(resource: Resource, message: string, scope: object = resource): () => void {
  return resource.subscribe(({ status, error }) => {
    if (status === "ready" || status === "empty") failures.delete(scope);
    if (error === null) return;
    const previous = failures.get(scope);
    if (previous?.detail === error) {
      previous.resource = resource;
      return;
    }
    const failure = { detail: error, resource };
    failures.set(scope, failure);
    showToast(t(message), "error", { detail: error, onRetry: () => {
      if (failures.get(scope) !== failure) return;
      failures.delete(scope);
      const pending = failure.resource.load();
      const stop = notifyResourceErrors(failure.resource, message, scope);
      void pending.finally(stop);
    } });
  });
}

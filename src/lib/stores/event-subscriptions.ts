export interface RetryingSubscriptionEntry {
  subscribe: () => Promise<() => void>;
  onReady?: () => void;
  onError?: (error: unknown) => void;
}

export interface RetryingSubscriptionOptions {
  maxAttempts?: number;
  baseDelayMs?: number;
  retryWarning?: string;
}

export interface RetryingSubscriptionGroup {
  start: () => Promise<void>;
  stop: () => void;
}

// Keeps already-registered listeners active and retries only failed ones with exponential backoff.
export function createRetryingSubscriptions(
  entries: readonly RetryingSubscriptionEntry[],
  options: RetryingSubscriptionOptions = {},
): RetryingSubscriptionGroup {
  const maxAttempts = options.maxAttempts ?? 5;
  const baseDelayMs = options.baseDelayMs ?? 1000;
  const warning = options.retryWarning ?? "Retrying event subscriptions failed";

  const state = entries.map((entry) => ({ entry, unlisten: null as (() => void) | null }));
  let pending: Promise<void> | null = null;
  let retryTimer: ReturnType<typeof setTimeout> | null = null;
  let retryAttempt = 0;

  function scheduleRetry(): void {
    if (retryTimer !== null || retryAttempt >= maxAttempts) return;
    const delay = baseDelayMs * 2 ** retryAttempt;
    retryAttempt += 1;
    retryTimer = setTimeout(() => {
      retryTimer = null;
      void start().catch((error: unknown) => {
        console.warn(warning, error);
      });
    }, delay);
  }

  function start(): Promise<void> {
    pending ??= (async () => {
      let firstError: unknown = null;
      for (const item of state) {
        if (item.unlisten !== null) continue;
        try {
          item.unlisten = await item.entry.subscribe();
          item.entry.onReady?.();
        } catch (error: unknown) {
          item.entry.onError?.(error);
          firstError ??= error;
        }
      }
      if (firstError !== null) {
        pending = null;
        scheduleRetry();
        throw firstError;
      }
      if (retryTimer !== null) {
        clearTimeout(retryTimer);
        retryTimer = null;
      }
      retryAttempt = 0;
    })();
    return pending;
  }

  function stop(): void {
    if (retryTimer !== null) {
      clearTimeout(retryTimer);
      retryTimer = null;
    }
    retryAttempt = 0;
    pending = null;
    for (const item of state) {
      if (item.unlisten !== null) {
        item.unlisten();
        item.unlisten = null;
      }
    }
  }

  return { start, stop };
}

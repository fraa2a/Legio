import { getCurrentWindow } from "@tauri-apps/api/window";

const appWindow = getCurrentWindow();
let activityMonitor: ReturnType<typeof createActivityMonitor> | undefined;

export async function minimizeWindow(): Promise<void> {
  await appWindow.minimize();
  activityMonitor?.inactive();
}

export function closeWindow(): Promise<void> {
  return appWindow.close();
}

export async function hideWindow(): Promise<void> {
  await appWindow.hide();
  activityMonitor?.inactive();
}

export async function showWindow(): Promise<void> {
  await appWindow.show();
  await appWindow.setFocus();
}

export function toggleMaximizeWindow(): Promise<void> {
  return appWindow.toggleMaximize();
}

export function isWindowMaximized(): Promise<boolean> {
  return appWindow.isMaximized();
}

export function onWindowResized(listener: () => void): Promise<() => void> {
  return appWindow.onResized(listener);
}

export function onWindowActivity(
  listener: (active: boolean) => void,
  { requireFocus = true }: { requireFocus?: boolean } = {},
): () => void {
  activityMonitor ??= createActivityMonitor();
  return activityMonitor.subscribe(listener, requireFocus);
}

async function readWindowFlag(query: "isFocused" | "isVisible" | "isMinimized", fallback: boolean): Promise<boolean> {
  try {
    // The native focus flag can lag behind the first focus or miss it at startup, so the page's own focus also counts.
    if (query === "isFocused" && document.hasFocus()) return true;
    return await appWindow[query]();
  } catch {
    console.warn(`Could not inspect window activity: ${query}`);
    return fallback;
  }
}

function createActivityMonitor() {
  const subscribers = new Set<{ listener: (active: boolean) => void; requireFocus: boolean }>();
  const unlisten: (() => void)[] = [];
  let disposed = false;
  let revision = 0;
  let pending: "all" | "visible" | undefined;
  let reading = false;
  let inFlight: { revision: number; scope: "all" | "visible"; focused?: Promise<boolean> } | undefined;

  const publish = (requested: number, visible: boolean | undefined, active: boolean | undefined) => {
    for (const { listener, requireFocus } of subscribers) {
      if (disposed || requested !== revision) break;
      const value = requireFocus ? active : visible;
      if (value !== undefined) listener(value);
    }
  };
  const inactive = () => {
    if (disposed) return;
    pending = undefined;
    publish(++revision, false, false);
  };
  const read = async () => {
    try {
      // Events during IPC replace the pending refresh without starting another read.
      while (pending && !disposed) {
        const scope = pending;
        pending = undefined;
        if (document.hidden) {
          inactive();
          continue;
        }
        const request: NonNullable<typeof inFlight> = { revision, scope };
        inFlight = request;
        if (scope === "all" && Array.from(subscribers).some((subscriber) => subscriber.requireFocus)) {
          request.focused = readWindowFlag("isFocused", false);
        }
        const [visible, minimized] = await Promise.all([
          readWindowFlag("isVisible", false),
          readWindowFlag("isMinimized", true),
        ]);
        const focused = request.focused && await request.focused;
        inFlight = undefined;
        const shown = visible && !minimized && !document.hidden;
        publish(request.revision, shown, focused === undefined ? undefined : shown && focused);
      }
    } finally {
      reading = false;
    }
  };
  const schedule = (scope: "all" | "visible") => {
    if (disposed) return;
    revision++;
    pending = scope;
    if (!reading) {
      reading = true;
      queueMicrotask(() => { void read(); });
    }
  };
  const refresh = () => document.hidden ? inactive() : schedule("all");
  const blurred = () => {
    if (disposed) return;
    if (document.hidden) {
      inactive();
      return;
    }
    pending = undefined;
    const requested = ++revision;
    publish(requested, undefined, false);
    if (requested === revision && Array.from(subscribers).some((subscriber) => !subscriber.requireFocus)) {
      schedule("visible");
    }
  };
  for (const subscription of [
    appWindow.onFocusChanged(({ payload }) => payload ? refresh() : blurred()),
    appWindow.onResized(refresh),
    appWindow.listen("legio:window-hidden", inactive),
  ]) {
    void subscription.then((stop) => disposed ? stop() : unlisten.push(stop))
      .catch((error: unknown) => console.warn("Could not observe window activity", error));
  }
  document.addEventListener("visibilitychange", refresh);
  window.addEventListener("blur", blurred);
  window.addEventListener("focus", refresh);

  return {
    inactive,
    subscribe(listener: (active: boolean) => void, requireFocus: boolean) {
      const subscriber = { listener, requireFocus };
      subscribers.add(subscriber);
      if (inFlight?.revision === revision && (!requireFocus || inFlight.scope === "all")) {
        if (requireFocus) inFlight.focused ??= readWindowFlag("isFocused", false);
      } else if (!pending || (requireFocus && pending === "visible")) {
        refresh();
      }
      return () => {
        if (!subscribers.delete(subscriber) || subscribers.size > 0) return;
        disposed = true;
        activityMonitor = undefined;
        document.removeEventListener("visibilitychange", refresh);
        window.removeEventListener("blur", blurred);
        window.removeEventListener("focus", refresh);
        for (const stop of unlisten) stop();
      };
    },
  };
}

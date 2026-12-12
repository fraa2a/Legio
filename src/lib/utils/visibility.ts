type VisibilityCallback = (visible: boolean) => void;

const visibilityPool = new Map<string, {
  observer: IntersectionObserver;
  callbacks: Map<Element, VisibilityCallback>;
}>();

function getPool(margin: string) {
  const pool = visibilityPool.get(margin);
  if (pool) return pool;

  const callbacks = new Map<Element, VisibilityCallback>();
  const observer = new IntersectionObserver((entries) => {
    for (const entry of entries) {
      callbacks.get(entry.target)?.(entry.isIntersecting);
    }
  }, { rootMargin: margin });
  const entry = { observer, callbacks };
  visibilityPool.set(margin, entry);
  return entry;
}

export function observeVisibility(
  node: HTMLElement | undefined,
  onVisible: VisibilityCallback,
  margin: string,
): () => void;
export function observeVisibility(
  node: HTMLElement | undefined,
  onVisible: VisibilityCallback,
  once?: boolean,
): () => void;
export function observeVisibility(
  node: HTMLElement | undefined,
  onVisible: VisibilityCallback,
  onceOrMargin: boolean | string = true,
): () => void {
  if (node === undefined || typeof IntersectionObserver === "undefined") {
    onVisible(true);
    return () => undefined;
  }

  const margin = typeof onceOrMargin === "string" ? onceOrMargin : "0px";
  const once = onceOrMargin !== false;
  const { observer, callbacks } = getPool(margin);
  const cleanup = () => {
    if (callbacks.get(node) !== callback) return;
    observer.unobserve(node);
    callbacks.delete(node);
    if (callbacks.size === 0) {
      observer.disconnect();
      visibilityPool.delete(margin);
    }
  };
  const callback: VisibilityCallback = (visible) => {
    if (once) {
      if (!visible) return;
      cleanup();
    }
    onVisible(visible);
  };
  callbacks.set(node, callback);
  observer.observe(node);
  return cleanup;
}

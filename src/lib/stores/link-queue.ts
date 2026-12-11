export function createLinkQueue(options: {
  observe: (onEvent: () => void) => Promise<() => void>;
  drain: () => Promise<void>;
  onDrainError: (error: unknown) => void;
  onStartError: (error: unknown) => void;
}): () => Promise<void> {
  let starting: Promise<void> | null = null;
  let draining = false;
  let requested = false;

  async function runDrain(): Promise<void> {
    requested = true;
    if (draining) return;
    draining = true;
    try {
      while (requested) {
        requested = false;
        await options.drain();
      }
    } catch (error) {
      options.onDrainError(error);
    } finally {
      draining = false;
    }
  }

  return function start(): Promise<void> {
    if (starting !== null) return starting;
    starting = (async () => {
      await options.observe(() => { void runDrain(); });
      await runDrain();
    })().catch((error) => {
      starting = null;
      options.onStartError(error);
    });
    return starting;
  };
}

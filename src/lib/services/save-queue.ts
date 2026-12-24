export function createSaveQueue() {
  let pending: Promise<void> | null = null;

  function start(save: () => Promise<void>): Promise<void> {
    const task = (async () => { await save(); })().finally(() => {
      if (pending === task) pending = null;
    });
    pending = task;
    return task;
  }

  // Skips the save when another one is pending.
  function run(save: () => Promise<void>): Promise<void> {
    return pending ?? start(save);
  }

  // Runs after the pending saves, also when they fail. The save must not call `run` itself.
  function enqueue(save: () => Promise<void>): Promise<void> {
    if (pending === null) return start(save);
    const previous = pending;
    return start(async () => {
      await previous.catch(() => undefined);
      await save();
    });
  }

  async function flush(saveLatest: () => Promise<void>): Promise<void> {
    // The caller of a failed save already reports it.
    if (pending !== null) await pending.catch(() => undefined);
    await saveLatest();
  }

  return { run, enqueue, flush };
}

import { showToast } from "./toast";
import { t } from "../i18n";
import { derived, get, readable, writable } from "svelte/store";
import {
  getQueueShutdown,
  listenQueueShutdownChanged,
  setQueueShutdown,
  type QueueShutdownStatus,
} from "../services/queue-shutdown";

interface Snapshot {
  status: QueueShutdownStatus;
  deadline: number | null;
}

function snapshot(status: QueueShutdownStatus): Snapshot {
  return {
    status,
    deadline: status.remainingSeconds === null ? null : Date.now() + status.remainingSeconds * 1000,
  };
}

const state = writable<Snapshot>(snapshot({ phase: "off", remainingSeconds: null, error: null }));

const clock = readable(Date.now(), (set) => {
  const timer = setInterval(() => set(Date.now()), 500);
  return () => clearInterval(timer);
});

export const queueShutdown = derived(state, (value) => value.status);

export const queueShutdownCountdown = derived([state, clock], ([value, now]) =>
  value.deadline === null ? null : Math.max(0, Math.ceil((value.deadline - now) / 1000)),
);

function updateStatus(status: QueueShutdownStatus): void {
  const previous = get(state).status;
  state.set(snapshot(status));
  if (status.error !== null && status.error !== previous.error) {
    showToast(t("Impossibile spegnere il computer."), "error", { detail: status.error });
  }
  if (status.phase === "countdown" && previous.phase !== "countdown") {
    showToast(t("Il computer si spegnerà tra {0} secondi.", undefined, [status.remainingSeconds ?? 0]), "warning");
  }
}

export async function startQueueShutdown(): Promise<() => void> {
  updateStatus(await getQueueShutdown());
  return listenQueueShutdownChanged(updateStatus);
}

export async function enableQueueShutdown(enabled: boolean): Promise<void> {
  updateStatus(await setQueueShutdown(enabled));
}

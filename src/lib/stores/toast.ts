import { get, writable } from "svelte/store";
import { notifications, recordNotification, retryNotification, updateNotification, type NotificationTone } from "./notifications";

export type ToastTone = NotificationTone;
export interface Toast { id: number; entryId: number; message: string; tone: ToastTone; detail?: string; onRetry?: () => void; retryLabel?: string }
export const toast = writable<Toast[]>([]);

let nextId = 0;
const timers = new Map<number, ReturnType<typeof setTimeout>>();

export function dismissToast(id: number): void {
  clearTimeout(timers.get(id));
  timers.delete(id);
  toast.update((notices) => notices.filter((notice) => notice.id !== id));
}

export function dismissToastEntry(entryId: number): void {
  for (const notice of get(toast)) if (notice.entryId === entryId) dismissToast(notice.id);
}

export function updateToast(entryId: number, message: string, detail: string): void {
  updateNotification(entryId, message, detail);
  toast.update((notices) => notices.map((notice) => notice.entryId === entryId ? { ...notice, message, detail } : notice));
}

// Turns a recorded notification into another one, showing it again if its toast is gone.
export function replaceToast(entryId: number, message: string, tone: ToastTone, detail: string): number {
  if (!get(notifications).some((entry) => entry.id === entryId)) return showToast(message, tone, { detail });
  updateNotification(entryId, message, detail, tone);
  const shown = get(toast).find((notice) => notice.entryId === entryId);
  const id = shown?.id ?? ++nextId;
  // With a detail it stays until dismissed.
  clearTimeout(timers.get(id));
  timers.delete(id);
  const next: Toast = { id, entryId, message, tone, detail };
  toast.update((notices) => shown === undefined ? [...notices, next] : notices.map((notice) => notice.id === id ? next : notice));
  return entryId;
}

// Every shown toast is also kept in the notification history, with its technical detail.
export function showToast(message: string, tone: ToastTone = "info", action?: { onRetry?: () => void; retryLabel?: string; persistent?: boolean; detail?: string }): number {
  if (action?.onRetry === undefined) {
    const history = get(notifications);
    const existing = get(toast).find((notice) => notice.onRetry === undefined && notice.message === message
      && notice.tone === tone && notice.detail === action?.detail && history.some((entry) => entry.id === notice.entryId));
    if (existing !== undefined) return existing.entryId;
  }
  const id = ++nextId;
  const retry = action?.onRetry;
  const entryId = recordNotification(message, tone, retry === undefined ? undefined : { run: () => { dismissToast(id); retry(); }, label: action?.retryLabel }, Date.now(), action?.detail);
  const onRetry = retry === undefined ? undefined : () => void retryNotification(entryId);
  toast.update((notices) => [...notices, { id, entryId, message, tone, detail: action?.detail, onRetry, retryLabel: action?.retryLabel }]);
  // A technical detail stays until dismissed so it can be read and copied.
  if (!action?.persistent && action?.detail === undefined) timers.set(id, setTimeout(() => dismissToast(id), 5000));
  return entryId;
}

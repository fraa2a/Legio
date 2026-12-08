const rovingKeys = ["ArrowDown", "ArrowUp", "Home", "End"];

export function isRovingKey(key: string): boolean {
  return rovingKeys.includes(key);
}

// Moves focus within a vertical list, wrapping at both ends.
export function focusRovingItem(items: HTMLElement[], key: string): void {
  if (items.length === 0) return;
  const current = items.indexOf(document.activeElement as HTMLElement);
  const next = key === "Home" ? 0 : key === "End" ? items.length - 1
    : key === "ArrowDown" ? (current + 1) % items.length
    : (current - 1 + items.length) % items.length;
  items[next]?.focus();
}

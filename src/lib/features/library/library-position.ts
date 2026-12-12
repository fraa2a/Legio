export function rememberLibraryPosition(page: HTMLElement, gameId: string) {
  const top = page.scrollTop;
  const shelves = new Map(Array.from(page.querySelectorAll<HTMLElement>("[data-shelf]"),
    shelf => [shelf.dataset.shelf, shelf.scrollLeft] as const));
  const focusedShelf = document.activeElement?.closest<HTMLElement>("[data-shelf]")?.dataset.shelf;

  return (list: HTMLElement) => {
    list.scrollTop = top;
    for (const shelf of list.querySelectorAll<HTMLElement>("[data-shelf]")) {
      shelf.scrollLeft = shelves.get(shelf.dataset.shelf) ?? 0;
    }
    const selector = 'button[data-game-id="' + CSS.escape(gameId) + '"]';
    const shelf = focusedShelf === undefined ? null : list.querySelector('[data-shelf="' + CSS.escape(focusedShelf) + '"]');
    const trigger = shelf?.querySelector<HTMLButtonElement>(selector) ?? list.querySelector<HTMLButtonElement>(selector);
    if (!trigger || document.querySelector("dialog[open]")) return;
    trigger.focus({ preventScroll: true });
    trigger.scrollIntoView({ block: "nearest", inline: "nearest" });
  };
}

export function rememberLibraryPosition(page: HTMLElement, gameId: string) {
  const top = page.scrollTop;

  return (list: HTMLElement) => {
    list.scrollTop = top;
    const trigger = list.querySelector<HTMLButtonElement>('button[data-game-id="' + CSS.escape(gameId) + '"]');
    if (!trigger || document.querySelector("dialog[open]")) return;
    trigger.focus({ preventScroll: true });
    trigger.scrollIntoView({ block: "nearest", inline: "nearest" });
  };
}
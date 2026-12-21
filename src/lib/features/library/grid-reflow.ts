import { tick } from "svelte";
import type { Readable } from "svelte/store";
import { createGridMorph, type MorphCapture } from "./grid-morph";
import { motionEasingCss as easing } from "./morph-plan";

const duration = 280;
const MAX_ANIMATED_CARDS = 150;

interface Slot {
  left: number;
  top: number;
  height: number;
  row: number;
}

interface Glide {
  card: HTMLElement;
  x: number;
  y: number;
}

// offsetLeft/offsetTop ignore transforms, so an in-flight glide never skews the
// measurement. The grid must be positioned for the offsets to be grid-relative.
function measure(grid: HTMLElement): Map<HTMLElement, Slot> {
  const slots = new Map<HTMLElement, Slot>();
  let row = 0;
  let previousTop = 0;
  for (const child of grid.children) {
    if (!(child instanceof HTMLElement)) continue;
    const top = child.offsetTop;
    if (slots.size > 0 && top - previousTop > 1) row += 1;
    previousTop = top;
    slots.set(child, { left: child.offsetLeft, top, height: child.offsetHeight, row });
  }
  return slots;
}

function currentOffset(card: HTMLElement): { x: number; y: number } {
  const matrix = new DOMMatrixReadOnly(getComputedStyle(card).transform);
  return { x: matrix.m41, y: matrix.m42 };
}

/**
 * Glides cards that wrap to another row after the grid resizes (sidebar toggle,
 * window resize, tile size). Cards that stay on their row follow the grid directly,
 * since they are resized as well and a translation cannot express that.
 *
 * Reordered or filtered cards keep their size, so every card near the viewport
 * that changed place glides from its old slot; added cards appear in place.
 *
 * When `layout` emits a new value the cards change shape (cover style), so they
 * are morphed instead; the morph re-baselines the slots, which keeps the resize
 * that comes with it from also gliding.
 */
export function reflowOnResize(grid: HTMLElement, layout?: Readable<unknown>): { destroy: () => void } {
  const preference = window.matchMedia?.("(prefers-reduced-motion: reduce)");
  let observer: { destroy: () => void } | undefined;
  function refresh(): void {
    observer?.destroy();
    observer = preference?.matches ? undefined : observeGrid(grid, layout);
  }
  refresh();
  preference?.addEventListener?.("change", refresh);
  return {
    destroy() {
      preference?.removeEventListener?.("change", refresh);
      observer?.destroy();
    },
  };
}

function observeGrid(grid: HTMLElement, layout?: Readable<unknown>) {

  const running = new Map<HTMLElement, Animation>();
  const morph = createGridMorph(grid);
  let slots = measure(grid);
  let pending: MorphCapture | null = null;
  let destroyed = false;
  let initial = true;

  // The store emits before Svelte updates the DOM, so the old layout is still readable.
  const unsubscribe = layout?.subscribe(() => {
    if (initial) {
      initial = false;
      return;
    }
    if (pending !== null) return;
    pending = morph.capture();
    void tick().then(() => {
      const captured = pending;
      pending = null;
      if (captured === null || destroyed) return;
      for (const animation of running.values()) animation.cancel();
      running.clear();
      slots = measure(grid);
      morph.play(captured);
    });
  });

  function glide(sameSize: boolean): void {
    if (grid.children.length > MAX_ANIMATED_CARDS) {
      slots.clear();
      return;
    }
    const viewport = window.innerHeight;
    const viewportTop = -grid.getBoundingClientRect().top;
    const top = viewportTop - viewport;
    const bottom = viewportTop + 2 * viewport;
    const nearViewport = (y: number, height: number) => y + height > top && y < bottom;
    const next = measure(grid);
    const glides: Glide[] = [];
    for (const [card, slot] of next) {
      const previous = slots.get(card);
      if (previous === undefined) continue;
      if (sameSize ? previous.left === slot.left && previous.top === slot.top : previous.row === slot.row) continue;
      const inflight = running.has(card) ? currentOffset(card) : { x: 0, y: 0 };
      const fromTop = previous.top + inflight.y;
      if (!nearViewport(fromTop, previous.height) && !nearViewport(slot.top, slot.height)) continue;
      glides.push({ card, x: previous.left - slot.left + inflight.x, y: fromTop - slot.top });
    }
    slots = next;
    play(glides);
  }

  function play(glides: Glide[]): void {
    for (const { card, x, y } of glides) {
      running.get(card)?.cancel();
      const animation = card.animate(
        [{ transform: `translate(${x}px, ${y}px)` }, { transform: "translate(0, 0)" }],
        { duration, easing },
      );
      animation.onfinish = () => running.delete(card);
      running.set(card, animation);
    }
  }

  // ResizeObserver callbacks run once per frame between layout and paint, so the
  // new layout is never painted before the glide starts. The first card is observed
  // too, since a new tile size can reflow the cards without resizing the grid.
  const resizeObserver = new ResizeObserver(() => glide(false));
  let sample: Element | null = null;
  function observeSample(): void {
    const first = grid.firstElementChild;
    if (first === sample) return;
    if (sample !== null) resizeObserver.unobserve(sample);
    sample = first;
    if (first !== null) resizeObserver.observe(first);
  }

  // Mutation callbacks run before the next paint, after Svelte has moved the cards.
  const mutationObserver = new MutationObserver(() => {
    if (pending === null) glide(true);
    else slots = measure(grid);
    observeSample();
  });

  resizeObserver.observe(grid);
  observeSample();
  mutationObserver.observe(grid, { childList: true });

  return {
    destroy: () => {
      destroyed = true;
      unsubscribe?.();
      morph.destroy();
      resizeObserver.disconnect();
      mutationObserver.disconnect();
      for (const animation of running.values()) animation.cancel();
      running.clear();
    },
  };
}

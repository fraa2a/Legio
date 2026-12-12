import { tick } from "svelte";
import { animatePanel } from "./panel-motion";
import { popoverDuration } from "../../utils/motion";

// The open trigger and its panel draw this surface together.
export const openSurface = "legio-popover shadow-xl shadow-black/30 light:shadow-zinc-900/15";

type ShowSteps = {
  // Positions the mounted panel before it enters the top layer.
  place: (panel: HTMLElement) => void | Promise<void>;
  // Adjusts the panel once it is in the top layer and has a measurable size.
  settle?: (panel: HTMLElement) => void;
};

// A popover panel that grows out of its trigger as one surface and collapses back into it.
// Clicking or focusing outside `root` closes it; resizing the window dismisses it at once.
export class ExpandingSurface {
  open = $state(false);
  closing = $state(false);
  panel = $state<HTMLElement>();
  readonly expanded = $derived(this.open && !this.closing);

  readonly #root: () => HTMLElement | undefined;
  readonly #trigger: () => HTMLElement | undefined;
  readonly #collapsed: Keyframe;
  #animation?: Animation;

  constructor(options: { root: () => HTMLElement | undefined; trigger: () => HTMLElement | undefined; collapsed: Keyframe }) {
    this.#root = options.root;
    this.#trigger = options.trigger;
    this.#collapsed = options.collapsed;

    $effect(() => {
      if (!this.open) return;
      window.addEventListener("resize", this.dismiss);
      return () => window.removeEventListener("resize", this.dismiss);
    });
  }

  // Resolves to the shown panel, or null when the surface closed while it was opening.
  show = async (steps: ShowSteps): Promise<HTMLElement | null> => {
    if (this.closing && this.panel && this.#animation) {
      this.closing = false;
      this.#animation = animatePanel(this.panel, this.#collapsed, this.#animation);
      return this.panel;
    }
    if (this.open) return null;
    this.open = true;
    await tick();
    if (!this.open || !this.panel) return null;
    await steps.place(this.panel);
    if (!this.open || !this.panel?.isConnected) return null;
    this.panel.showPopover();
    steps.settle?.(this.panel);
    await tick();
    if (!this.open || !this.panel?.isConnected) return null;
    if (this.closing) return null;
    if (popoverDuration > 0) {
      this.#animation = animatePanel(this.panel, this.#collapsed);
    }
    return this.panel;
  };

  // Collapses the panel back into the trigger before removing it.
  close = (restoreFocus: boolean): void => {
    if (!this.open || this.closing) return;
    if (restoreFocus) this.#trigger()?.focus();
    if (popoverDuration === 0 || !this.panel) {
      this.dismiss();
      return;
    }
    this.closing = true;
    this.#animation = animatePanel(this.panel, this.#collapsed, this.#animation, this.dismiss);
  };

  // Closes at once, where the panel would no longer line up with its trigger.
  dismiss = (): void => {
    if (this.#animation) {
      this.#animation.onfinish = null;
      this.#animation.cancel?.();
      this.#animation = undefined;
    }
    this.open = false;
    this.closing = false;
  };

  closeOutside = (event: Event): void => {
    if (this.open && !this.#root()?.contains(event.target as Node)) this.close(false);
  };

  // Escape closes only this panel, not a dialog or view around it.
  closeOnEscape = (event: KeyboardEvent): void => {
    if (event.key !== "Escape" || !this.expanded) return;
    event.preventDefault();
    event.stopPropagation();
    this.close(true);
  };
}

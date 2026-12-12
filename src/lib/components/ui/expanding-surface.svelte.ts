import { tick } from "svelte";
import { popoverDuration, popoverEasing } from "../../utils/motion";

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

  constructor(options: { root: () => HTMLElement | undefined; trigger: () => HTMLElement | undefined; collapsed: Keyframe }) {
    this.#root = options.root;
    this.#trigger = options.trigger;
    this.#collapsed = options.collapsed;

    $effect(() => {
      if (!this.open) return;
      const preference = window.matchMedia?.("(prefers-reduced-motion: reduce)");
      const settle = () => {
        if (!preference?.matches) return;
        for (const animation of this.panel?.getAnimations() ?? []) animation.finish();
      };
      preference?.addEventListener?.("change", settle);
      window.addEventListener("resize", this.dismiss);
      return () => {
        preference?.removeEventListener?.("change", settle);
        window.removeEventListener("resize", this.dismiss);
      };
    });
  }

  // Resolves to the shown panel, or null when the surface closed while it was opening.
  show = async (steps: ShowSteps): Promise<HTMLElement | null> => {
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
    if (popoverDuration > 0) {
      this.panel.animate([this.#collapsed, { height: `${this.panel.offsetHeight}px` }], { duration: popoverDuration, easing: popoverEasing });
    }
    return this.panel;
  };

  // Collapses the panel back into the trigger before removing it.
  close = (restoreFocus: boolean): void => {
    if (!this.open || this.closing) return;
    if (restoreFocus) this.#trigger()?.focus();
    if (popoverDuration === 0 || !this.panel) {
      this.open = false;
      return;
    }
    this.closing = true;
    const animation = this.panel.animate([{ height: `${this.panel.offsetHeight}px` }, this.#collapsed], { duration: popoverDuration * 0.75, easing: popoverEasing, fill: "forwards" });
    animation.onfinish = this.dismiss;
  };

  // Closes at once, where the panel would no longer line up with its trigger.
  dismiss = (): void => {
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

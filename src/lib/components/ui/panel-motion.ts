import { popoverDuration, popoverEasing } from "../../utils/motion";

// Capture the rendered height before cancelling a transition that is changing direction.
export function animatePanel(
  panel: HTMLElement, collapsed: Keyframe, current?: Animation, onClose?: () => void,
): Animation {
  const start = current || onClose ? { height: `${panel.getBoundingClientRect().height}px` } : collapsed;
  if (current) {
    current.onfinish = null;
    current.cancel?.();
  }
  const end = onClose ? collapsed : { height: `${panel.offsetHeight}px` };
  const animation = panel.animate([start, end], {
    duration: onClose ? popoverDuration * 0.75 : popoverDuration,
    easing: popoverEasing,
    fill: onClose ? "forwards" : "none",
  });
  const preference = window.matchMedia?.("(prefers-reduced-motion: reduce)");
  const settle = () => {
    if (preference?.matches) animation.finish();
  };
  const cleanup = () => preference?.removeEventListener?.("change", settle);
  preference?.addEventListener?.("change", settle);
  animation.oncancel = cleanup;
  animation.onfinish = () => {
    cleanup();
    onClose?.();
  };
  return animation;
}

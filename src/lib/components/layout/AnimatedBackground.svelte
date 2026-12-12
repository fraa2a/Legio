<script lang="ts">
  import { onMount } from "svelte";
  import { createBackgroundPointer } from "./background-loop";
  import { seedParticles, stepParticle, type Particle } from "./particle-engine";

  let { opacity, color, active = true }: {
    opacity: number;
    color: string;
    active?: boolean;
  } = $props();

  let container: HTMLDivElement;
  let canvas = $state<HTMLCanvasElement>();
  let update = $state<((enabled: boolean) => void)>();
  $effect(() => update?.(active));

  onMount(() => {
    if (!canvas) return;
    const surface = canvas;
    const maybeContext = surface.getContext("2d");
    if (!maybeContext) return;
    const context: CanvasRenderingContext2D = maybeContext;

    const motion = window.matchMedia("(prefers-reduced-motion: reduce)");
    let particles: Particle[] = [];
    const pointerInput = createBackgroundPointer(container);
    let pointer = { x: -1000, y: -1000 };
    let width = 0;
    let height = 0;
    let ratio = 0;
    let frame = 0;
    let resizePending = false;
    let stale = true;
    const rgb = color.match(/[\da-f]{2}/gi)?.slice(0, 3).map((part) => Number.parseInt(part, 16)) ?? [130, 200, 220];
    const ink = `${rgb[0]}, ${rgb[1]}, ${rgb[2]}`;

    function schedule(): void {
      if (frame === 0 && (active || resizePending)) frame = requestAnimationFrame(draw);
    }

    function resize(): void {
      resizePending = false;
      const bounds = container.getBoundingClientRect();
      pointerInput.cacheBounds(bounds);
      const nextRatio = Math.min(window.devicePixelRatio || 1, 2);
      if (bounds.width === width && bounds.height === height && nextRatio === ratio) return;
      width = bounds.width;
      height = bounds.height;
      ratio = nextRatio;
      surface.width = Math.round(width * ratio);
      surface.height = Math.round(height * ratio);
      context.setTransform(ratio, 0, 0, ratio, 0, 0);
      const count = Math.max(12, Math.min(48, Math.round(width * height / 14000)));
      particles = seedParticles(count, width, height, Math.random, (random) => [(random() - 0.5) * 0.42, (random() - 0.5) * 0.42]);
      stale = true;
    }

    function resized(): void {
      resizePending = true;
      pointerInput.invalidateBounds();
      schedule();
    }

    function draw(): void {
      frame = 0;
      if (resizePending) resize();
      const reduced = motion.matches;
      if (!active || (reduced && !stale)) return;
      if (!reduced) pointer = pointerInput.sample() ?? pointer;
      stale = false;
      context.clearRect(0, 0, width, height);
      for (let index = 0; index < particles.length; index += 1) {
        const particle = particles[index];
        if (!reduced) stepParticle(particle, width, height, "bounce");
        for (let other = index + 1; other < particles.length; other += 1) {
          const next = particles[other];
          const squared = (particle.x - next.x) ** 2 + (particle.y - next.y) ** 2;
          if (squared > 140 ** 2) continue;
          const distance = Math.sqrt(squared);
          context.strokeStyle = `rgba(${ink}, ${0.35 * (1 - distance / 140)})`;
          context.beginPath();
          context.moveTo(particle.x, particle.y);
          context.lineTo(next.x, next.y);
          context.stroke();
        }
        const pointerDistance = Math.hypot(particle.x - pointer.x, particle.y - pointer.y);
        if (pointerDistance < 180) {
          context.strokeStyle = `rgba(${ink}, ${0.5 * (1 - pointerDistance / 180)})`;
          context.beginPath();
          context.moveTo(particle.x, particle.y);
          context.lineTo(pointer.x, pointer.y);
          context.stroke();
        }
        context.fillStyle = `rgba(${ink}, 0.8)`;
        context.beginPath();
        context.arc(particle.x, particle.y, 1.7, 0, Math.PI * 2);
        context.fill();
      }
      if (!reduced) schedule();
    }

    function moved(event: PointerEvent): void {
      if (!active || motion.matches) return;
      pointerInput.move(event);
    }

    function motionChanged(): void {
      stale = true;
      schedule();
    }

    const observer = new ResizeObserver(resized);
    observer.observe(container);
    window.addEventListener("pointermove", moved, { passive: true });
    window.addEventListener("resize", resized, { passive: true });
    window.addEventListener("scroll", pointerInput.invalidateBounds, { passive: true, capture: true });
    motion.addEventListener("change", motionChanged);
    resize();
    update = (enabled) => {
      if (enabled) {
        stale = true;
        schedule();
      } else if (!resizePending) {
        cancelAnimationFrame(frame);
        frame = 0;
      }
    };
    return () => {
      update = undefined;
      cancelAnimationFrame(frame);
      observer.disconnect();
      window.removeEventListener("pointermove", moved);
      window.removeEventListener("resize", resized);
      window.removeEventListener("scroll", pointerInput.invalidateBounds, true);
      motion.removeEventListener("change", motionChanged);
    };
  });
</script>

<div bind:this={container} class="animated-background" style:opacity={opacity / 100} aria-hidden="true">
  <canvas bind:this={canvas}></canvas>
</div>

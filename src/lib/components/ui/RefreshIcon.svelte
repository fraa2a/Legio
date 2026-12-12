<script lang="ts">
  import Icon from "./Icon.svelte";

  let { spinning }: { spinning: boolean } = $props();

  let turning = $state(false);

  $effect(() => {
    const preference = window.matchMedia?.("(prefers-reduced-motion: reduce)");
    const update = () => {
      if (preference?.matches) turning = false;
      else if (spinning) turning = true;
    };
    update();
    preference?.addEventListener?.("change", update);
    return () => preference?.removeEventListener?.("change", update);
  });

  // The icon only stops on an iteration boundary, so it always completes the
  // current turn and rests at its original angle.
  function finishTurn(): void {
    if (!spinning) turning = false;
  }
</script>

<span
  class="inline-flex {turning ? 'motion-safe:animate-spin' : ''} {spinning ? 'motion-reduce:opacity-50' : ''}"
  onanimationiteration={finishTurn}
>
  <Icon name="reload" />
</span>

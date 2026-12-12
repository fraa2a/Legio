<script lang="ts">
  import { prefersReducedMotion } from "svelte/motion";
  import Icon from "./Icon.svelte";

  let { spinning }: { spinning: boolean } = $props();

  let turning = $state(false);

  $effect(() => {
    if (prefersReducedMotion.current) turning = false;
    else if (spinning) turning = true;
  });

  // The icon only stops on an iteration boundary, so it always completes the
  // current turn and rests at its original angle.
  function finishTurn(): void {
    if (!spinning) turning = false;
  }
</script>

<span
  class="inline-flex {turning ? 'animate-spin' : ''} {spinning && prefersReducedMotion.current ? 'opacity-50' : ''}"
  onanimationiteration={finishTurn}
>
  <Icon name="reload" />
</span>

<script lang="ts">
  import { createDraftAutosave } from "../../src/lib/services/autosave.svelte.js";

  let { persist }: { persist: (draft: string) => Promise<void> } = $props();
  let text = $state("");
  const autosave = createDraftAutosave<string>({ capture: () => text, persist });
  autosave.setBaseline("");

  export function type(value: string): void {
    text = value;
  }

  export function read(): string {
    return text;
  }
</script>

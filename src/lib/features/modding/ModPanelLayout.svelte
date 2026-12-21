<script lang="ts">
  import type { ComponentProps, Snippet } from "svelte";
  import { modPanelState, type ModPanelState } from "./mod-panel-model";
  import ModPanel from "./ModPanel.svelte";

  type PanelProps = ComponentProps<typeof ModPanel>;

  let {
    openOnInstalled = false,
    children,
    ...panelProps
  }: Omit<PanelProps, "openOnInstalled"> & {
    openOnInstalled?: boolean;
    children: Snippet;
  } = $props();

  // Below lg the open panel overlays the list; the column only holds the expand control.
  const columns: Record<ModPanelState, string> = {
    none: "grid-cols-[minmax(0,1fr)_0px] gap-x-0",
    collapsed: "grid-cols-[minmax(0,1fr)_2rem] gap-x-0.5",
    open: "grid-cols-[minmax(0,1fr)_0px] gap-x-0 lg:grid-cols-[minmax(0,1fr)_28rem] lg:gap-x-0.5 xl:grid-cols-[minmax(0,1fr)_32rem]",
  };
  const panelState = $derived(modPanelState(panelProps.tabs));
</script>

<!-- The list scrolls on its own so the mod panel beside it keeps its place. The column widths animate so the list resizes with the panel. -->
<div class="relative grid min-h-0 flex-1 transition-[grid-template-columns,column-gap]  motion-reduce:transition-none {columns[panelState]}">
  <div class="flex min-h-0 min-w-0 flex-col gap-4 overflow-y-auto">
    {@render children()}
  </div>
  <ModPanel {...panelProps} {openOnInstalled} />
</div>

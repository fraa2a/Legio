<script lang="ts">
  let {
    label,
    labelHidden = false,
    checked = $bindable(false),
    disabled = false,
    onChange,
  }: {
    label: string;
    labelHidden?: boolean;
    checked?: boolean;
    disabled?: boolean;
    onChange?: (checked: boolean) => void;
  } = $props();
</script>

<label class="flex items-center justify-between gap-4 {disabled ? 'cursor-not-allowed opacity-50' : 'cursor-pointer'}">
  <span class="{labelHidden ? 'sr-only' : 'min-w-0 [overflow-wrap:anywhere] text-sm font-medium text-legio-fg'}">{label}</span>
  <span
    class="relative inline-flex h-6 w-11 shrink-0 items-center rounded-full bg-legio-fill-active transition-colors has-checked:bg-legio-accent has-focus-visible:outline-2 has-focus-visible:outline-offset-2 has-focus-visible:outline-(--legio-focus)"
  >
    <input
      type="checkbox"
      role="switch"
      class="peer sr-only"
      {disabled}
      {checked}
      onchange={(event) => {
        const next = event.currentTarget.checked;
        if (onChange) {
          onChange(next);
          event.currentTarget.checked = checked;
        } else {
          checked = next;
        }
      }}
    />
    <span
      aria-hidden="true"
      class="pointer-events-none absolute top-0.5 start-0.5 size-5 rounded-full bg-white shadow-sm transition-transform peer-checked:translate-x-5 rtl:peer-checked:-translate-x-5 peer-checked:bg-legio-accent-text"
    ></span>
  </span>
</label>

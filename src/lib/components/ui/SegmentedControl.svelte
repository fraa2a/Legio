<script lang="ts" generics="T extends string">
  let {
    name,
    label,
    labelHidden = false,
    options,
    value,
    disabled = false,
    onChange,
    class: className = "",
  }: {
    name: string;
    label: string;
    labelHidden?: boolean;
    options: { value: T; label: string }[];
    value: T | null;
    disabled?: boolean;
    onChange: (value: T) => void;
    class?: string;
  } = $props();
</script>

<fieldset {disabled} class="min-w-0 {className}">
  <legend class={labelHidden ? "sr-only" : "mb-1.5 text-sm font-medium text-legio-fg"}>{label}</legend>
  <div class="grid grid-flow-col auto-cols-fr gap-1 legio-glass rounded-card p-1">
    {#each options as option (option.value)}
      <label class="min-w-0 cursor-pointer has-disabled:cursor-not-allowed has-disabled:opacity-50">
        <input
          class="peer sr-only"
          type="radio"
          {name}
          value={option.value}
          checked={value === option.value}
          onchange={(event) => {
            onChange(option.value);
            const group = event.currentTarget.closest("fieldset");
            if (group === null) return;
            for (const input of group.querySelectorAll<HTMLInputElement>('input[type="radio"]')) {
              input.checked = input.value === value;
            }
          }}
        />
        <span class="block truncate rounded-control px-3 py-1.5 text-center text-sm text-legio-fg-muted transition-colors hover:text-legio-fg peer-checked:bg-legio-fill-active peer-checked:text-legio-fg peer-focus-visible:outline-2 peer-focus-visible:outline-offset-2 peer-focus-visible:outline-(--legio-focus)">{option.label}</span>
      </label>
    {/each}
  </div>
</fieldset>

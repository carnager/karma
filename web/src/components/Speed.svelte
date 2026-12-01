<script lang="ts">
  // A user's upload speed as four bars, with the number next to them.
  import { speed } from "../lib/format";

  let { value }: { value: number } = $props();

  const MB = 1024 * 1024;
  const level = $derived(value >= 4 * MB ? 4 : value >= MB ? 3 : value >= MB / 4 ? 2 : 1);
</script>

<span class="num inline-flex items-center gap-1.5" title="Upload speed">
  <span class="flex items-end gap-px" aria-hidden="true">
    {#each [4, 6, 8, 10] as height, i (height)}
      <span class="w-[3px] rounded-[1px] {i < level ? 'bg-muted' : 'bg-line'}" style="height: {height}px"></span>
    {/each}
  </span>
  {speed(value)}
</span>

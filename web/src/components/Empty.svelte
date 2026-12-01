<script lang="ts">
  // What a view shows when it has nothing to show.
  import type { Snippet } from "svelte";
  import Icon, { type IconName } from "./Icon.svelte";

  let { icon, title, children }: { icon: IconName; title: string; children: Snippet } = $props();
</script>

<div class="flex flex-col items-center px-6 py-16 text-center text-muted">
  <span class="mb-4 inline-flex size-14 items-center justify-center rounded-2xl bg-accent-soft text-accent">
    <Icon name={icon} size={26} />
  </span>
  <p class="text-[16px] font-medium text-fg">{title}</p>
  <div class="mt-1 max-w-md text-[13px]">{@render children()}</div>
</div>

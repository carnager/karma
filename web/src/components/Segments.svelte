<script lang="ts">
  // Progress of a folder: one segment per file, so it's honest even while
  // the sizes of waiting files aren't known.
  import type { Download } from "../lib/types";

  let { downloads }: { downloads: Download[] } = $props();

  const parts = $derived(
    downloads.map((d) => {
      const s = d.state;
      switch (s.state) {
        case "completed":
          return { id: d.id, fill: 100, color: "bg-ok" };
        case "failed":
        case "cancelled":
          return { id: d.id, fill: 100, color: "bg-err" };
        case "transferring":
          return { id: d.id, fill: s.size ? (s.bytes / s.size) * 100 : 0, color: "bg-accent" };
        default:
          return { id: d.id, fill: 0, color: "" };
      }
    }),
  );
  const done = $derived(downloads.filter((d) => d.state.state === "completed").length);
  // Gaps would swallow the segments of big folders.
  const gap = $derived(parts.length > 80 ? "gap-0" : parts.length > 30 ? "gap-px" : "gap-0.5");
</script>

<div
  class="flex h-1.5 w-full overflow-hidden rounded-full {gap}"
  role="progressbar"
  aria-label="{done} of {parts.length} files done"
  aria-valuemin={0}
  aria-valuemax={parts.length}
  aria-valuenow={done}
>
  {#each parts as part (part.id)}
    <div class="h-full min-w-0 flex-1 bg-surface-2">
      <div class="h-full transition-[width] duration-500 ease-out {part.color}" style="width: {part.fill}%"></div>
    </div>
  {/each}
</div>

<script lang="ts">
  import type { Quality } from "../lib/format";

  let { quality }: { quality: Quality | null } = $props();

  // Lossless reads as the "good" option; low-bitrate lossy as a warning.
  const tone = $derived(
    !quality
      ? "bg-surface-2 text-muted"
      : quality.lossless
        ? "bg-ok-soft text-ok"
        : quality.bitrate != null && quality.bitrate < 192
          ? "bg-warn-soft text-warn"
          : "bg-surface-2 text-fg",
  );
</script>

<span class="badge {tone}">{quality?.label ?? "Other"}</span>

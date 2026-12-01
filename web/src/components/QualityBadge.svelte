<script lang="ts">
  import type { Quality } from "../lib/format";

  let { quality }: { quality: Quality | null } = $props();

  const hires = $derived(
    !!quality?.lossless && ((quality.bitDepth ?? 0) > 16 || (quality.sampleRate ?? 0) > 48_000),
  );

  // Lossless reads as the "good" option, hi-res stands out from it, and
  // low-bitrate lossy is a warning.
  const tone = $derived(
    !quality
      ? "bg-surface-2 text-muted"
      : hires
        ? "bg-hires-soft text-hires"
        : quality.lossless
          ? "bg-ok-soft text-ok"
          : quality.bitrate != null && quality.bitrate < 192
            ? "bg-warn-soft text-warn"
            : "bg-surface-2 text-fg",
  );
</script>

<span class="badge {tone}">{quality?.label ?? "Other"}</span>

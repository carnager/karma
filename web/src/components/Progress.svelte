<script lang="ts">
  let {
    value,
    tone = "accent",
    class: className = "",
  }: { value: number; tone?: "accent" | "ok" | "err" | "muted"; class?: string } = $props();

  const fill = $derived(
    { accent: "bg-accent", ok: "bg-ok", err: "bg-err", muted: "bg-muted/40" }[tone],
  );
  const pct = $derived(Math.max(0, Math.min(100, value * 100)));
</script>

<div
  class="h-1.5 w-full overflow-hidden rounded-full bg-surface-2 {className}"
  role="progressbar"
  aria-valuemin={0}
  aria-valuemax={100}
  aria-valuenow={Math.round(pct)}
>
  <div class="h-full rounded-full transition-[width] duration-500 ease-out {fill}" style="width: {pct}%"></div>
</div>

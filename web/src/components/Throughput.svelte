<script lang="ts">
  // One direction's total speed over the last two minutes.
  import { speed } from "../lib/format";
  import { HISTORY_MS, karma } from "../lib/store.svelte";

  let { of, plain = false }: { of: "down" | "up"; /** Only the line, without scale or hover. */ plain?: boolean } =
    $props();

  const H = 100;
  let width = $state(0);
  let hover = $state<number | null>(null);

  const end = $derived(karma.history.at(-1)?.at ?? 0);
  const peak = $derived(karma.history.reduce((m, s) => Math.max(m, s[of]), 0));
  // Never zoom in on noise below 64 KB/s.
  const top = $derived(Math.max(peak * 1.15, 64 * 1024));
  const x = (at: number) => (1 - (end - at) / HISTORY_MS) * width;
  const y = (value: number) => H - (value / top) * H;

  const line = $derived(
    karma.history.map((s, i) => `${i ? "L" : "M"}${x(s.at).toFixed(1)} ${y(s[of]).toFixed(1)}`).join(""),
  );
  const first = $derived(karma.history[0]);
  const area = $derived(first ? `${line}L${width} ${H}L${x(first.at).toFixed(1)} ${H}Z` : "");
  const color = $derived(of === "down" ? "var(--down)" : "var(--up)");

  // The sample nearest to the pointer.
  const pointed = $derived.by(() => {
    if (hover == null) return null;
    let best = null;
    for (const s of karma.history) {
      if (!best || Math.abs(x(s.at) - hover) < Math.abs(x(best.at) - hover)) best = s;
    }
    return best;
  });
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div
  class="relative h-full"
  bind:clientWidth={width}
  onpointermove={plain ? undefined : (e) => (hover = e.clientX - e.currentTarget.getBoundingClientRect().left)}
  onpointerleave={() => (hover = null)}
>
  <svg
    class="absolute inset-0 size-full"
    viewBox="0 0 {Math.max(width, 1)} {H}"
    preserveAspectRatio="none"
    role={plain ? undefined : "img"}
    aria-hidden={plain}
    aria-label={plain ? undefined : `${of === "down" ? "Download" : "Upload"} speed over the last two minutes, peak ${speed(peak)}`}
  >
    {#if !plain}
      <line x1="0" x2={width} y1={H - 0.5} y2={H - 0.5} stroke="var(--border)" vector-effect="non-scaling-stroke" />
    {/if}
    {#if peak > 0}
      <path d={area} fill={color} opacity="0.14" />
      <path
        d={line}
        fill="none"
        stroke={color}
        stroke-width={plain ? 1.5 : 2}
        stroke-linejoin="round"
        vector-effect="non-scaling-stroke"
      />
    {/if}
  </svg>
  {#if pointed && peak > 0}
    {@const left = x(pointed.at)}
    <div class="pointer-events-none absolute inset-y-0 w-px bg-muted/50" style="left: {left}px"></div>
    <div
      class="pointer-events-none absolute size-2 -translate-1/2 rounded-full ring-2 ring-surface"
      style="left: {left}px; top: {y(pointed[of])}%; background: {color}"
    ></div>
    <div
      class="num pointer-events-none absolute top-0 z-10 rounded-md border border-line bg-surface px-2 py-1 text-[12px] whitespace-nowrap shadow-md"
      style="left: {left}px; transform: translateX({left > width / 2 ? 'calc(-100% - 8px)' : '8px'})"
    >
      {speed(pointed[of])}
      <span class="text-muted">· {Math.round((end - pointed.at) / 1000)} s ago</span>
    </div>
  {/if}
</div>

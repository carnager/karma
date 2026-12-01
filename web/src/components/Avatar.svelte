<script lang="ts">
  // A user's picture if one is given, else their initial on a color of their own.
  let { username, src = null, size = 32 }: { username: string; src?: string | null; size?: number } = $props();

  const hue = $derived([...username].reduce((h, c) => (h * 31 + (c.codePointAt(0) ?? 0)) % 360, 7));
  const initial = $derived(([...username].find((c) => /[\p{L}\p{N}]/u.test(c)) ?? "?").toUpperCase());

  /** A picture the browser can't decode. */
  let broken = $state<string | null>(null);
</script>

{#if src && src !== broken}
  <img {src} alt="" class="shrink-0 rounded-full object-cover" style="width: {size}px; height: {size}px" onerror={() => (broken = src)} />
{:else}
  <span
    class="inline-flex shrink-0 items-center justify-center rounded-full font-semibold select-none"
    style="width: {size}px; height: {size}px; font-size: {size * 0.44}px;
      background: light-dark(oklch(0.9 0.06 {hue}), oklch(0.34 0.07 {hue}));
      color: light-dark(oklch(0.4 0.11 {hue}), oklch(0.86 0.09 {hue}))"
    aria-hidden="true">{initial}</span
  >
{/if}

<script lang="ts">
  import { fly } from "svelte/transition";
  import { karma } from "../lib/store.svelte";
</script>

<div
  class="pointer-events-none fixed inset-x-0 bottom-20 z-40 flex justify-center px-4 lg:bottom-6 lg:pl-64"
  aria-live="polite"
>
  {#if karma.notice}
    <div
      transition:fly={{ y: 12, duration: 150 }}
      class="pointer-events-auto flex max-w-md items-center gap-3 rounded-xl border px-4 py-2.5 text-[13px] shadow-xl
        {karma.notice.error ? 'border-err/30 bg-err-soft text-err' : 'border-line bg-surface text-fg'}"
    >
      {karma.notice.text}
      {#if karma.notice.href}
        <a class="font-medium text-accent hover:underline" href={karma.notice.href}>View</a>
      {/if}
    </div>
  {/if}
</div>

<script lang="ts">
  import { fly } from "svelte/transition";
  import { karma } from "../lib/store.svelte";
</script>

<div class="pointer-events-none fixed inset-x-0 bottom-4 z-30 flex justify-center px-4" aria-live="polite">
  {#if karma.notice}
    <div
      transition:fly={{ y: 12, duration: 150 }}
      class="pointer-events-auto max-w-md rounded-lg border px-3.5 py-2 text-[13px] shadow-lg
        {karma.notice.error ? 'border-err/30 bg-err-soft text-err' : 'border-line bg-surface text-fg'}"
    >
      {karma.notice.text}
    </div>
  {/if}
</div>

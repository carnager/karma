<script lang="ts">
  // Whether a buddy is there, at the corner of their avatar.
  import { karma } from "../lib/store.svelte";

  let { username }: { username: string } = $props();

  const presence = $derived(karma.users.get(username)?.presence);
  const look = $derived(
    { online: ["bg-ok", "Online"], away: ["bg-warn", "Away"], offline: ["bg-muted", "Offline"] }[presence ?? "offline"],
  );
</script>

{#if presence}
  <span
    class="absolute right-0 bottom-0 size-2.5 rounded-full ring-2 ring-surface {look?.[0]}"
    title={look?.[1]}
    role="img"
    aria-label={look?.[1]}
  ></span>
{/if}

<script lang="ts">
  // Public chat rooms, to enter one or make a new one.
  import { onMount } from "svelte";
  import { plural } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import Icon from "./Icon.svelte";

  let { onclose }: { onclose: () => void } = $props();

  const LIMIT = 200;

  let dialog: HTMLDialogElement | undefined = $state();
  let filter = $state("");

  const found = $derived(
    karma.publicRooms.filter((r) => r.name.toLowerCase().includes(filter.trim().toLowerCase())),
  );
  const exact = $derived(karma.publicRooms.some((r) => r.name === filter.trim()));

  onMount(() => {
    dialog?.showModal();
    void karma.loadPublicRooms();
  });

  async function enter(name: string) {
    if (!(await karma.joinRoom(name))) return;
    dialog?.close();
    location.hash = `#/rooms/${encodeURIComponent(name)}`;
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const name = filter.trim();
    if (name) void enter(exact || found.length === 0 ? name : found[0]!.name);
  }
</script>

<dialog
  bind:this={dialog}
  class="m-auto w-[min(30rem,calc(100vw-2rem))] rounded-xl border border-line bg-surface p-0 text-fg shadow-2xl backdrop:bg-black/40"
  {onclose}
>
  <div class="flex items-center gap-2 border-b border-line px-4 py-3">
    <h2 class="flex-1 font-semibold">Chat rooms</h2>
    <button class="icon-btn" aria-label="Close" onclick={() => dialog?.close()}><Icon name="x" /></button>
  </div>
  <form class="px-4 pt-3" onsubmit={submit}>
    <!-- svelte-ignore a11y_autofocus -->
    <input class="input" placeholder="Find a room" aria-label="Find a room" maxlength="24" autofocus bind:value={filter} />
  </form>
  <ul class="m-2 h-80 overflow-y-auto px-2 text-[13px]">
    {#each found.slice(0, LIMIT) as room (room.name)}
      <li>
        <button
          class="flex h-8 w-full items-center gap-2 rounded-lg px-2 text-left hover:bg-surface-2"
          onclick={() => enter(room.name)}
        >
          <Icon name="hash" size={14} class="text-muted" />
          <span class="truncate">{room.name}</span>
          {#if karma.rooms.has(room.name)}<Icon name="check" size={14} class="text-ok" />{/if}
          <span class="num ml-auto shrink-0 text-[12px] text-muted">{plural(room.users, "user")}</span>
        </button>
      </li>
    {/each}
    {#if found.length > LIMIT}
      <li class="px-2 py-2 text-[12px] text-muted">{found.length - LIMIT} more; type to narrow down.</li>
    {/if}
    {#if filter.trim() && !exact}
      <li>
        <button
          class="flex h-8 w-full items-center gap-2 rounded-lg px-2 text-left text-accent hover:bg-surface-2"
          onclick={() => enter(filter.trim())}
        >
          <Icon name="plus" size={14} />Enter “{filter.trim()}”, or make it
        </button>
      </li>
    {:else if found.length === 0}
      <li class="px-2 py-8 text-center text-muted">No rooms listed yet.</li>
    {/if}
  </ul>
</dialog>

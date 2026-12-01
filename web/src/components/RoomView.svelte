<script lang="ts">
  import { nameHue, plural } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import Icon from "./Icon.svelte";

  let { name }: { name: string } = $props();

  let text = $state("");
  let sending = $state(false);
  let showUsers = $state(false);
  let scroller: HTMLElement | undefined = $state();
  let input: HTMLInputElement | undefined = $state();
  let focused = $state(document.hasFocus());

  const room = $derived(karma.rooms.get(name));
  const details = $derived(karma.roomDetails.get(name));
  const users = $derived(
    [...(details?.users ?? [])].sort((a, b) => a.localeCompare(b, undefined, { sensitivity: "base" })),
  );
  const own = $derived(karma.status?.username ?? "");

  $effect(() => {
    if (!karma.roomDetails.has(name)) void karma.loadRoom(name);
  });

  $effect(() => {
    karma.inRoom = name;
    input?.focus();
    return () => (karma.inRoom = null);
  });

  // Only read if someone is looking.
  $effect(() => {
    if (room && (room.unread > 0 || room.mentioned) && focused) void karma.roomRead(name);
  });

  // Follow along, unless scrolled up to read.
  const lastId = $derived(details?.messages.at(-1)?.id);
  let atBottom = true;
  $effect(() => {
    void lastId;
    if (scroller && atBottom) scroller.scrollTop = scroller.scrollHeight;
  });

  function onScroll() {
    if (scroller) atBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 40;
  }

  async function send(event: SubmitEvent) {
    event.preventDefault();
    const message = text.trim();
    if (!message || sending) return;
    sending = true;
    atBottom = true;
    if (await karma.say(name, message)) text = "";
    sending = false;
    input?.focus();
  }

  async function leave() {
    await karma.leaveRoom(name);
    location.hash = "#/messages";
  }

  function time(at: number): string {
    return new Date(at * 1000).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  }

  function color(user: string): string {
    const hue = nameHue(user);
    return `light-dark(oklch(0.45 0.13 ${hue}), oklch(0.8 0.1 ${hue}))`;
  }

  /** Puts a name into what's being written. */
  function mention(user: string) {
    text = text ? `${text} ${user} ` : `${user}: `;
    input?.focus();
  }

  function isMention(message: string): boolean {
    return own !== "" && message.toLowerCase().includes(own.toLowerCase());
  }
</script>

<svelte:window onfocus={() => (focused = true)} onblur={() => (focused = false)} />

<header class="flex items-center gap-2.5 border-b border-line px-3 py-2.5">
  <a class="icon-btn md:hidden" href="#/messages" aria-label="Back to conversations"><Icon name="back" /></a>
  <Icon name="hash" size={18} class="text-muted" />
  <h2 class="min-w-0 flex-1 truncate font-medium">{name}</h2>
  <button class="btn-ghost" aria-expanded={showUsers} onclick={() => (showUsers = !showUsers)}>
    <Icon name="user" size={15} /><span class="num">{plural(room?.users ?? 0, "user")}</span>
  </button>
  <button class="btn-ghost" title="Leave the room" aria-label="Leave the room" onclick={leave}>
    <Icon name="logout" size={15} /><span class="max-sm:hidden">Leave</span>
  </button>
</header>

<div class="flex min-h-0 flex-1">
  <div
    bind:this={scroller}
    class="flex min-h-0 min-w-0 flex-1 flex-col overflow-y-auto px-4 py-3 text-[14px]"
    aria-live="polite"
    onscroll={onScroll}
  >
    {#if !room}
      <p class="m-auto text-[13px] text-muted">You aren't in this room.</p>
    {:else if !details}
      <p class="m-auto text-[13px] text-muted">Loading…</p>
    {:else}
      {#if details.messages.length === 0}
        <p class="m-auto text-[13px] text-muted">
          {room.joined ? "Nothing said since you came in." : "Entering…"}
        </p>
      {/if}
      <div class="mt-auto"></div>
      {#each details.messages as m, i (m.id)}
        {@const same = details.messages[i - 1]?.username === m.username}
        <div
          class="grid grid-cols-[3.5rem_minmax(0,1fr)] gap-x-2 rounded px-1 {same ? '' : 'mt-1.5'} {m.username !== own &&
          isMention(m.text)
            ? 'bg-accent-soft'
            : ''}"
        >
          <time class="num pt-0.5 text-[11px] text-muted">{time(m.at)}</time>
          <p class="[overflow-wrap:anywhere]">
            <button class="mr-1 font-medium hover:underline" style="color: {color(m.username)}" onclick={() => mention(m.username)}
              >{m.username}</button
            >{m.text}
          </p>
        </div>
      {/each}
    {/if}
  </div>
  {#if showUsers}
    <ul class="w-44 shrink-0 overflow-y-auto border-l border-line p-1.5 text-[13px]" aria-label="Users">
      {#each users as user (user)}
        <li>
          <a
            class="block truncate rounded px-2 py-1 hover:bg-surface-2"
            style="color: {color(user)}"
            href="#/browse/{encodeURIComponent(user)}"
            title="Browse {user}">{user}</a
          >
        </li>
      {/each}
    </ul>
  {/if}
</div>

<form class="flex gap-2 border-t border-line p-2.5" onsubmit={send}>
  <input
    bind:this={input}
    class="input h-10"
    placeholder={room?.joined ? `Say something in ${name}` : "Entering…"}
    aria-label="Say something in {name}"
    autocomplete="off"
    enterkeyhint="send"
    disabled={!room?.joined}
    bind:value={text}
  />
  <button class="btn-primary h-10 w-11 shrink-0 px-0" aria-label="Send" disabled={!text.trim() || sending}>
    <Icon name="send" size={17} />
  </button>
</form>

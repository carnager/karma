<script lang="ts">
  import Avatar from "../components/Avatar.svelte";
  import Empty from "../components/Empty.svelte";
  import Icon from "../components/Icon.svelte";
  import PresenceDot from "../components/PresenceDot.svelte";
  import RoomPicker from "../components/RoomPicker.svelte";
  import RoomView from "../components/RoomView.svelte";
  import UserActions from "../components/UserActions.svelte";
  import { ago } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import type { Message } from "../lib/types";

  let { username, room }: { username: string | null; room: string | null } = $props();

  /** A conversation or room is open. */
  const open = $derived(username != null || room != null);
  const rooms = $derived([...karma.rooms.values()].sort((a, b) => a.name.localeCompare(b.name)));
  let picking = $state(false);

  /** What the daemon sends at once. */
  const PAGE = 200;

  let text = $state("");
  let newUser = $state("");
  let sending = $state(false);
  let confirming = $state(false);
  let oldestReached = $state(false);
  let scroller: HTMLElement | undefined = $state();
  let input: HTMLInputElement | undefined = $state();
  let focused = $state(document.hasFocus());

  const list = $derived(
    [...karma.conversations.values()].sort((a, b) => b.last.id - a.last.id),
  );
  const thread = $derived(username ? karma.threads.get(username) : undefined);
  const unread = $derived(username ? (karma.conversations.get(username)?.unread ?? 0) : 0);
  const mayHaveOlder = $derived(!!thread && thread.length >= PAGE && !oldestReached);

  $effect(() => {
    const user = username;
    if (user && !karma.threads.has(user)) void karma.loadThread(user);
  });

  $effect(() => {
    karma.reading = username;
    text = "";
    confirming = false;
    oldestReached = false;
    if (username) input?.focus();
    return () => (karma.reading = null);
  });

  // Only read if someone is looking.
  $effect(() => {
    if (username && unread > 0 && focused) void karma.markRead(username);
  });

  // Stay at the bottom when messages come in.
  const lastId = $derived(thread?.at(-1)?.id);
  $effect(() => {
    void lastId;
    void username;
    if (scroller) scroller.scrollTop = scroller.scrollHeight;
  });

  async function older() {
    if (!username || !scroller) return;
    const before = thread?.length ?? 0;
    const fromBottom = scroller.scrollHeight - scroller.scrollTop;
    await karma.loadThread(username, true);
    oldestReached = (karma.threads.get(username)?.length ?? 0) - before < PAGE;
    // Keep what was on screen in place.
    requestAnimationFrame(() => {
      if (scroller) scroller.scrollTop = scroller.scrollHeight - fromBottom;
    });
  }

  async function send(event: SubmitEvent) {
    event.preventDefault();
    const user = username;
    const message = text.trim();
    if (!user || !message || sending) return;
    sending = true;
    if (await karma.sendMessage(user, message)) {
      if (username === user) text = "";
    }
    sending = false;
    input?.focus();
  }

  function start(event: SubmitEvent) {
    event.preventDefault();
    const user = newUser.trim();
    if (!user) return;
    newUser = "";
    location.hash = `#/messages/${encodeURIComponent(user)}`;
  }

  async function remove() {
    if (!username) return;
    if (!confirming) {
      confirming = true;
      return;
    }
    await karma.removeConversation(username);
    location.hash = "#/messages";
  }

  function day(m: Message): string {
    return new Date(m.at * 1000).toLocaleDateString(undefined, {
      weekday: "short",
      day: "numeric",
      month: "short",
      year: "numeric",
    });
  }

  function time(m: Message): string {
    return new Date(m.at * 1000).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
  }
</script>

<svelte:window onfocus={() => (focused = true)} onblur={() => (focused = false)} />

<div
  class="mx-auto flex h-[calc(100dvh-8.25rem)] max-w-[1400px] flex-col px-4 py-5 lg:h-[calc(100dvh-2rem)] lg:px-8 lg:py-6"
>
  <h1 class="shrink-0 text-[22px] font-semibold tracking-tight {open ? 'max-md:hidden' : ''}">Chat</h1>

  <div class="mt-4 grid min-h-0 flex-1 gap-3 max-md:mt-0 md:grid-cols-[18rem_minmax(0,1fr)] md:grid-rows-[minmax(0,1fr)]">
    <section
      class="card flex min-h-0 flex-col overflow-hidden {open ? 'max-md:hidden' : 'max-md:mt-4'}"
      aria-label="Conversations"
    >
      <form class="flex gap-2 border-b border-line p-2" onsubmit={start}>
        <input
          class="input"
          placeholder="Message someone…"
          aria-label="Username"
          autocapitalize="off"
          spellcheck="false"
          bind:value={newUser}
        />
        <button class="icon-btn size-8 shrink-0" aria-label="Start conversation" disabled={!newUser.trim()}>
          <Icon name="plus" />
        </button>
      </form>
      <ul class="flex-1 overflow-y-auto p-1.5">
        <li class="flex items-center px-2 pt-1 pb-0.5 text-[12px] font-medium text-muted">
          Rooms
          <button class="icon-btn ml-auto" aria-label="Find rooms" title="Find rooms" onclick={() => (picking = true)}>
            <Icon name="plus" size={14} />
          </button>
        </li>
        {#each rooms as r (r.name)}
          <li>
            <a
              href="#/rooms/{encodeURIComponent(r.name)}"
              class="flex h-8 items-center gap-2 rounded-lg px-2 text-[13px] {r.name === room
                ? 'bg-accent-soft'
                : 'hover:bg-surface-2'} {r.joined ? '' : 'opacity-60'}"
              aria-current={r.name === room ? "page" : undefined}
            >
              <Icon name="hash" size={14} class="text-muted" />
              <span class="truncate {r.unread ? 'font-semibold' : ''}">{r.name}</span>
              {#if r.unread}
                <span
                  class="badge ml-auto h-4 px-1 {r.mentioned ? 'bg-accent text-accent-fg' : 'bg-surface-2 text-muted'}"
                  >{r.unread > 99 ? "99+" : r.unread}</span
                >
              {/if}
            </a>
          </li>
        {/each}
        <li class="px-2 pt-3 pb-0.5 text-[12px] font-medium text-muted">People</li>
        {#each list as c (c.username)}
          <li>
            <a
              href="#/messages/{encodeURIComponent(c.username)}"
              class="flex items-center gap-2.5 rounded-lg px-2 py-2 {c.username === username
                ? 'bg-accent-soft'
                : 'hover:bg-surface-2'}"
              aria-current={c.username === username ? "page" : undefined}
            >
              <span class="relative">
                <Avatar username={c.username} size={34} />
                <PresenceDot username={c.username} />
              </span>
              <span class="min-w-0 flex-1">
                <span class="flex items-baseline gap-2">
                  <span class="truncate text-[13px] {c.unread ? 'font-semibold' : 'font-medium'}">{c.username}</span>
                  <span class="num ml-auto shrink-0 text-[11px] text-muted">{ago(c.last.at, karma.now)}</span>
                </span>
                <span class="flex items-center gap-2">
                  <span class="truncate text-[12px] {c.unread ? 'text-fg' : 'text-muted'}">
                    {c.last.outgoing ? "You: " : ""}{c.last.text}
                  </span>
                  {#if c.unread}<span class="badge ml-auto h-4 bg-accent px-1 text-accent-fg">{c.unread}</span>{/if}
                </span>
              </span>
            </a>
          </li>
        {:else}
          <li class="px-3 py-8 text-center text-[13px] text-muted">No messages yet.</li>
        {/each}
      </ul>
    </section>

    <section class="card flex min-h-0 flex-col overflow-hidden {open ? '' : 'max-md:hidden'}" aria-label="Messages">
      {#if room}
        {#key room}<RoomView name={room} />{/key}
      {:else if username}
        <header class="flex items-center gap-2.5 border-b border-line px-3 py-2.5">
          <a class="icon-btn md:hidden" href="#/messages" aria-label="Back to conversations"><Icon name="back" /></a>
          <Avatar {username} size={30} />
          <h2 class="min-w-0 flex-1 truncate font-medium">{username}</h2>
          <a class="icon-btn" href="#/browse/{encodeURIComponent(username)}" aria-label="Browse" title="Browse">
            <Icon name="browse" size={15} />
          </a>
          <UserActions {username} />
          {#if thread && thread.length > 0}
            <button
              class={confirming ? "btn bg-err-soft text-err" : "btn-ghost"}
              aria-label="Delete conversation"
              onclick={remove}
              onblur={() => (confirming = false)}
            >
              <Icon name="trash" size={15} />{#if confirming}Delete all?{/if}
            </button>
          {/if}
        </header>

        <div bind:this={scroller} class="flex min-h-0 flex-1 flex-col overflow-y-auto px-4 py-3" aria-live="polite">
          {#if !thread}
            <p class="m-auto text-[13px] text-muted">Loading…</p>
          {:else if thread.length === 0}
            <p class="m-auto max-w-sm text-center text-[13px] text-muted">
              No messages with {username} yet. If they're offline, they get yours when they come back.
            </p>
          {:else}
            {#if mayHaveOlder}
              <button class="btn-ghost mx-auto mb-2 shrink-0" onclick={older}>Show older</button>
            {/if}
            <div class="mt-auto"></div>
            {#each thread as m, i (m.id)}
              {@const before = thread[i - 1]}
              {#if !before || day(before) !== day(m)}
                <p class="my-3 text-center text-[11px] text-muted">{day(m)}</p>
              {/if}
              <div
                class="flex max-w-[85%] items-end gap-2 {m.outgoing ? 'flex-row-reverse self-end' : 'self-start'} {before &&
                before.outgoing === m.outgoing
                  ? 'mt-0.5'
                  : 'mt-2'}"
              >
                <p
                  class="rounded-2xl px-3 py-1.5 text-[14px] break-words whitespace-pre-wrap [overflow-wrap:anywhere] {m.outgoing
                    ? 'bg-accent text-accent-fg'
                    : 'bg-surface-2'}"
                >
                  {m.text}
                </p>
                <time class="num shrink-0 pb-1 text-[11px] text-muted">{time(m)}</time>
              </div>
            {/each}
          {/if}
        </div>

        <form class="flex gap-2 border-t border-line p-2.5" onsubmit={send}>
          <input
            bind:this={input}
            class="input h-10"
            placeholder="Message {username}"
            aria-label="Message {username}"
            autocomplete="off"
            enterkeyhint="send"
            bind:value={text}
          />
          <button class="btn-primary h-10 w-11 shrink-0 px-0" aria-label="Send" disabled={!text.trim() || sending}>
            <Icon name="send" size={17} />
          </button>
        </form>
      {:else}
        <div class="m-auto">
          <Empty icon="message" title="Chat">
            Pick a conversation or room, or message someone from their profile or a search result.
          </Empty>
        </div>
      {/if}
    </section>
  </div>
</div>

{#if picking}<RoomPicker onclose={() => (picking = false)} />{/if}

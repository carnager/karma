<script lang="ts">
  // The frame around every view: a sidebar, or bars at the top and bottom on
  // small screens.
  import type { Snippet } from "svelte";
  import { connectionView } from "../lib/connection";
  import { bytes, isActive, plural, speed } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import Avatar from "./Avatar.svelte";
  import Icon, { type IconName } from "./Icon.svelte";
  import Throughput from "./Throughput.svelte";

  let { view, searchId, children }: { view: string; searchId: number | null; children: Snippet } = $props();

  const active = $derived([...karma.downloads.values()].filter((d) => isActive(d.state)).length);
  const connection = $derived(connectionView(karma.status, karma.socket));
  const username = $derived(karma.status?.username ?? "");
  const busy = $derived(karma.history.some((s) => s.down > 0 || s.up > 0));

  const tabs: { id: string; label: string; icon: IconName; href: string }[] = [
    { id: "search", label: "Search", icon: "search", href: "#/search" },
    { id: "wishlist", label: "Wishlist", icon: "star", href: "#/wishlist" },
    { id: "messages", label: "Chat", icon: "message", href: "#/messages" },
    { id: "transfers", label: "Transfers", icon: "transfers", href: "#/transfers" },
    { id: "browse", label: "Browse", icon: "browse", href: "#/browse" },
    { id: "settings", label: "Settings", icon: "settings", href: "#/settings" },
  ];

  /** The tab a view belongs to. */
  const current = $derived(view === "rooms" ? "messages" : view);

  const badges: Record<string, number> = $derived({
    transfers: active,
    messages: karma.unread,
    wishlist: karma.freshWishes,
  });

  const openSearch = $derived(view === "search" ? (searchId ?? karma.searches.at(-1)?.id) : null);
</script>

<svelte:head>
  <title
    >{karma.unread > 0 ? `(${karma.unread}) ` : ""}{karma.downRate > 0
      ? `↓ ${speed(karma.downRate)} · Karma`
      : "Karma"}</title
  >
</svelte:head>

{#snippet dot(className: string)}
  <span class="size-2 shrink-0 rounded-full {connection.dot} {className}"></span>
{/snippet}

<div class="lg:pl-64">
  <aside class="fixed inset-y-0 left-0 z-30 hidden w-64 flex-col border-r border-line bg-side lg:flex">
    <a href="#/search" class="flex items-center gap-2.5 px-5 pt-5 pb-4 text-[16px] font-semibold tracking-tight">
      <img src="/favicon.svg" alt="" class="size-7" />
      Karma
    </a>

    <nav class="flex flex-col gap-0.5 px-3" aria-label="Main">
      {#each tabs as tab (tab.id)}
        <a
          href={tab.href}
          class="flex h-9 items-center gap-3 rounded-lg px-2.5 text-[14px] font-medium transition-colors
            {current === tab.id ? 'bg-fg/8 text-fg' : 'text-muted hover:bg-fg/5 hover:text-fg'}"
          aria-current={current === tab.id ? "page" : undefined}
        >
          <Icon name={tab.icon} size={17} class={current === tab.id ? "text-accent" : ""} />
          {tab.label}
          {#if badges[tab.id]}
            <span class="badge ml-auto bg-accent text-accent-fg">{badges[tab.id]}</span>
          {/if}
        </a>
      {/each}
    </nav>

    {#if karma.searches.length > 0}
      <h2 class="px-5.5 pt-6 pb-1.5 text-[12px] font-medium text-muted">Searches</h2>
      <ul class="min-h-0 flex-1 overflow-y-auto px-3 pb-3">
        {#each [...karma.searches].reverse() as search (search.id)}
          {@const open = search.id === openSearch}
          <li
            class="group flex h-8 items-center rounded-lg text-[13px] transition-colors
              {open ? 'bg-accent-soft text-fg' : 'text-muted hover:bg-fg/5 hover:text-fg'}"
          >
            <a
              href="#/search/{search.id}"
              class="flex h-full min-w-0 flex-1 items-center gap-2 rounded-lg pl-2.5"
              aria-current={open ? "page" : undefined}
              title={search.query}
            >
              <span class="truncate">{search.query}</span>
              <span class="num ml-auto pr-2.5 text-[12px] text-muted group-focus-within:hidden group-hover:hidden">
                {search.files.toLocaleString()}
              </span>
            </a>
            <button
              class="mr-1.5 hidden rounded p-1 text-muted group-focus-within:block group-hover:block hover:text-fg"
              aria-label="Remove search {search.query}"
              onclick={() => karma.removeSearch(search.id)}
            >
              <Icon name="x" size={13} />
            </button>
          </li>
        {/each}
      </ul>
    {/if}

    <div class="mt-auto border-t border-line p-3">
      <a href="#/transfers" class="block overflow-hidden rounded-lg hover:bg-fg/5" aria-label="Transfer speeds">
        <div class="num grid grid-cols-2 gap-2 px-2.5 pt-2 pb-1 text-[12px]">
          <span class="flex items-center gap-1.5">
            <Icon name="down" size={13} class="text-down" />{speed(karma.downRate)}
          </span>
          <span class="flex items-center gap-1.5">
            <Icon name="up" size={13} class="text-up" />{speed(karma.upRate)}
          </span>
        </div>
        {#if busy}
          <div class="grid h-8 grid-cols-2 gap-2 px-2.5 pb-1.5">
            <Throughput of="down" plain />
            <Throughput of="up" plain />
          </div>
        {/if}
      </a>
      <div class="mt-2 flex items-center gap-2.5 px-2.5 py-1" title={connection.detail}>
        {#if username}<Avatar {username} size={30} />{/if}
        <div class="min-w-0 flex-1 leading-tight">
          <p class="truncate text-[13px] font-medium">{username || "Karma"}</p>
          <p class="mt-0.5 flex items-center gap-1.5 text-[12px] text-muted">
            {@render dot("size-1.5!")}<span class="truncate">{connection.text}</span>
          </p>
        </div>
        {#if connection.action}
          <button class="btn-outline h-7 px-2" onclick={() => karma.setOnline(!connection.online)}>{connection.action}</button>
        {/if}
      </div>
      {#if karma.status?.connection.state === "connected" && karma.settings?.sharing_active && karma.shares}
        <p class="num px-2.5 pt-1 text-[12px] text-muted">
          {#if karma.shares.scanning}
            Scanning shares… {karma.shares.scanned_files.toLocaleString()}
          {:else}
            Sharing {plural(karma.shares.files, "file")} · {bytes(karma.shares.size)}
          {/if}
        </p>
      {/if}
    </div>
  </aside>

  <header class="flex h-13 items-center gap-2 border-b border-line bg-side px-4 lg:hidden">
    <a href="#/search" class="flex items-center gap-2 font-semibold tracking-tight">
      <img src="/favicon.svg" alt="" class="size-6" />Karma
    </a>
    <span class="ml-auto flex min-w-0 items-center gap-2 text-[13px] text-muted" title={connection.detail}>
      {@render dot("")}
      <span class="truncate">{connection.text === "Online" ? username : connection.text}</span>
    </span>
    {#if connection.action}
      <button class="btn-outline h-7 px-2" onclick={() => karma.setOnline(!connection.online)}>{connection.action}</button>
    {/if}
  </header>

  <main class="min-w-0 pb-20 lg:pb-8">{@render children()}</main>

  <nav
    class="fixed inset-x-0 bottom-0 z-30 flex border-t border-line bg-side pb-[env(safe-area-inset-bottom)] lg:hidden"
    aria-label="Main"
  >
    {#each tabs as tab (tab.id)}
      <a
        href={tab.href}
        class="relative flex h-14 flex-1 flex-col items-center justify-center gap-1 text-[10px] font-medium
          {current === tab.id ? 'text-accent' : 'text-muted'}"
        aria-current={current === tab.id ? "page" : undefined}
      >
        <Icon name={tab.icon} size={20} />
        {tab.label}
        {#if badges[tab.id]}
          <span class="badge absolute top-1 left-1/2 ml-1.5 h-4 bg-accent px-1 text-accent-fg">{badges[tab.id]}</span>
        {/if}
      </a>
    {/each}
  </nav>
</div>

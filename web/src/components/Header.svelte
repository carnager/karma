<script lang="ts">
  import { isActive } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import Icon, { type IconName } from "./Icon.svelte";

  let { view }: { view: string } = $props();

  const active = $derived([...karma.downloads.values()].filter((d) => isActive(d.state)).length);

  const tabs: { id: string; label: string; icon: IconName; href: string }[] = [
    { id: "search", label: "Search", icon: "search", href: "#/search" },
    { id: "transfers", label: "Transfers", icon: "transfers", href: "#/transfers" },
    { id: "browse", label: "Browse", icon: "browse", href: "#/browse" },
  ];

  const connection = $derived(karma.status?.connection);
  const indicator = $derived.by(() => {
    if (karma.socket !== "open") return { dot: "bg-muted", text: "Daemon unreachable" };
    switch (connection?.state) {
      case "connected":
        return { dot: "bg-ok", text: karma.status?.username ?? "Connected" };
      case "connecting":
        return { dot: "bg-warn animate-pulse", text: "Connecting…" };
      case "logged_in_elsewhere":
        return { dot: "bg-err", text: "Logged in elsewhere" };
      case "disconnected":
        return { dot: "bg-err", text: "Disconnected" };
      default:
        return { dot: "bg-muted", text: "…" };
    }
  });
  const detail = $derived(connection?.state === "disconnected" ? connection.reason : undefined);
  const canReconnect = $derived(
    karma.socket === "open" &&
      (connection?.state === "disconnected" || connection?.state === "logged_in_elsewhere"),
  );
</script>

<header class="sticky top-0 z-20 border-b border-line bg-bg/85 backdrop-blur">
  <div class="mx-auto flex h-13 max-w-6xl items-center gap-2 px-4">
    <a href="#/search" class="mr-3 flex items-center gap-2 font-semibold tracking-tight">
      <img src="/favicon.svg" alt="" class="size-6" />
      <span class="hidden sm:inline">Karma</span>
    </a>
    <nav class="flex items-center gap-0.5" aria-label="Main">
      {#each tabs as tab (tab.id)}
        <a
          href={tab.href}
          class="btn h-8 px-2.5 {view === tab.id ? 'bg-surface-2 text-fg' : 'text-muted hover:text-fg'}"
          aria-current={view === tab.id ? "page" : undefined}
        >
          <Icon name={tab.icon} size={15} />
          <span class="hidden sm:inline">{tab.label}</span>
          {#if tab.id === "transfers" && active > 0}
            <span class="badge bg-accent text-accent-fg">{active}</span>
          {/if}
        </a>
      {/each}
    </nav>
    <div class="ml-auto flex min-w-0 items-center gap-2">
      <span class="flex min-w-0 items-center gap-2 text-[13px] text-muted" title={detail}>
        <span class="size-2 shrink-0 rounded-full {indicator.dot}"></span>
        <span class="truncate">{indicator.text}</span>
      </span>
      <a
        href="#/settings"
        class="icon-btn {view === 'settings' ? 'bg-surface-2 text-fg' : ''}"
        aria-label="Settings"
        title="Settings"
        aria-current={view === "settings" ? "page" : undefined}
      >
        <Icon name="settings" size={16} />
      </a>
      {#if canReconnect}
        <button class="btn-outline h-7 px-2" onclick={() => karma.reconnect()}>
          <Icon name="plug" size={14} />
          {connection?.state === "logged_in_elsewhere" ? "Take back" : "Reconnect"}
        </button>
      {/if}
    </div>
  </div>
</header>

<script lang="ts">
  // Picks a folder on the daemon's machine, which may not be this one.
  import { onMount } from "svelte";
  import { karma } from "../lib/store.svelte";
  import type { DirListing } from "../lib/types";
  import Icon from "./Icon.svelte";

  let {
    title,
    start,
    confirm = "Choose this folder",
    allowNew = false,
    onpick,
    onclose,
  }: {
    title: string;
    /** Folder to open first; the home directory if missing or unreadable. */
    start?: string;
    confirm?: string;
    /** Whether a typed path that doesn't exist yet may be chosen. */
    allowNew?: boolean;
    onpick: (path: string) => void;
    onclose: () => void;
  } = $props();

  let dialog: HTMLDialogElement | undefined = $state();
  let listing = $state<DirListing | null>(null);
  let path = $state("");
  let error = $state<string | null>(null);
  let loading = $state(false);

  async function open(target?: string) {
    loading = true;
    error = null;
    try {
      listing = await karma.listDirectories(target);
      path = listing.path;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
    }
  }

  function join(dir: string, name: string): string {
    return dir.endsWith("/") ? `${dir}${name}` : `${dir}/${name}`;
  }

  // Each step of the current path, for a clickable breadcrumb.
  const crumbs = $derived.by(() => {
    if (!listing) return [];
    const parts = listing.path.split("/").filter(Boolean);
    return [
      { name: "/", path: "/" },
      ...parts.map((name, i) => ({ name, path: `/${parts.slice(0, i + 1).join("/")}` })),
    ];
  });

  // Choosing is only safe for the folder being shown, unless new folders are allowed.
  const choosable = $derived(path.trim() !== "" && (allowNew || path.trim() === listing?.path));

  onMount(() => {
    dialog?.showModal();
    void open(start).then(() => {
      if (error && start) void open();
    });
  });

  function submitPath(event: SubmitEvent) {
    event.preventDefault();
    void open(path.trim());
  }
</script>

<dialog
  bind:this={dialog}
  class="m-auto w-[min(36rem,calc(100vw-2rem))] rounded-xl border border-line bg-surface p-0 text-fg shadow-2xl backdrop:bg-black/40"
  onclose={onclose}
>
  <div class="flex items-center gap-2 border-b border-line px-4 py-3">
    <h2 class="flex-1 font-semibold">{title}</h2>
    <button class="icon-btn" aria-label="Close" onclick={() => dialog?.close()}>
      <Icon name="x" />
    </button>
  </div>

  <form class="flex gap-1.5 px-4 pt-3" onsubmit={submitPath}>
    <button type="button" class="icon-btn border border-line" aria-label="Home folder" title="Home" onclick={() => open()}>
      <Icon name="home" size={15} />
    </button>
    <button
      type="button"
      class="icon-btn border border-line"
      aria-label="Parent folder"
      title="Up"
      disabled={!listing?.parent}
      onclick={() => open(listing?.parent ?? undefined)}
    >
      <Icon name="up" size={15} />
    </button>
    <!-- svelte-ignore a11y_autofocus -->
    <input class="input font-mono text-[12px]" aria-label="Folder path" spellcheck="false" autofocus bind:value={path} />
  </form>

  {#if listing}
    <nav class="flex flex-wrap items-center gap-0.5 px-4 pt-2 text-[12px] text-muted" aria-label="Path">
      {#each crumbs as crumb, i (crumb.path)}
        {#if i > 1}<span class="opacity-50">/</span>{/if}
        <button class="rounded px-1 hover:bg-surface-2 hover:text-fg" onclick={() => open(crumb.path)}>{crumb.name}</button>
      {/each}
    </nav>
  {/if}

  <div class="mx-4 mt-2 h-72 overflow-y-auto rounded-md border border-line">
    {#if error}
      <p class="p-3 text-[13px] text-err">{error}</p>
    {:else if loading && !listing}
      <p class="p-3 text-[13px] text-muted">Loading…</p>
    {:else if listing && listing.directories.length === 0}
      <p class="p-3 text-[13px] text-muted">No subfolders.</p>
    {:else if listing}
      <ul class="py-1">
        {#each listing.directories as name (name)}
          <li>
            <button
              class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[13px] hover:bg-surface-2"
              onclick={() => listing && open(join(listing.path, name))}
            >
              <Icon name="folder" size={15} class="text-muted" />
              <span class="truncate">{name}</span>
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  </div>

  <div class="flex items-center gap-2 px-4 py-3">
    <p class="truncate-start min-w-0 flex-1 font-mono text-[12px] text-muted" title={path}>{"\u200e" + path + "\u200e"}</p>
    <button class="btn-ghost" onclick={() => dialog?.close()}>Cancel</button>
    <button
      class="btn-primary"
      disabled={!choosable}
      onclick={() => {
        onpick(path.trim());
        dialog?.close();
      }}>{confirm}</button
    >
  </div>
</dialog>

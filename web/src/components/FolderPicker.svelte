<script lang="ts">
  // Picks folders on the daemon's machine, which may not be this one: one
  // folder (`onpick`), or a set of them with checkboxes (`onpickmany`).
  import { onMount, tick as rendered } from "svelte";
  import { karma } from "../lib/store.svelte";
  import type { DirListing } from "../lib/types";
  import Icon from "./Icon.svelte";

  let {
    title,
    start,
    confirm = "Choose this folder",
    allowNew = false,
    selected: initial = [],
    onpick,
    onpickmany,
    onclose,
  }: {
    title: string;
    /** Folder to open first; the home directory if missing or unreadable. */
    start?: string;
    confirm?: string;
    /** Whether a typed path that doesn't exist yet may be chosen. */
    allowNew?: boolean;
    /** With `onpickmany`: the folders ticked to begin with. */
    selected?: string[];
    onpick?: (path: string) => void;
    onpickmany?: (paths: string[]) => void;
    onclose: () => void;
  } = $props();

  const multiple = $derived(onpickmany !== undefined);

  let dialog: HTMLDialogElement | undefined = $state();
  let pathInput: HTMLInputElement | undefined = $state();
  let listing = $state<DirListing | null>(null);
  let path = $state("");
  let error = $state<string | null>(null);
  let loading = $state(false);
  // svelte-ignore state_referenced_locally
  let picked = $state<string[]>([...initial]);

  async function open(target?: string) {
    loading = true;
    error = null;
    try {
      listing = await karma.listDirectories(target);
      path = listing.path;
      // Long paths: show where we are, not where they start.
      await rendered();
      if (pathInput) pathInput.scrollLeft = pathInput.scrollWidth;
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      loading = false;
    }
  }

  function join(dir: string, name: string): string {
    return dir.endsWith("/") ? `${dir}${name}` : `${dir}/${name}`;
  }

  /** Whether `child` is `parent` or somewhere inside it. */
  function within(child: string, parent: string): boolean {
    return child === parent || child.startsWith(parent.endsWith("/") ? parent : `${parent}/`);
  }

  type Tick = "on" | "covered" | "partial" | "off";

  /** How a folder's checkbox looks given the ticked folders. */
  function tick(folder: string): Tick {
    if (picked.includes(folder)) return "on";
    if (picked.some((p) => within(folder, p))) return "covered";
    if (picked.some((p) => within(p, folder))) return "partial";
    return "off";
  }

  function coveredBy(folder: string): string | undefined {
    return picked.find((p) => p !== folder && within(folder, p));
  }

  function toggle(folder: string) {
    if (picked.includes(folder)) {
      picked = picked.filter((p) => p !== folder);
    } else {
      // Ticking a folder takes over the ticked folders inside it.
      picked = [...picked.filter((p) => !within(p, folder)), folder];
    }
  }

  const changed = $derived(
    picked.length !== initial.length || picked.some((p) => !initial.includes(p)),
  );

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

  function finish() {
    if (multiple) onpickmany?.(picked);
    else onpick?.(path.trim());
    dialog?.close();
  }
</script>

{#snippet checkbox(folder: string, label: string)}
  {@const state = tick(folder)}
  {@const parent = state === "covered" ? coveredBy(folder) : undefined}
  <input
    type="checkbox"
    class="size-4 shrink-0 cursor-pointer accent-[var(--accent)] disabled:cursor-default disabled:opacity-60"
    aria-label={label}
    title={parent ? `Shared through ${parent}` : state === "partial" ? "Some folders inside are shared" : undefined}
    checked={state === "on" || state === "covered"}
    indeterminate={state === "partial"}
    disabled={state === "covered"}
    onchange={() => toggle(folder)}
  />
{/snippet}

<dialog
  bind:this={dialog}
  class="m-auto w-[min(36rem,calc(100vw-2rem))] rounded-xl border border-line bg-surface p-0 text-fg shadow-2xl backdrop:bg-black/40"
  {onclose}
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
    <input
      bind:this={pathInput}
      class="input font-mono text-[12px]"
      aria-label="Folder path"
      spellcheck="false"
      autofocus
      bind:value={path}
    />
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
    {:else if listing}
      {#if multiple}
        {@const here = listing.path}
        <label class="flex cursor-pointer items-center gap-2.5 border-b border-line bg-surface-2/50 px-3 py-2 text-[13px]">
          {@render checkbox(here, `Share ${here}`)}
          <span class="font-medium">This whole folder</span>
        </label>
      {/if}
      {#if listing.directories.length === 0}
        <p class="p-3 text-[13px] text-muted">No subfolders.</p>
      {:else}
        <ul class="py-1">
          {#each listing.directories as name (name)}
            {@const folder = join(listing.path, name)}
            <li class="flex items-center gap-2.5 px-3 hover:bg-surface-2">
              {#if multiple}
                {@render checkbox(folder, `Share ${name}`)}
              {/if}
              <button
                class="flex min-w-0 flex-1 items-center gap-2 py-1.5 text-left text-[13px]"
                title="Open {name}"
                onclick={() => open(folder)}
              >
                <Icon name="folder" size={15} class="text-muted" />
                <span class="truncate">{name}</span>
                <Icon name="chevron" size={14} class="ml-auto text-muted opacity-60" />
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    {/if}
  </div>

  <div class="flex items-center gap-2 px-4 py-3">
    {#if multiple}
      <p class="min-w-0 flex-1 text-[13px] text-muted">
        {picked.length === 1 ? "1 folder" : `${picked.length} folders`} selected
      </p>
    {:else}
      <p class="truncate-start min-w-0 flex-1 font-mono text-[12px] text-muted" title={path}>{"‎" + path + "‎"}</p>
    {/if}
    <button class="btn-ghost" onclick={() => dialog?.close()}>Cancel</button>
    <button class="btn-primary" disabled={multiple ? !changed : !choosable} onclick={finish}>{confirm}</button>
  </div>
</dialog>

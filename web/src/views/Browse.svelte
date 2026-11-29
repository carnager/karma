<script lang="ts">
  import Icon from "../components/Icon.svelte";
  import QualityBadge from "../components/QualityBadge.svelte";
  import { basename, bytes, displayPath, duration, folderName, quality } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import type { Folder, Shares, UserInfo } from "../lib/types";

  let { username }: { username: string | null } = $props();

  const LIMIT = 400;

  let name = $state("");
  let shares = $state<Shares | null>(null);
  let info = $state<UserInfo | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let filter = $state("");
  let selected = $state<Folder | null>(null);

  // Load whenever the route names a user.
  $effect(() => {
    const user = username;
    if (!user) return;
    name = user;
    void load(user);
  });

  async function load(user: string) {
    loading = true;
    error = null;
    shares = null;
    info = null;
    selected = null;
    filter = "";
    karma.userInfo(user).then(
      (i) => {
        if (username === user) info = i;
      },
      () => {},
    );
    try {
      const result = await karma.browse(user);
      if (username !== user) return;
      // Folders without files are only structure.
      result.folders = result.folders
        .filter((f) => f.files.length > 0)
        .sort((a, b) => a.path.localeCompare(b.path, undefined, { numeric: true }));
      shares = result;
      selected = result.folders[0] ?? null;
    } catch (e) {
      if (username === user) error = e instanceof Error ? e.message : String(e);
    } finally {
      if (username === user) loading = false;
    }
  }

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const user = name.trim();
    if (!user) return;
    if (user === username) void load(user);
    else location.hash = `#/browse/${encodeURIComponent(user)}`;
  }

  const totals = $derived.by(() => {
    if (!shares) return null;
    let files = 0;
    let size = 0;
    for (const f of shares.folders) {
      files += f.files.length;
      for (const x of f.files) size += x.size;
    }
    return { files, size };
  });

  const matches = $derived.by(() => {
    if (!shares) return [];
    const words = filter.toLowerCase().split(/\s+/).filter(Boolean);
    if (!words.length) return shares.folders;
    return shares.folders.filter((f) => {
      const haystack = `${f.path} ${f.files.map((x) => basename(x.path)).join(" ")}`.toLowerCase();
      return words.every((w) => haystack.includes(w));
    });
  });

  const selectedQuality = $derived(selected ? quality(selected.files) : null);
  const selectedSize = $derived(selected?.files.reduce((a, f) => a + f.size, 0) ?? 0);
  const selectedQueued = $derived(
    selected && username ? selected.files.filter((f) => karma.isQueued(username, f.path)).length : 0,
  );
</script>

<div class="mx-auto max-w-6xl px-4 py-6">
  <form class="flex gap-2" onsubmit={submit}>
    <div class="relative flex-1">
      <Icon name="user" size={16} class="pointer-events-none absolute top-1/2 left-3 -translate-y-1/2 text-muted" />
      <input class="input h-10 pl-9" placeholder="Username" aria-label="Username" bind:value={name} />
    </div>
    <button class="btn-primary h-10" disabled={!name.trim() || loading}>Browse</button>
  </form>

  {#if loading}
    <div class="card mt-4 flex flex-col items-center gap-2 px-6 py-16 text-center text-muted">
      <div class="size-5 animate-spin rounded-full border-2 border-line border-t-accent"></div>
      <p>Asking {username} for their shares…</p>
      <p class="text-[12px]">Large collections can take a minute.</p>
    </div>
  {:else if error}
    <div class="card mt-4 border-err/30 bg-err-soft px-4 py-3 text-[13px] text-err">
      Couldn't browse {username}: {error}
    </div>
  {:else if shares && totals}
    <div class="mt-4 flex flex-wrap items-baseline gap-x-3 gap-y-1">
      <h2 class="text-[17px] font-semibold tracking-tight">{shares.username}</h2>
      <span class="num text-[13px] text-muted">
        {shares.folders.length} folders · {totals.files} files · {bytes(totals.size)}
      </span>
      {#if info}
        <span class="num text-[13px] {info.slot_free ? 'text-ok' : 'text-warn'}">
          {info.slot_free ? "Slot free" : `Queue ${info.queue_length}`} · {info.upload_slots} slots
        </span>
      {/if}
    </div>
    {#if info?.description}
      <p class="mt-1 max-w-3xl text-[13px] whitespace-pre-line text-muted">{info.description}</p>
    {/if}

    <div class="mt-4 grid gap-3 md:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]">
      <section class="card flex max-h-[70vh] min-h-64 flex-col overflow-hidden">
        <div class="border-b border-line p-2">
          <input class="input" placeholder="Filter folders and files" aria-label="Filter folders" bind:value={filter} />
        </div>
        <ul class="flex-1 overflow-y-auto py-1">
          {#each matches.slice(0, LIMIT) as folder (folder.path)}
            <li>
              <button
                class="flex w-full items-center gap-2 px-3 py-1.5 text-left text-[13px] {selected === folder
                  ? 'bg-accent-soft text-fg'
                  : 'hover:bg-surface-2'}"
                onclick={() => (selected = folder)}
              >
                <Icon name="folder" size={14} class="text-muted" />
                <span class="min-w-0 flex-1">
                  <span class="block truncate">{folderName(folder.path)}</span>
                  <span class="block truncate text-[11px] text-muted">{displayPath(folder.path)}</span>
                </span>
                <span class="num shrink-0 text-[11px] text-muted">{folder.files.length}</span>
              </button>
            </li>
          {/each}
          {#if matches.length > LIMIT}
            <li class="px-3 py-2 text-[12px] text-muted">
              {matches.length - LIMIT} more folders; filter to narrow down.
            </li>
          {:else if matches.length === 0}
            <li class="px-3 py-6 text-center text-[13px] text-muted">No folder matches.</li>
          {/if}
        </ul>
      </section>

      <section class="card flex max-h-[70vh] min-h-64 flex-col overflow-hidden">
        {#if selected && username}
          {@const folder = selected}
          {@const user = username}
          <div class="flex items-start gap-3 border-b border-line p-3">
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-2">
                <h3 class="truncate font-medium">{folderName(folder.path)}</h3>
                <QualityBadge quality={selectedQuality} />
              </div>
              <p class="num mt-0.5 truncate text-[12px] text-muted">
                {folder.files.length} files · {bytes(selectedSize)} · {displayPath(folder.path)}
              </p>
            </div>
            <button
              class="btn-primary shrink-0"
              disabled={selectedQueued === folder.files.length}
              onclick={() =>
                karma.download(
                  user,
                  folder.files.map((f) => f.path).filter((p) => !karma.isQueued(user, p)),
                )}
            >
              <Icon name={selectedQueued === folder.files.length ? "check" : "download"} size={14} />
              {selectedQueued === folder.files.length ? "Queued" : "Download folder"}
            </button>
          </div>
          <ul class="flex-1 overflow-y-auto">
            {#each folder.files as file (file.path)}
              {@const queued = karma.isQueued(user, file.path)}
              <li class="flex items-center gap-3 border-b border-line/60 px-3 py-1.5 text-[13px] last:border-0">
                <span class="min-w-0 flex-1 truncate" title={file.path}>{basename(file.path)}</span>
                <span class="num hidden w-24 text-right text-[12px] text-muted sm:block">{quality([file])?.label ?? ""}</span>
                <span class="num w-12 text-right text-[12px] text-muted">{duration(file.duration)}</span>
                <span class="num w-16 text-right text-[12px] text-muted">{bytes(file.size)}</span>
                <button
                  class="icon-btn"
                  aria-label={queued ? "Queued" : `Download ${basename(file.path)}`}
                  disabled={queued}
                  onclick={() => karma.download(user, [file.path])}
                >
                  <Icon name={queued ? "check" : "download"} size={15} />
                </button>
              </li>
            {/each}
          </ul>
        {:else}
          <p class="m-auto text-[13px] text-muted">Pick a folder.</p>
        {/if}
      </section>
    </div>
  {:else}
    <div class="mt-16 flex flex-col items-center text-center text-muted">
      <Icon name="browse" size={28} class="mb-3 opacity-60" />
      <p class="text-[15px] text-fg">Browse someone's shares</p>
      <p class="mt-1 text-[13px]">Enter a username, or click one in your search results.</p>
    </div>
  {/if}
</div>

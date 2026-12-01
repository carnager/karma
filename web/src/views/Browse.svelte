<script lang="ts">
  import Avatar from "../components/Avatar.svelte";
  import Empty from "../components/Empty.svelte";
  import Icon from "../components/Icon.svelte";
  import QualityBadge from "../components/QualityBadge.svelte";
  import { basename, bytes, displayPath, dirname, duration, fold, folderName, isAudio, plural, quality } from "../lib/format";
  import { shareTree, type TreeNode } from "../lib/group";
  import { karma } from "../lib/store.svelte";
  import type { Folder, Shares, UserInfo } from "../lib/types";

  let { username }: { username: string | null } = $props();

  const LIMIT = 400;

  let name = $state("");
  let shares = $state.raw<Shares | null>(null);
  let info = $state<UserInfo | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let filter = $state("");
  let selected = $state.raw<Folder | null>(null);
  let picture = $state<string | null>(null);
  /** Paths of the unfolded folders in the tree. */
  let unfolded = $state.raw<Set<string>>(new Set());
  let shown = $state(LIMIT);

  // Load whenever the route names a user.
  $effect(() => {
    const user = username;
    if (!user) return;
    name = user;
    void load(user);
    // The picture is a blob of ours; let go of it with the user.
    return () => {
      if (picture) URL.revokeObjectURL(picture);
      picture = null;
    };
  });

  async function load(user: string) {
    loading = true;
    error = null;
    shares = null;
    info = null;
    selected = null;
    unfolded = new Set();
    filter = "";
    karma.userInfo(user).then(
      (i) => {
        if (username !== user) return;
        info = i;
        if (i.has_picture) void loadPicture(user);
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
      select(result.folders[0] ?? null);
    } catch (e) {
      if (username === user) error = e instanceof Error ? e.message : String(e);
    } finally {
      if (username === user) loading = false;
    }
  }

  async function loadPicture(user: string) {
    try {
      const blob = await karma.userPicture(user);
      if (username !== user) return;
      if (picture) URL.revokeObjectURL(picture);
      picture = URL.createObjectURL(blob);
    } catch {
      // The initial stays.
    }
  }

  /** Shows a folder's files, and unfolds the tree down to it. */
  function select(folder: Folder | null) {
    selected = folder;
    if (!folder) return;
    const open = new Set(unfolded);
    for (let path = dirname(folder.path); path; path = dirname(path)) open.add(path);
    unfolded = open;
  }

  function toggle(path: string) {
    const open = new Set(unfolded);
    if (!open.delete(path)) open.add(path);
    unfolded = open;
  }

  function pick(node: TreeNode) {
    if (node.folder) selected = node.folder;
    if (node.children.length) toggle(node.path);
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
    const words = fold(filter).split(/\s+/).filter(Boolean);
    if (!words.length) return shares.folders;
    return shares.folders.filter((f) => {
      const haystack = fold(`${f.path} ${f.files.map((x) => basename(x.path)).join(" ")}`);
      return words.every((w) => haystack.includes(w));
    });
  });

  const tree = $derived(shareTree(shares?.folders ?? []));

  // The unfolded part of the tree, row by row.
  const rows = $derived.by(() => {
    const out: { node: TreeNode; depth: number }[] = [];
    const walk = (nodes: TreeNode[], depth: number) => {
      for (const node of nodes) {
        out.push({ node, depth });
        if (unfolded.has(node.path)) walk(node.children, depth + 1);
      }
    };
    walk(tree, 0);
    return out;
  });

  $effect(() => {
    void filter;
    void shares;
    shown = LIMIT;
  });

  // People we have transfers with, most recent first.
  const known = $derived([
    ...new Set(
      [...karma.downloads.values()].sort((a, b) => b.id - a.id).map((d) => d.username),
    ),
    ...new Set([...karma.uploads.values()].sort((a, b) => b.id - a.id).map((u) => u.username)),
  ].filter((u, i, all) => all.indexOf(u) === i).slice(0, 12));

  const selectedQuality = $derived(selected ? quality(selected.files) : null);
  const selectedSize = $derived(selected?.files.reduce((a, f) => a + f.size, 0) ?? 0);
  const selectedQueued = $derived(
    selected && username ? selected.files.filter((f) => karma.isQueued(username, f.path)).length : 0,
  );
</script>

{#snippet moreRows(total: number)}
  {#if total > shown}
    <li class="p-2">
      <button class="btn-ghost w-full" onclick={() => (shown += LIMIT)}>
        Show more <span class="num">({(total - shown).toLocaleString()} left)</span>
      </button>
    </li>
  {/if}
{/snippet}

<div class="mx-auto flex max-w-[1400px] flex-col px-4 py-5 lg:px-8 lg:py-6 {shares ? 'md:h-[calc(100dvh-8.25rem)] md:min-h-120 lg:h-[calc(100dvh-2rem)]' : ''}">
  <form class="relative shrink-0" onsubmit={submit}>
    <Icon name="user" size={18} class="pointer-events-none absolute top-1/2 left-3.5 -translate-y-1/2 text-muted" />
    <input
      class="input h-12 rounded-xl pr-24 pl-11 text-[15px] shadow-sm"
      placeholder="Whose files do you want to see?"
      aria-label="Username"
      autocapitalize="off"
      spellcheck="false"
      bind:value={name}
    />
    <button class="btn-primary absolute top-2 right-2 h-8" disabled={!name.trim() || loading}>Browse</button>
  </form>

  {#if username}
    <div class="mt-5 flex shrink-0 items-start gap-4">
      <Avatar {username} src={picture} size={56} />
      <div class="min-w-0 flex-1">
        <h1 class="truncate text-[22px] font-semibold tracking-tight">{username}</h1>
        <p class="num mt-0.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-[13px] text-muted">
          {#if shares && totals}
            <span>{plural(shares.folders.length, "folder")} · {plural(totals.files, "file")} · {bytes(totals.size)}</span>
          {/if}
          {#if info}
            <span class="inline-flex items-center gap-1.5 {info.slot_free ? 'text-ok' : 'text-warn'}">
              <span class="size-1.5 rounded-full {info.slot_free ? 'bg-ok' : 'bg-warn'}"></span>
              {info.slot_free ? "Slot free" : `${info.queue_length} waiting`}
            </span>
            <span>{plural(info.upload_slots, "upload slot")}</span>
          {/if}
        </p>
        {#if info?.description.trim()}
          <p class="mt-2 max-h-24 max-w-3xl overflow-y-auto text-[13px] break-words whitespace-pre-line text-muted">
            {info.description.trim()}
          </p>
        {/if}
      </div>
      <a class="btn-outline shrink-0" href="#/messages/{encodeURIComponent(username)}">
        <Icon name="message" size={15} /><span class="max-sm:hidden">Message</span>
      </a>
    </div>
  {/if}

  {#if loading}
    <div class="card mt-5 flex flex-col items-center gap-3 px-6 py-16 text-center text-muted">
      <div class="size-6 animate-spin rounded-full border-2 border-line border-t-accent"></div>
      <p>Asking {username} for their shares…</p>
      <p class="text-[12px]">Large collections can take a minute.</p>
    </div>
  {:else if error}
    <div class="card mt-5 border-err/30 bg-err-soft px-4 py-3 text-[13px] text-err" role="alert">
      Couldn't browse {username}: {error}
    </div>
  {:else if shares}
    <div class="mt-5 grid min-h-0 flex-1 gap-3 md:grid-rows-[minmax(0,1fr)] md:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]">
      <section class="card flex max-h-[55vh] min-h-64 flex-col overflow-hidden md:max-h-none" aria-label="Folders">
        <div class="relative border-b border-line p-2">
          <Icon name="filter" size={14} class="pointer-events-none absolute top-1/2 left-4.5 -translate-y-1/2 text-muted" />
          <input class="input pl-8" placeholder="Filter folders and files" aria-label="Filter folders" bind:value={filter} />
        </div>
        <ul class="flex-1 overflow-y-auto p-1.5 text-[13px]">
          {#if filter.trim()}
            {#each matches.slice(0, shown) as folder (folder.path)}
              <li>
                <button
                  class="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left {selected === folder
                    ? 'bg-accent-soft'
                    : 'hover:bg-surface-2'}"
                  aria-current={selected === folder}
                  onclick={() => select(folder)}
                >
                  <Icon name="folder" size={15} class={selected === folder ? "text-accent" : "text-muted"} />
                  <span class="min-w-0 flex-1">
                    <span class="block truncate">{folderName(folder.path)}</span>
                    <span class="block truncate text-[11px] text-muted">{displayPath(folder.path)}</span>
                  </span>
                  <span class="num shrink-0 text-[11px] text-muted">{folder.files.length}</span>
                </button>
              </li>
            {:else}
              <li class="px-3 py-6 text-center text-muted">No folder matches.</li>
            {/each}
            {@render moreRows(matches.length)}
          {:else}
            {#each rows.slice(0, shown) as { node, depth } (node.path)}
              {@const current = node.folder !== null && selected === node.folder}
              {@const inside = node.children.length > 0}
              <li>
                <button
                  class="flex h-8 w-full items-center gap-1.5 rounded-lg pr-2 text-left {current
                    ? 'bg-accent-soft'
                    : 'hover:bg-surface-2'}"
                  style="padding-left: {6 + Math.min(depth, 10) * 16}px"
                  aria-expanded={inside ? unfolded.has(node.path) : undefined}
                  aria-current={current}
                  title={displayPath(node.path)}
                  onclick={() => pick(node)}
                >
                  <Icon
                    name="chevron"
                    size={14}
                    class="text-muted transition-transform {inside ? '' : 'invisible'} {unfolded.has(node.path)
                      ? 'rotate-90'
                      : ''}"
                  />
                  <Icon name="folder" size={15} class={current ? "text-accent" : "text-muted"} />
                  <span class="min-w-0 flex-1 truncate">{node.name}</span>
                  <span class="num shrink-0 text-[11px] text-muted">{node.files.toLocaleString()}</span>
                </button>
              </li>
            {:else}
              <li class="px-3 py-6 text-center text-muted">Nothing shared.</li>
            {/each}
            {@render moreRows(rows.length)}
          {/if}
        </ul>
      </section>

      <section class="card flex min-h-64 flex-col overflow-hidden" aria-label="Files">
        {#if selected && username}
          {@const folder = selected}
          {@const user = username}
          <div class="flex items-start gap-3 border-b border-line p-4">
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-2">
                <h2 class="truncate text-[15px] font-medium">{folderName(folder.path)}</h2>
                <QualityBadge quality={selectedQuality} />
              </div>
              <p class="num mt-0.5 truncate text-[12px] text-muted" title={displayPath(folder.path)}>
                {plural(folder.files.length, "file")} · {bytes(selectedSize)} · {displayPath(folder.path)}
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
              {selectedQueued === folder.files.length ? "Queued" : selectedQueued ? "Rest" : "Download"}
            </button>
          </div>
          <ul class="flex-1 overflow-y-auto p-1.5 text-[13px]">
            {#each folder.files as file (file.path)}
              {@const queued = karma.isQueued(user, file.path)}
              <li class="flex items-center gap-3 rounded-lg px-2.5 py-0.5 hover:bg-surface-2">
                <Icon name={isAudio(file.path) ? "music" : "file"} size={14} class="text-muted" />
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
          <p class="m-auto p-6 text-[13px] text-muted">Pick a folder to see its files.</p>
        {/if}
      </section>
    </div>
  {:else if !username}
    <div class="card mt-5">
      <Empty icon="browse" title="Browse someone's shares">
        Enter a username, or click one in your search results.
      </Empty>
    </div>
    {#if known.length > 0}
      <h2 class="mt-6 mb-2 text-[13px] font-medium text-muted">From your transfers</h2>
      <ul class="grid gap-2 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
        {#each known as user (user)}
          <li>
            <a
              class="card flex items-center gap-3 p-3 transition-colors hover:border-accent/50"
              href="#/browse/{encodeURIComponent(user)}"
            >
              <Avatar username={user} size={34} /><span class="truncate font-medium">{user}</span>
            </a>
          </li>
        {/each}
      </ul>
    {/if}
  {/if}
</div>

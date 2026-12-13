<script lang="ts">
  import Avatar from "../components/Avatar.svelte";
  import Empty from "../components/Empty.svelte";
  import Icon from "../components/Icon.svelte";
  import PresenceDot from "../components/PresenceDot.svelte";
  import QualityBadge from "../components/QualityBadge.svelte";
  import UserActions from "../components/UserActions.svelte";
  import { basename, bytes, displayPath, dirname, duration, fold, folderName, isAudio, plural, quality } from "../lib/format";
  import { shareTree, type TreeNode } from "../lib/group";
  import { karma } from "../lib/store.svelte";
  import type { File, Folder, Shares, User, UserInfo } from "../lib/types";

  let { username }: { username: string | null } = $props();

  const LIMIT = 400;

  let name = $state("");
  let shares = $state.raw<Shares | null>(null);
  let info = $state<UserInfo | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let filter = $state("");
  let selected = $state.raw<Folder | null>(null);
  /** The tree's folder that was picked; its subfolders can be had with it. */
  let node = $state.raw<TreeNode | null>(null);
  let confirming = $state(false);
  let note = $state("");
  let picture = $state<string | null>(null);
  /** Paths of the unfolded folders in the tree. */
  let unfolded = $state.raw<Set<string>>(new Set());
  let shown = $state(LIMIT);
  let filesPane = $state<HTMLElement | null>(null);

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

  function revealFiles() {
    if (typeof window !== "undefined" && window.matchMedia("(max-width: 767px)").matches) {
      filesPane?.scrollIntoView({ behavior: "smooth", block: "start" });
    }
  }

  /** Shows a folder's files, and unfolds the tree down to it. */
  function select(folder: Folder | null, scroll = false) {
    selected = folder;
    node = null;
    confirming = false;
    if (!folder) return;
    const open = new Set(unfolded);
    for (let path = dirname(folder.path); path; path = dirname(path)) open.add(path);
    unfolded = open;
    if (scroll) revealFiles();
  }

  function toggle(path: string) {
    const open = new Set(unfolded);
    if (!open.delete(path)) open.add(path);
    unfolded = open;
  }

  function pick(picked: TreeNode) {
    selected = picked.folder;
    node = picked;
    confirming = false;
    if (picked.children.length) toggle(picked.path);
    else revealFiles();
  }

  /** Files in a folder and everything below it. */
  function below(n: TreeNode): File[] {
    return [...(n.folder?.files ?? []), ...n.children.flatMap(below)];
  }

  const whole = $derived(node && node.children.length > 0 ? below(node) : []);
  const wholeSize = $derived(whole.reduce((a, f) => a + f.size, 0));
  const missing = $derived(username ? whole.filter((f) => !karma.isQueued(username, f.path)) : []);

  /** Many files are asked about first. */
  const MANY = 200;

  function downloadTree() {
    if (!node || !username) return;
    if (missing.length > MANY && !confirming) {
      confirming = true;
      return;
    }
    confirming = false;
    void karma.download(username, missing, node.path);
  }

  function downloadFolder(folder: Folder) {
    if (!username) return;
    const files = folder.files.filter((f) => !karma.isQueued(username, f.path));
    if (files.length === 0) return;
    void karma.download(username, files);
  }

  function downloadNode(n: TreeNode) {
    if (!username) return;
    const files = below(n).filter((f) => !karma.isQueued(username, f.path));
    if (files.length === 0) return;
    if (files.length > MANY) {
      selected = n.folder;
      node = n;
      confirming = true;
      revealFiles();
      return;
    }
    void karma.download(username, files, n.children.length > 0 ? n.path : undefined);
  }

  const person = $derived(username ? karma.users.get(username) : undefined);

  // The note as saved, until it's being changed.
  const savedNote = $derived(person?.note ?? "");
  $effect(() => {
    note = savedNote;
  });

  function saveNote() {
    if (username && note.trim() !== (person?.note ?? "")) void karma.updateUser(username, { note });
  }

  const buddies = $derived([...karma.users.values()].filter((u) => u.buddy).sort(byPresence));
  const blocked = $derived([...karma.users.values()].filter((u) => u.blocked));

  function byPresence(a: User, b: User): number {
    const rank = { online: 0, away: 1, offline: 2 };
    return (
      rank[a.presence ?? "offline"] - rank[b.presence ?? "offline"] || a.username.localeCompare(b.username)
    );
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
  ].filter((u, i, all) => all.indexOf(u) === i && !karma.users.get(u)?.buddy).slice(0, 12));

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
        {#if person}
          <form class="mt-1.5 flex max-w-md items-center gap-1.5" onsubmit={(e) => (e.preventDefault(), saveNote())}>
            <Icon name="note" size={13} class="text-muted" />
            <input
              class="w-full bg-transparent text-[13px] outline-none placeholder:text-muted focus:underline"
              placeholder="Add a note, only for you"
              aria-label="Note about {username}"
              maxlength="2000"
              bind:value={note}
              onblur={saveNote}
            />
          </form>
        {/if}
        {#if info?.description.trim()}
          <p class="mt-2 max-h-24 max-w-3xl overflow-y-auto text-[13px] break-words whitespace-pre-line text-muted">
            {info.description.trim()}
          </p>
        {/if}
      </div>
      <div class="flex shrink-0 items-center gap-1">
        <UserActions {username} />
        <a class="btn-outline" href="#/messages/{encodeURIComponent(username)}">
          <Icon name="message" size={15} /><span class="max-sm:hidden">Message</span>
        </a>
      </div>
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
    <div class="mt-5 grid min-h-0 flex-1 grid-cols-[minmax(0,1fr)] gap-3 md:grid-rows-[minmax(0,1fr)] md:grid-cols-[minmax(0,2fr)_minmax(0,3fr)]">
      <section class="card flex max-h-[55vh] min-h-64 flex-col overflow-hidden md:max-h-none" aria-label="Folders">
        <div class="relative border-b border-line p-2">
          <Icon name="filter" size={14} class="pointer-events-none absolute top-1/2 left-4.5 -translate-y-1/2 text-muted" />
          <input class="input pl-8" placeholder="Filter folders and files" aria-label="Filter folders" bind:value={filter} />
        </div>
        <ul class="flex-1 overflow-y-auto p-1.5 text-[13px]">
          {#if filter.trim()}
            {#each matches.slice(0, shown) as folder (folder.path)}
              {@const allQueued = !!username && folder.files.every((f) => karma.isQueued(username, f.path))}
              <li class="group flex items-center rounded-lg {selected === folder ? 'bg-accent-soft' : 'hover:bg-surface-2'}">
                <button
                  class="flex min-w-0 flex-1 items-center gap-2 px-2 py-1.5 text-left"
                  aria-current={selected === folder}
                  onclick={() => select(folder, true)}
                >
                  <Icon name="folder" size={15} class={selected === folder ? "text-accent" : "text-muted"} />
                  <span class="min-w-0 flex-1">
                    <span class="block truncate">{folderName(folder.path)}</span>
                    <span class="block truncate text-[11px] text-muted">{displayPath(folder.path)}</span>
                  </span>
                  <span class="num shrink-0 text-[11px] text-muted">{folder.files.length}</span>
                </button>
                <button
                  type="button"
                  class="icon-btn mr-1 shrink-0 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 max-md:opacity-100"
                  aria-label={allQueued ? "Queued" : `Download ${folderName(folder.path)}`}
                  title={allQueued ? "Queued" : "Download folder"}
                  disabled={allQueued}
                  onclick={() => downloadFolder(folder)}
                >
                  <Icon name={allQueued ? "check" : "download"} size={14} />
                </button>
              </li>
            {:else}
              <li class="px-3 py-6 text-center text-muted">No folder matches.</li>
            {/each}
            {@render moreRows(matches.length)}
          {:else}
            {#each rows.slice(0, shown) as { node: n, depth } (n.path)}
              {@const current = node ? node.path === n.path : n.folder !== null && selected === n.folder}
              {@const inside = n.children.length > 0}
              {@const leafQueued =
                !inside && !!n.folder && !!username && n.folder.files.every((f) => karma.isQueued(username, f.path))}
              <li class="group flex items-center rounded-lg {current ? 'bg-accent-soft' : 'hover:bg-surface-2'}">
                <button
                  class="flex h-8 min-w-0 flex-1 items-center gap-1.5 pr-1 text-left"
                  style="padding-left: {6 + Math.min(depth, 10) * 16}px"
                  aria-expanded={inside ? unfolded.has(n.path) : undefined}
                  aria-current={current}
                  title={displayPath(n.path)}
                  onclick={() => pick(n)}
                >
                  <Icon
                    name="chevron"
                    size={14}
                    class="text-muted transition-transform {inside ? '' : 'invisible'} {unfolded.has(n.path)
                      ? 'rotate-90'
                      : ''}"
                  />
                  <Icon name="folder" size={15} class={current ? "text-accent" : "text-muted"} />
                  <span class="min-w-0 flex-1 truncate">{n.name}</span>
                  <span class="num shrink-0 text-[11px] text-muted">{n.files.toLocaleString()}</span>
                </button>
                {#if n.files > 0}
                  <button
                    type="button"
                    class="icon-btn mr-1 shrink-0 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 max-md:opacity-100"
                    aria-label={leafQueued ? "Queued" : `Download ${n.name}`}
                    title={leafQueued ? "Queued" : inside ? `Download ${n.name} and subfolders` : `Download ${n.name}`}
                    disabled={leafQueued}
                    onclick={() => downloadNode(n)}
                  >
                    <Icon name={leafQueued ? "check" : "download"} size={14} />
                  </button>
                {/if}
              </li>
            {:else}
              <li class="px-3 py-6 text-center text-muted">Nothing shared.</li>
            {/each}
            {@render moreRows(rows.length)}
          {/if}
        </ul>
      </section>

      <section bind:this={filesPane} class="card flex min-h-64 scroll-mt-4 flex-col overflow-hidden" aria-label="Files">
        {#if node && username && whole.length > 0}
          <div class="flex flex-wrap items-center gap-x-3 gap-y-2 border-b border-line bg-surface-2/40 px-4 py-2.5">
            <Icon name="layers" size={16} class="text-muted" />
            <p class="num min-w-0 flex-1 truncate text-[13px]">
              <span class="font-medium">{node.name}</span>
              <span class="text-muted">
                with everything in it · {plural(whole.length, "file")} · {bytes(wholeSize)}
              </span>
            </p>
            <button
              class={confirming ? "btn-primary shrink-0" : "btn-outline shrink-0"}
              disabled={missing.length === 0}
              onclick={downloadTree}
              onblur={() => (confirming = false)}
            >
              <Icon name={missing.length === 0 ? "check" : "download"} size={14} />
              {missing.length === 0
                ? "Queued"
                : confirming
                  ? `Really ${plural(missing.length, "file")}?`
                  : missing.length < whole.length
                    ? "Rest"
                    : "Download all"}
            </button>
          </div>
        {/if}
        {#if selected && username}
          {@const folder = selected}
          {@const user = username}
          <div class="flex flex-wrap items-start gap-3 border-b border-line p-4">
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
                  folder.files.filter((f) => !karma.isQueued(user, f.path)),
                )}
            >
              <Icon name={selectedQueued === folder.files.length ? "check" : "download"} size={14} />
              {selectedQueued === folder.files.length ? "Queued" : selectedQueued ? "Rest" : "Download"}
            </button>
          </div>
          <ul class="flex-1 overflow-y-auto p-1.5 text-[13px]">
            {#each folder.files as file (file.path)}
              {@const queued = karma.isQueued(user, file.path)}
              <li class="flex items-center gap-2 rounded-lg px-2.5 py-0.5 hover:bg-surface-2 sm:gap-3">
                <Icon name={isAudio(file.path) ? "music" : "file"} size={14} class="text-muted" />
                <span class="min-w-0 flex-1 truncate" title={file.path}>{basename(file.path)}</span>
                <span class="num hidden w-24 shrink-0 text-right text-[12px] text-muted sm:block">{quality([file])?.label ?? ""}</span>
                <span class="num hidden w-12 shrink-0 text-right text-[12px] text-muted sm:block">{duration(file.duration)}</span>
                <span class="num shrink-0 text-right text-[12px] text-muted sm:w-16">{bytes(file.size)}</span>
                <button
                  class="icon-btn shrink-0"
                  aria-label={queued ? "Queued" : `Download ${basename(file.path)}`}
                  disabled={queued}
                  onclick={() => karma.download(user, [file])}
                >
                  <Icon name={queued ? "check" : "download"} size={15} />
                </button>
              </li>
            {/each}
          </ul>
        {:else}
          <p class="m-auto p-6 text-center text-[13px] text-muted">
            {node ? "No files in this folder itself, only in those below." : "Pick a folder to see its files."}
          </p>
        {/if}
      </section>
    </div>
  {:else if !username}
    {#if buddies.length > 0}
      <h2 class="mt-6 mb-2 text-[13px] font-medium text-muted">Buddies</h2>
      <ul class="grid gap-2 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
        {#each buddies as user (user.username)}
          <li>
            <a
              class="card flex items-center gap-3 p-3 transition-colors hover:border-accent/50 {user.presence === 'online' ||
              user.presence === 'away'
                ? ''
                : 'opacity-70'}"
              href="#/browse/{encodeURIComponent(user.username)}"
            >
              <span class="relative">
                <Avatar username={user.username} size={34} /><PresenceDot username={user.username} />
              </span>
              <span class="min-w-0">
                <span class="flex items-center gap-1.5">
                  <span class="truncate font-medium">{user.username}</span>
                  {#if user.preferred}<Icon name="priority" size={12} class="text-accent" />{/if}
                </span>
                <span class="num block truncate text-[12px] text-muted">
                  {user.note || (user.files != null ? plural(user.files, "file") : "")}
                </span>
              </span>
            </a>
          </li>
        {/each}
      </ul>
    {:else}
      <div class="card mt-5">
        <Empty icon="browse" title="Browse someone's shares">
          Enter a username, or click one in your search results. People you add to your buddies show up here.
        </Empty>
      </div>
    {/if}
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
    {#if blocked.length > 0}
      <h2 class="mt-6 mb-2 text-[13px] font-medium text-muted">Blocked</h2>
      <ul class="flex flex-wrap gap-2">
        {#each blocked as user (user.username)}
          <li class="flex h-8 items-center gap-1 rounded-full border border-line bg-surface pr-1 pl-3 text-[13px]">
            {user.username}
            <button
              class="icon-btn size-6"
              aria-label="Unblock {user.username}"
              title="Unblock"
              onclick={() => karma.updateUser(user.username, { blocked: false })}
            >
              <Icon name="x" size={13} />
            </button>
          </li>
        {/each}
      </ul>
    {/if}
  {/if}
</div>

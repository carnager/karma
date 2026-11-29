<script lang="ts">
  import FolderCard from "../components/FolderCard.svelte";
  import Icon from "../components/Icon.svelte";
  import { resultFolders, sortFolders, type Sort } from "../lib/group";
  import { karma } from "../lib/store.svelte";

  let { searchId }: { searchId: number | null } = $props();

  const PAGE = 60;

  let query = $state("");
  let input: HTMLInputElement | undefined = $state();
  let filter = $state("");
  let format = $state<"all" | "lossless" | "lossy">("all");
  let minBitrate = $state(0);
  let minSampleRate = $state(0);
  let minBitDepth = $state(0);
  let freeOnly = $state(false);
  let sort = $state<Sort>("best");
  let shown = $state(PAGE);

  // The selected search, or the newest one.
  const current = $derived(
    karma.searches.find((s) => s.id === searchId) ?? karma.searches.at(-1) ?? null,
  );

  $effect(() => {
    const id = current?.id;
    if (id != null && !karma.results.has(id)) void karma.loadResults(id);
  });

  // New search or filter: start from the top.
  $effect(() => {
    void current?.id;
    void filter;
    void format;
    void minBitrate;
    void minSampleRate;
    void minBitDepth;
    void freeOnly;
    void sort;
    shown = PAGE;
  });

  const folders = $derived(resultFolders(current ? (karma.results.get(current.id) ?? []) : []));

  const filtered = $derived.by(() => {
    const words = filter.toLowerCase().split(/\s+/).filter(Boolean);
    const matching = folders.filter((f) => {
      if (freeOnly && !f.slotFree) return false;
      if (format === "lossless" && !f.quality?.lossless) return false;
      if (format === "lossy" && (!f.quality || f.quality.lossless)) return false;
      // Quality filters belong to one kind of format each, and only show
      // with that format selected. Unknown values don't pass.
      if (format === "lossy" && minBitrate && (f.quality?.bitrate ?? 0) < minBitrate) return false;
      if (format === "lossless") {
        if (minSampleRate && (f.quality?.sampleRate ?? 0) < minSampleRate) return false;
        if (minBitDepth && (f.quality?.bitDepth ?? 0) < minBitDepth) return false;
      }
      if (words.length) {
        const haystack = `${f.username} ${f.path} ${f.files.map((x) => x.path).join(" ")}`.toLowerCase();
        if (!words.every((w) => haystack.includes(w))) return false;
      }
      return true;
    });
    return sortFolders(matching, sort);
  });

  const users = $derived(new Set(filtered.map((f) => f.username)).size);

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const q = query.trim();
    if (!q) return;
    const id = await karma.search(q);
    if (id != null) {
      query = "";
      location.hash = `#/search/${id}`;
    }
  }

  function onKey(event: KeyboardEvent) {
    const target = event.target as HTMLElement;
    const typing = target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable;
    if (event.key === "/" && !typing) {
      event.preventDefault();
      input?.focus();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="mx-auto max-w-6xl px-4 py-6">
  <form class="relative" onsubmit={submit}>
    <Icon name="search" size={18} class="pointer-events-none absolute top-1/2 left-3.5 -translate-y-1/2 text-muted" />
    <input
      bind:this={input}
      bind:value={query}
      class="input h-11 pr-24 pl-10 text-[15px]"
      placeholder="Search the network…"
      aria-label="Search the network"
      enterkeyhint="search"
    />
    <kbd
      class="pointer-events-none absolute top-1/2 right-24 hidden -translate-y-1/2 rounded border border-line px-1.5 font-mono text-[11px] text-muted sm:block"
      >/</kbd
    >
    <button class="btn-primary absolute top-1.5 right-1.5 h-8" disabled={!query.trim()}>Search</button>
  </form>

  {#if karma.searches.length > 0}
    <div class="mt-4 flex gap-1.5 overflow-x-auto pb-1" role="tablist" aria-label="Searches">
      {#each [...karma.searches].reverse() as search (search.id)}
        {@const selected = search.id === current?.id}
        <div
          class="flex shrink-0 items-center rounded-full border text-[13px] {selected
            ? 'border-accent bg-accent-soft text-fg'
            : 'border-line bg-surface text-muted hover:text-fg'}"
        >
          <a href="#/search/{search.id}" class="py-1 pr-1 pl-3" role="tab" aria-selected={selected}>
            {search.query}
            <span class="num ml-1 text-[12px] text-muted">{search.files}</span>
          </a>
          <button
            class="mr-1 rounded-full p-1 text-muted hover:bg-surface-2 hover:text-fg"
            aria-label="Remove search {search.query}"
            onclick={() => karma.removeSearch(search.id)}
          >
            <Icon name="x" size={12} />
          </button>
        </div>
      {/each}
    </div>
  {/if}

  {#if current}
    <div class="mt-4 flex flex-wrap items-center gap-2">
      <div class="relative min-w-48 flex-1">
        <Icon name="filter" size={14} class="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted" />
        <input class="input pl-8" placeholder="Filter results" aria-label="Filter results" bind:value={filter} />
      </div>
      <div class="flex h-8 rounded-md border border-line bg-surface p-0.5 text-[13px]" role="radiogroup" aria-label="Format">
        {#each [["all", "All"], ["lossless", "Lossless"], ["lossy", "Lossy"]] as [value, label] (value)}
          <button
            class="rounded px-2.5 {format === value ? 'bg-surface-2 font-medium text-fg' : 'text-muted hover:text-fg'}"
            role="radio"
            aria-checked={format === value}
            onclick={() => (format = value as typeof format)}>{label}</button
          >
        {/each}
      </div>
      {#if format === "lossy"}
        <select class="input w-auto" aria-label="Minimum bitrate" bind:value={minBitrate}>
          <option value={0}>Any bitrate</option>
          <option value={128}>128+ kbps</option>
          <option value={192}>192+ kbps</option>
          <option value={256}>256+ kbps</option>
          <option value={320}>320 kbps</option>
        </select>
      {:else if format === "lossless"}
        <select class="input w-auto" aria-label="Minimum sample rate" bind:value={minSampleRate}>
          <option value={0}>Any sample rate</option>
          <option value={44100}>44.1+ kHz</option>
          <option value={48000}>48+ kHz</option>
          <option value={88200}>88.2+ kHz</option>
          <option value={96000}>96+ kHz</option>
          <option value={176400}>176.4+ kHz</option>
          <option value={192000}>192 kHz</option>
        </select>
        <select class="input w-auto" aria-label="Minimum bit depth" bind:value={minBitDepth}>
          <option value={0}>Any bit depth</option>
          <option value={16}>16+ bit</option>
          <option value={24}>24 bit</option>
        </select>
      {/if}
      <label class="flex h-8 cursor-pointer items-center gap-2 rounded-md border border-line bg-surface px-2.5 text-[13px]">
        <input type="checkbox" class="accent-[var(--accent)]" bind:checked={freeOnly} />
        Free slot
      </label>
      <select class="input w-auto" aria-label="Sort" bind:value={sort}>
        <option value="best">Best first</option>
        <option value="quality">Best quality</option>
        <option value="speed">Fastest</option>
        <option value="size">Largest</option>
        <option value="name">Name</option>
      </select>
    </div>

    <p class="mt-4 mb-2 text-[12px] text-muted">
      <span class="num">{filtered.length}</span> folders from <span class="num">{users}</span> users
      {#if filtered.length !== folders.length}<span>· {folders.length - filtered.length} hidden by filters</span>{/if}
    </p>

    {#if folders.length === 0}
      <div class="card flex flex-col items-center gap-2 px-6 py-16 text-center text-muted">
        <div class="size-5 animate-spin rounded-full border-2 border-line border-t-accent"></div>
        <p>Waiting for answers to “{current.query}”…</p>
      </div>
    {:else}
      <div class="flex flex-col gap-2">
        {#each filtered.slice(0, shown) as folder (folder.key)}
          <FolderCard {folder} />
        {/each}
      </div>
      {#if filtered.length > shown}
        <div class="mt-3 flex justify-center">
          <button class="btn-outline" onclick={() => (shown += PAGE)}>
            Show more <span class="num text-muted">({filtered.length - shown} left)</span>
          </button>
        </div>
      {/if}
    {/if}
  {:else}
    <div class="mt-16 flex flex-col items-center text-center text-muted">
      <Icon name="search" size={28} class="mb-3 opacity-60" />
      <p class="text-[15px] text-fg">Search the Soulseek network</p>
      <p class="mt-1 text-[13px]">Results are grouped by folder, best sources first. Press <kbd class="rounded border border-line px-1 font-mono text-[11px]">/</kbd> to type.</p>
    </div>
  {/if}
</div>

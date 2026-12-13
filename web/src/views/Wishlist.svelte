<script lang="ts">
  import { untrack } from "svelte";
  import Empty from "../components/Empty.svelte";
  import FolderCard from "../components/FolderCard.svelte";
  import Icon from "../components/Icon.svelte";
  import { ago, fold, plural, sampleRateLabel } from "../lib/format";
  import { releases, resultFolders, sortFolders, type ResultFolder, type Sort } from "../lib/group";
  import { karma } from "../lib/store.svelte";
  import type { Wish } from "../lib/types";

  let { wishId }: { wishId: number | null } = $props();

  const PAGE = 60;

  type WishTab = "all" | "new" | "found" | "waiting" | "paused";
  type WishSort = "newest" | "results" | "name" | "searched" | "oldest";

  const WISH_SORT_KEY = "karma.wishlist.sort";
  const RESULT_SORT_KEY = "karma.wishlist.resultSort";
  const WISH_SORTS: readonly WishSort[] = ["newest", "results", "name", "searched", "oldest"];
  const RESULT_SORTS: readonly Sort[] = ["best", "quality", "speed", "size", "name"];

  function loadChoice<T extends string>(key: string, valid: readonly T[], fallback: T): T {
    try {
      const saved = localStorage.getItem(key);
      return saved && (valid as readonly string[]).includes(saved) ? (saved as T) : fallback;
    } catch {
      return fallback;
    }
  }

  function saveChoice(key: string, value: string): void {
    try {
      localStorage.setItem(key, value);
    } catch {
      // Private mode: the choice lasts until the page closes.
    }
  }

  let query = $state("");
  let lossless = $state(false);
  let paused = $state(false);
  let adding = $state(false);

  // Sidebar wishlist filters & stable sort (never re-sorts on click).
  let wishFilter = $state("");
  let wishTab = $state<WishTab>("all");
  let wishSort = $state<WishSort>(loadChoice(WISH_SORT_KEY, WISH_SORTS, "newest"));
  /** Wishes opened while viewing the "New" tab stay listed so they don't vanish under the cursor. */
  let seenInNewTab = $state.raw<Set<number>>(new Set());

  // Selected wish result filters.
  let resultFilter = $state("");
  let format = $state<"all" | "lossless" | "lossy">("all");
  let minBitrate = $state(0);
  let sampleRate = $state(0);
  let bitDepth = $state(0);
  let freeOnly = $state(false);
  let newOnly = $state(false);
  let sort = $state<Sort>(loadChoice(RESULT_SORT_KEY, RESULT_SORTS, "best"));
  let merge = $state(true);
  let shown = $state(PAGE);

  $effect(() => saveChoice(WISH_SORT_KEY, wishSort));
  $effect(() => saveChoice(RESULT_SORT_KEY, sort));

  /** Users whose results were new when this wish was opened. */
  let fresh = $state.raw<Set<string>>(new Set());

  const allWishes = $derived([...karma.wishes.values()]);
  const wishCounts = $derived({
    all: allWishes.length,
    new: allWishes.filter((w) => w.fresh > 0).length,
    found: allWishes.filter((w) => w.users > 0).length,
    waiting: allWishes.filter((w) => w.users === 0 && !w.paused).length,
    paused: allWishes.filter((w) => w.paused).length,
  });

  const wishWords = $derived(fold(wishFilter).split(/\s+/).filter(Boolean));

  const visibleWishes = $derived.by(() => {
    const filtered = allWishes.filter((w) => {
      switch (wishTab) {
        case "new":
          if (w.fresh === 0 && !seenInNewTab.has(w.id)) return false;
          break;
        case "found":
          if (w.users === 0) return false;
          break;
        case "waiting":
          if (w.users > 0 || w.paused) return false;
          break;
        case "paused":
          if (!w.paused) return false;
          break;
      }
      if (wishWords.length) {
        const hay = fold(w.query);
        if (!wishWords.every((word) => hay.includes(word))) return false;
      }
      return true;
    });
    const by: Record<WishSort, (a: Wish, b: Wish) => number> = {
      newest: (a, b) => b.id - a.id,
      oldest: (a, b) => a.id - b.id,
      results: (a, b) => b.users - a.users || b.id - a.id,
      name: (a, b) => a.query.localeCompare(b.query, undefined, { numeric: true, sensitivity: "base" }),
      searched: (a, b) => (b.searched_at ?? 0) - (a.searched_at ?? 0) || b.id - a.id,
    };
    return filtered.sort(by[wishSort]);
  });

  const wish = $derived(wishId != null ? (karma.wishes.get(wishId) ?? null) : null);
  const results = $derived(wishId != null ? karma.wishResults.get(wishId) : undefined);

  $effect(() => {
    void wishTab;
    seenInNewTab = new Set();
  });

  $effect(() => {
    const id = wishId;
    fresh = new Set();
    resultFilter = "";
    format = "all";
    minBitrate = 0;
    sampleRate = 0;
    bitDepth = 0;
    newOnly = false;
    shown = PAGE;
    if (id == null) return;
    untrack(() => {
      if (wishTab === "new" && (karma.wishes.get(id)?.fresh ?? 0) > 0) {
        seenInNewTab = new Set([...seenInNewTab, id]);
      }
    });
    // What's cached may claim that things are new.
    karma.wishResults.delete(id);
    void karma.loadWish(id);
  });

  // Looking at results makes them old news, but they stay marked until we
  // look at something else.
  $effect(() => {
    const id = wishId;
    const news = results?.filter((r) => r.fresh).map((r) => r.result.username) ?? [];
    if (id == null || news.length === 0) return;
    untrack(() => {
      if (wishTab === "new" && !seenInNewTab.has(id)) {
        seenInNewTab = new Set([...seenInNewTab, id]);
      }
      fresh = new Set([...fresh, ...news]);
      void karma.wishSeen(id);
    });
  });

  $effect(() => {
    void resultFilter;
    void format;
    void minBitrate;
    void sampleRate;
    void bitDepth;
    void freeOnly;
    void newOnly;
    void sort;
    void merge;
    shown = PAGE;
  });

  const allFolders = $derived(resultFolders(results?.map((r) => r.result) ?? []));
  const resultWords = $derived(fold(resultFilter).split(/\s+/).filter(Boolean));
  const losslessMode = $derived(format === "lossless" || !!wish?.lossless);

  type Except = "sampleRate" | "bitDepth" | null;

  function passes(f: ResultFolder, words: string[], except: Except = null): boolean {
    if (newOnly && !fresh.has(f.username)) return false;
    if (freeOnly && !f.slotFree) return false;
    if (!wish?.lossless) {
      if (format === "lossless" && !f.quality?.lossless) return false;
      if (format === "lossy" && (!f.quality || f.quality.lossless)) return false;
      if (format === "lossy" && minBitrate && (f.quality?.bitrate ?? 0) < minBitrate) return false;
    }
    if (losslessMode) {
      if (except !== "sampleRate" && sampleRate && f.quality?.sampleRate !== sampleRate) return false;
      if (except !== "bitDepth" && bitDepth && f.quality?.bitDepth !== bitDepth) return false;
    }
    if (words.length) {
      const haystack = fold(`${f.username} ${f.files.map((x) => x.path).join(" ")}`);
      if (!words.every((w) => haystack.includes(w))) return false;
    }
    return true;
  }

  const filteredFolders = $derived(sortFolders(allFolders.filter((f) => passes(f, resultWords)), sort));

  const found = $derived.by(() => {
    const all = releases(filteredFolders, merge);
    if (sort !== "best" || fresh.size === 0) return all;
    const isNew = (r: (typeof all)[number]) => r.sources.some((s) => fresh.has(s.username));
    return [...all.filter(isNew), ...all.filter((r) => !isNew(r))];
  });

  function options(key: "sampleRate" | "bitDepth", chosen: number): [number, number][] {
    const counts = new Map<number, number>();
    for (const f of allFolders) {
      const value = f.quality?.[key];
      if (value == null || !passes(f, resultWords, key)) continue;
      counts.set(value, (counts.get(value) ?? 0) + 1);
    }
    if (chosen && !counts.has(chosen)) counts.set(chosen, 0);
    return [...counts.entries()].sort((a, b) => a[0] - b[0]);
  }

  const sampleRates = $derived(losslessMode ? options("sampleRate", sampleRate) : []);
  const bitDepths = $derived(losslessMode ? options("bitDepth", bitDepth) : []);
  const resultUsers = $derived(new Set(filteredFolders.map((f) => f.username)).size);

  const hasResultFilters = $derived(
    resultFilter.trim() !== "" ||
      format !== "all" ||
      minBitrate !== 0 ||
      sampleRate !== 0 ||
      bitDepth !== 0 ||
      freeOnly ||
      newOnly,
  );

  function clearResultFilters() {
    resultFilter = "";
    format = "all";
    minBitrate = 0;
    sampleRate = 0;
    bitDepth = 0;
    freeOnly = false;
    newOnly = false;
  }

  async function add(event: SubmitEvent) {
    event.preventDefault();
    const q = query.trim();
    if (!q || adding) return;
    adding = true;
    const id = await karma.addWish(q, lossless, paused);
    adding = false;
    if (id == null) return;
    query = "";
    wishTab = "all";
    wishFilter = "";
    location.hash = `#/wishlist/${id}`;
  }

  async function togglePaused(w: Wish) {
    await karma.updateWish(w.id, { paused: !w.paused });
  }

  async function remove(w: Wish) {
    let nextId: number | null = null;
    if (w.id === wishId) {
      const idx = visibleWishes.findIndex((item) => item.id === w.id);
      if (idx >= 0) {
        nextId = (visibleWishes[idx + 1] ?? visibleWishes[idx - 1])?.id ?? null;
      }
    }
    await karma.removeWish(w.id);
    if (w.id === wishId) {
      location.hash = nextId != null ? `#/wishlist/${nextId}` : "#/wishlist";
    }
  }

  async function searchNow(w: Wish) {
    const id = await karma.search(w.query);
    if (id != null) location.hash = `#/search/${id}`;
  }

  function searched(w: Wish): string {
    if (w.paused) {
      if (w.searched_at == null) return "paused";
      return `paused · searched ${ago(w.searched_at, karma.now)}`;
    }
    if (w.searched_at == null) return "not searched yet";
    return `searched ${ago(w.searched_at, karma.now)}`;
  }

  function moveRow(from: Element | null, by: 1 | -1): boolean {
    const rows = [...document.querySelectorAll<HTMLElement>("[data-row]")];
    const at = rows.findIndex((r) => r === from);
    const next = at < 0 ? (by > 0 ? rows[0] : undefined) : rows[at + by];
    next?.focus();
    return next !== undefined;
  }

  function onKey(event: KeyboardEvent) {
    if (event.ctrlKey || event.metaKey || event.altKey) return;
    const target = event.target as HTMLElement;
    const typing = ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName) || target.isContentEditable;
    if (typing) {
      if (event.key === "Escape") target.blur();
      return;
    }
    const row = target.matches("[data-row]") ? target : null;
    switch (event.key) {
      case "j":
        moveRow(row, 1);
        break;
      case "k":
        moveRow(row, -1);
        break;
      case "ArrowDown":
        if (row && moveRow(row, 1)) event.preventDefault();
        break;
      case "ArrowUp":
        if (row && moveRow(row, -1)) event.preventDefault();
        break;
      case "d":
        row?.closest("article")?.querySelector<HTMLElement>("[data-download]")?.click();
        break;
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="mx-auto max-w-[1400px] px-4 py-5 lg:px-8 lg:py-6">
  <div class={wish ? "max-md:hidden" : ""}>
    <div class="flex flex-wrap items-baseline gap-x-3 gap-y-1">
      <h1 class="text-[22px] font-semibold tracking-tight">Wishlist</h1>
      {#if allWishes.length > 0}
        <p class="num text-[13px] text-muted">
          {plural(allWishes.length, "wish", "wishes")} · {wishCounts.found} with results{#if wishCounts.paused > 0}
            · {wishCounts.paused} paused{/if}{#if wishCounts.new > 0}
            · <span class="font-medium text-accent">{wishCounts.new} new</span>
          {/if}
        </p>
      {/if}
    </div>
    <p class="mt-1 max-w-2xl text-[13px] text-muted">
      Searches Karma keeps repeating for you, one at a time every few minutes, even while this page is closed.
    </p>
    <form class="mt-4 flex flex-wrap gap-2" onsubmit={add}>
      <div class="relative min-w-56 flex-1">
        <Icon name="star" size={18} class="pointer-events-none absolute top-1/2 left-3.5 -translate-y-1/2 text-muted" />
        <input
          class="input h-12 rounded-xl pr-24 pl-11 text-[15px] shadow-sm"
          placeholder="What can't you find?"
          aria-label="Add to the wishlist"
          bind:value={query}
        />
        <button class="btn-primary absolute top-2 right-2 h-8" disabled={!query.trim() || adding}>Add</button>
      </div>
      <button
        type="button"
        class="btn h-12 rounded-xl border px-4 {lossless
          ? 'border-accent/50 bg-accent-soft text-fg'
          : 'border-line bg-surface text-muted hover:text-fg'}"
        aria-pressed={lossless}
        onclick={() => (lossless = !lossless)}
      >
        <Icon name="check" size={14} class={lossless ? "text-accent" : ""} />Lossless only
      </button>
      <button
        type="button"
        class="btn h-12 rounded-xl border px-4 {paused
          ? 'border-accent/50 bg-accent-soft text-fg'
          : 'border-line bg-surface text-muted hover:text-fg'}"
        aria-pressed={paused}
        title="Save as a bookmark without background searching"
        onclick={() => (paused = !paused)}
      >
        <Icon name="pause" size={14} class={paused ? "text-accent" : ""} />Paused
      </button>
    </form>
  </div>

  {#if allWishes.length === 0}
    <div class="card mt-5">
      <Empty icon="star" title="Nothing on your wishlist">
        Add what you're looking for here, or with “Add to wishlist” on a search.
      </Empty>
    </div>
  {:else}
    <div class="mt-5 grid items-start gap-4 max-md:mt-0 md:grid-cols-[22rem_minmax(0,1fr)]">
      <aside
        class="card flex flex-col overflow-hidden md:sticky md:top-5 md:max-h-[calc(100vh-2.5rem)] {wish
          ? 'max-md:hidden'
          : 'max-md:mt-5'}"
        aria-label="Wishlist items"
      >
        <div class="flex flex-col gap-2 border-b border-line p-2.5">
          <div class="flex gap-1.5">
            <div class="relative min-w-0 flex-1">
              <Icon
                name="filter"
                size={14}
                class="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted"
              />
              <input
                class="input pr-7 pl-8"
                placeholder="Filter wishes"
                aria-label="Filter wishes"
                bind:value={wishFilter}
              />
              {#if wishFilter}
                <button
                  type="button"
                  class="icon-btn absolute top-1/2 right-0.5 size-6 -translate-y-1/2"
                  aria-label="Clear wish filter"
                  onclick={() => (wishFilter = "")}
                >
                  <Icon name="x" size={12} />
                </button>
              {/if}
            </div>
            <select class="input w-auto shrink-0" aria-label="Sort wishes" bind:value={wishSort}>
              <option value="newest">Newest</option>
              <option value="results">Most results</option>
              <option value="name">Name</option>
              <option value="searched">Last searched</option>
              <option value="oldest">Oldest</option>
            </select>
          </div>
          <div class="flex flex-nowrap items-center gap-0.5 overflow-x-auto" role="radiogroup" aria-label="Show wishes">
            {#each [
              ["all", "All", wishCounts.all],
              ["new", "New", wishCounts.new],
              ["found", "Found", wishCounts.found],
              ["waiting", "Waiting", wishCounts.waiting],
              ["paused", "Paused", wishCounts.paused],
            ] as const as [value, label, count] (value)}
              <button
                type="button"
                role="radio"
                aria-checked={wishTab === value}
                class="inline-flex h-6 shrink-0 items-center gap-1 rounded-md px-1.5 text-[11.5px] whitespace-nowrap transition-colors {wishTab === value
                  ? 'bg-surface-2 font-medium text-fg'
                  : 'text-muted hover:bg-surface-2/60 hover:text-fg'}"
                onclick={() => (wishTab = value)}
              >
                {label}
                <span
                  class="num text-[11px] {value === 'new' && count > 0
                    ? 'font-semibold text-accent'
                    : 'text-muted'}"
                >
                  {count}
                </span>
              </button>
            {/each}
          </div>
        </div>

        {#if visibleWishes.length === 0}
          <div class="px-3 py-8 text-center text-[13px] text-muted">
            <p>No matching wishes.</p>
            <button
              type="button"
              class="btn-ghost mt-2 h-7 text-[12px]"
              onclick={() => {
                wishFilter = "";
                wishTab = "all";
              }}
            >
              Show all
            </button>
          </div>
        {:else}
          <ul class="overflow-y-auto p-1.5">
            {#each visibleWishes as w (w.id)}
              <li
                class="group flex items-center rounded-lg {w.id === wishId ? 'bg-accent-soft' : 'hover:bg-surface-2'}"
              >
                <a
                  href="#/wishlist/{w.id}"
                  class="min-w-0 flex-1 px-2.5 py-2"
                  aria-current={w.id === wishId ? "page" : undefined}
                >
                  <span class="flex items-center gap-2">
                    {#if w.paused}<Icon name="pause" size={12} class="text-muted" />{/if}
                    <span class="truncate text-[13px] font-medium {w.paused ? 'text-muted' : ''}" title={w.query}>{w.query}</span>
                    {#if w.fresh}<span class="badge h-4 bg-accent px-1 text-accent-fg">{w.fresh} new</span>{/if}
                  </span>
                  <span class="num block truncate text-[12px] text-muted">
                    {w.users ? plural(w.users, "user") : "nothing yet"}{w.lossless ? " · lossless" : ""} · {w.paused ? "paused" : searched(w)}
                  </span>
                </a>
                <button
                  type="button"
                  class="icon-btn opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 max-md:opacity-100"
                  aria-label="{w.paused ? 'Resume' : 'Pause'} {w.query}"
                  title={w.paused ? "Resume background searching" : "Pause background searching"}
                  onclick={() => togglePaused(w)}
                >
                  <Icon name={w.paused ? "play" : "pause"} size={14} />
                </button>
                <button
                  type="button"
                  class="icon-btn mr-1 opacity-0 group-focus-within:opacity-100 group-hover:opacity-100 max-md:opacity-100"
                  aria-label="Remove {w.query}"
                  title="Remove"
                  onclick={() => remove(w)}
                >
                  <Icon name="x" size={14} />
                </button>
              </li>
            {/each}
          </ul>
        {/if}
      </aside>

      <section class="min-w-0 {wish ? '' : 'max-md:hidden'}" aria-label="Results">
        {#if wish}
          <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
            <a class="icon-btn md:hidden" href="#/wishlist" aria-label="Back to the wishlist">
              <Icon name="back" />
            </a>
            <h2 class="min-w-0 truncate text-[20px] font-semibold tracking-tight">{wish.query}</h2>
            {#if wish.lossless}<span class="badge bg-ok-soft text-ok">Lossless</span>{/if}
            {#if wish.paused}<span class="badge bg-surface-2 text-muted">Paused</span>{/if}
            <div class="ml-auto flex items-center gap-1">
              <button
                type="button"
                class="btn-outline h-7 px-2.5 text-[12px]"
                title={wish.paused ? "Resume background searching" : "Pause background searching"}
                onclick={() => togglePaused(wish)}
              >
                <Icon name={wish.paused ? "play" : "pause"} size={13} />{wish.paused ? "Resume" : "Pause"}
              </button>
              <button
                type="button"
                class="btn-outline h-7 px-2.5 text-[12px]"
                title="Run a live search on the network right now"
                onclick={() => searchNow(wish)}
              >
                <Icon name="search" size={13} />Search now
              </button>
              <button
                type="button"
                class="btn-ghost h-7 px-2 text-[12px] hover:text-err"
                title="Remove from wishlist"
                onclick={() => remove(wish)}
              >
                <Icon name="trash" size={13} />Remove
              </button>
            </div>
          </div>

          <p class="num mt-1 text-[13px] text-muted">
            {#if results}
              {plural(found.length, "result")} from {plural(resultUsers, "user")}
              {#if filteredFolders.length !== allFolders.length}
                · {allFolders.length - filteredFolders.length} hidden by filters
              {/if}
              · {searched(wish)}
            {:else}
              {searched(wish)}
            {/if}
          </p>

          {#if allFolders.length > 0}
            <div
              class="z-20 mt-2 flex flex-wrap items-center gap-2 bg-bg/90 py-2.5 backdrop-blur md:sticky md:top-0"
            >
              <div class="relative min-w-44 flex-1">
                <Icon
                  name="filter"
                  size={14}
                  class="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted"
                />
                <input
                  class="input pr-7 pl-8"
                  placeholder="Filter results"
                  aria-label="Filter results"
                  bind:value={resultFilter}
                />
                {#if resultFilter}
                  <button
                    type="button"
                    class="icon-btn absolute top-1/2 right-0.5 size-6 -translate-y-1/2"
                    aria-label="Clear result filter"
                    onclick={() => (resultFilter = "")}
                  >
                    <Icon name="x" size={12} />
                  </button>
                {/if}
              </div>
              {#if !wish.lossless}
                <div class="segmented" role="radiogroup" aria-label="Format">
                  {#each [["all", "All"], ["lossless", "Lossless"], ["lossy", "Lossy"]] as const as [value, label] (value)}
                    <button type="button" role="radio" aria-checked={format === value} onclick={() => (format = value)}>
                      {label}
                    </button>
                  {/each}
                </div>
              {/if}
              {#if !wish.lossless && format === "lossy"}
                <select class="input w-auto" aria-label="Minimum bitrate" bind:value={minBitrate}>
                  <option value={0}>Any bitrate</option>
                  <option value={128}>128+ kbps</option>
                  <option value={192}>192+ kbps</option>
                  <option value={256}>256+ kbps</option>
                  <option value={320}>320 kbps</option>
                </select>
              {:else if losslessMode && (sampleRates.length > 0 || bitDepths.length > 0)}
                {#if sampleRates.length > 0}
                  <select class="input w-auto" aria-label="Sample rate" bind:value={sampleRate}>
                    <option value={0}>Any sample rate</option>
                    {#each sampleRates as [hz, count] (hz)}
                      <option value={hz}>{sampleRateLabel(hz)} ({count})</option>
                    {/each}
                  </select>
                {/if}
                {#if bitDepths.length > 0}
                  <select class="input w-auto" aria-label="Bit depth" bind:value={bitDepth}>
                    <option value={0}>Any bit depth</option>
                    {#each bitDepths as [bits, count] (bits)}
                      <option value={bits}>{bits}-bit ({count})</option>
                    {/each}
                  </select>
                {/if}
              {/if}
              {#snippet toggle(on: boolean, icon: "check" | "layers" | "star", label: string, title: string, flip: () => void)}
                <button
                  type="button"
                  class="btn border {on
                    ? 'border-accent/50 bg-accent-soft text-fg'
                    : 'border-line bg-surface text-muted hover:text-fg'}"
                  aria-pressed={on}
                  {title}
                  onclick={flip}
                >
                  <Icon name={icon} size={14} class={on ? "text-accent" : ""} />{label}
                </button>
              {/snippet}
              {#if fresh.size > 0}
                {@render toggle(newOnly, "star", `New only (${fresh.size})`, "Only results new since last visit", () => (newOnly = !newOnly))}
              {/if}
              {@render toggle(freeOnly, "check", "Free slot", "Only users who had a free slot", () => (freeOnly = !freeOnly))}
              {@render toggle(merge, "layers", "Merge copies", "Show identical folders from several users once", () => (merge = !merge))}
              <select class="input w-auto" aria-label="Sort results" bind:value={sort}>
                <option value="best">Best first</option>
                <option value="quality">Best quality</option>
                <option value="speed">Fastest</option>
                <option value="size">Largest</option>
                <option value="name">Name</option>
              </select>
              {#if hasResultFilters}
                <button type="button" class="btn-ghost px-2" onclick={clearResultFilters}>Clear</button>
              {/if}
            </div>
          {/if}

          {#if !results}
            <div class="card mt-3 flex items-center justify-center gap-3 px-6 py-12 text-muted">
              <div class="size-5 animate-spin rounded-full border-2 border-line border-t-accent"></div>
              <p class="text-[13px]">Loading results…</p>
            </div>
          {:else if allFolders.length === 0}
            <div class="card mt-3">
              <Empty icon={wish.paused ? "pause" : "search"} title={wish.paused ? "Paused" : "Nothing yet"}>
                {#if wish.paused}
                  Background searching is paused. Resume it to keep looking, or use Search now for a one-off check.
                {:else}
                  Karma keeps looking. You'll see a number next to Wishlist once something turns up.
                {/if}
              </Empty>
            </div>
          {:else if found.length === 0}
            <div class="card mt-3">
              <Empty icon="filter" title="Everything is filtered out">
                {plural(allFolders.length, "folder")} found, but none passes your filters.
                <div class="mt-3">
                  <button type="button" class="btn-outline" onclick={clearResultFilters}>Clear filters</button>
                </div>
              </Empty>
            </div>
          {:else}
            <div class="card mt-1 divide-y divide-line overflow-hidden">
              {#each found.slice(0, shown) as release (release.key)}
                <FolderCard {release} {fresh} />
              {/each}
            </div>
            {#if found.length > shown}
              <div class="mt-4 flex justify-center">
                <button type="button" class="btn-outline" onclick={() => (shown += PAGE)}>
                  Show more <span class="num text-muted">({found.length - shown} left)</span>
                </button>
              </div>
            {/if}
            <p class="mt-3 text-[12px] text-muted">
              Found over time: some of these users may be offline, and free slots are from when they last answered.
            </p>
          {/if}
        {:else}
          <div class="card">
            <Empty icon="star" title="Pick a wish">
              {#if wishCounts.new > 0}
                {plural(wishCounts.new, "wish", "wishes")} with new results waiting on the left.
              {:else}
                See what was found for it.
              {/if}
            </Empty>
          </div>
        {/if}
      </section>
    </div>
  {/if}
</div>

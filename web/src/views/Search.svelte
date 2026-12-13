<script lang="ts">
  import Empty from "../components/Empty.svelte";
  import FolderCard from "../components/FolderCard.svelte";
  import Icon from "../components/Icon.svelte";
  import { ago, fold, plural, sampleRateLabel } from "../lib/format";
  import { releases, resultFolders, sortFolders, type ResultFolder, type Sort } from "../lib/group";
  import { karma } from "../lib/store.svelte";

  let { searchId }: { searchId: number | null } = $props();

  const PAGE = 60;

  let query = $state("");
  let input: HTMLInputElement | undefined = $state();
  let filter = $state("");
  let format = $state<"all" | "lossless" | "lossy">("all");
  let minBitrate = $state(0);
  let sampleRate = $state(0);
  let bitDepth = $state(0);
  let freeOnly = $state(false);
  let sort = $state<Sort>("best");
  let merge = $state(true);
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
    void sampleRate;
    void bitDepth;
    void freeOnly;
    void sort;
    void merge;
    shown = PAGE;
  });

  const folders = $derived(resultFolders(current ? (karma.results.get(current.id) ?? []) : []));

  type Except = "sampleRate" | "bitDepth" | null;

  /** Whether a folder passes every filter, optionally ignoring one. */
  function passes(f: ResultFolder, words: string[], except: Except = null): boolean {
    if (freeOnly && !f.slotFree) return false;
    if (format === "lossless" && !f.quality?.lossless) return false;
    if (format === "lossy" && (!f.quality || f.quality.lossless)) return false;
    // Quality filters belong to one kind of format each, and only show with
    // that format selected. Unknown or mixed values don't match.
    if (format === "lossy" && minBitrate && (f.quality?.bitrate ?? 0) < minBitrate) return false;
    if (format === "lossless") {
      if (except !== "sampleRate" && sampleRate && f.quality?.sampleRate !== sampleRate) return false;
      if (except !== "bitDepth" && bitDepth && f.quality?.bitDepth !== bitDepth) return false;
    }
    if (words.length) {
      const haystack = fold(`${f.username} ${f.files.map((x) => x.path).join(" ")}`);
      if (!words.every((w) => haystack.includes(w))) return false;
    }
    return true;
  }

  const words = $derived(fold(filter).split(/\s+/).filter(Boolean));

  const filtered = $derived(sortFolders(folders.filter((f) => passes(f, words)), sort));

  const merged = $derived(releases(filtered, merge));

  /**
   * The values present in the results, with how many folders each would
   * show given the other filters. A chosen value stays listed even at zero.
   */
  function options(key: "sampleRate" | "bitDepth", chosen: number): [number, number][] {
    const counts = new Map<number, number>();
    for (const f of folders) {
      const value = f.quality?.[key];
      if (value == null || !passes(f, words, key)) continue;
      counts.set(value, (counts.get(value) ?? 0) + 1);
    }
    if (chosen && !counts.has(chosen)) counts.set(chosen, 0);
    return [...counts.entries()].sort((a, b) => a[0] - b[0]);
  }

  const sampleRates = $derived(format === "lossless" ? options("sampleRate", sampleRate) : []);
  const bitDepths = $derived(format === "lossless" ? options("bitDepth", bitDepth) : []);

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

  /** Moves the focus between result rows; false if there's nowhere to go. */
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
      case "/":
        event.preventDefault();
        input?.focus();
        input?.select();
        break;
      case "j":
        moveRow(row, 1);
        break;
      case "k":
        moveRow(row, -1);
        break;
      // Arrows scroll the page unless a result has the focus.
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

  const wished = $derived(
    !!current &&
      [...karma.wishes.values()].some((w) => w.query.toLowerCase() === current.query.toLowerCase()),
  );

  async function wish(paused = false) {
    if (!current) return;
    const id = await karma.addWish(current.query, format === "lossless", paused);
    if (id != null) {
      karma.notify(paused ? "Saved to wishlist (paused)" : "Added to the wishlist", false, `#/wishlist/${id}`);
    }
  }

  const answered = $derived(current ? current.responses > 0 : false);
  // Answers come within seconds; after that it's probably nothing.
  const late = $derived(current ? karma.now / 1000 - current.started_at > 30 : false);
</script>

<svelte:window onkeydown={onKey} />

{#snippet searchBox()}
  <form class="relative" onsubmit={submit}>
    <Icon name="search" size={18} class="pointer-events-none absolute top-1/2 left-3.5 -translate-y-1/2 text-muted" />
    <input
      bind:this={input}
      bind:value={query}
      class="input h-12 rounded-xl pr-24 pl-11 text-[15px] shadow-sm"
      placeholder="Search for an artist, album or track"
      aria-label="Search the network"
      enterkeyhint="search"
    />
    <kbd class="kbd pointer-events-none absolute top-1/2 right-25 hidden -translate-y-1/2 sm:block">/</kbd>
    <button class="btn-primary absolute top-2 right-2 h-8" disabled={!query.trim()}>Search</button>
  </form>
{/snippet}

{#if !current}
  <div class="mx-auto flex min-h-[70vh] max-w-2xl flex-col justify-center px-4 py-10">
    <h1 class="text-center text-[28px] font-semibold tracking-tight text-balance">What are you looking for?</h1>
    <p class="mt-2 mb-6 text-center text-[14px] text-muted text-balance">
      Results come straight from people on Soulseek, grouped by folder with the best source first.
    </p>
    {@render searchBox()}
    <p class="mt-5 hidden flex-wrap justify-center gap-x-5 gap-y-2 text-[12px] text-muted sm:flex">
      <span><kbd class="kbd">/</kbd> search</span>
      <span><kbd class="kbd">j</kbd> <kbd class="kbd">k</kbd> move through results</span>
      <span><kbd class="kbd">Enter</kbd> show files</span>
      <span><kbd class="kbd">d</kbd> download</span>
    </p>
  </div>
{:else}
  <div class="mx-auto max-w-[1400px] px-4 py-5 lg:px-8 lg:py-6">
    {@render searchBox()}

    <div class="mt-3 flex gap-1.5 overflow-x-auto pb-1 lg:hidden" aria-label="Searches" role="group">
      {#each [...karma.searches].reverse() as search (search.id)}
        {@const selected = search.id === current.id}
        <div
          class="flex shrink-0 items-center rounded-full border text-[13px] {selected
            ? 'border-accent bg-accent-soft text-fg'
            : 'border-line bg-surface text-muted'}"
        >
          <a href="#/search/{search.id}" class="py-1 pr-1 pl-3" aria-current={selected ? "page" : undefined}>
            {search.query}
            <span class="num ml-1 text-[12px] text-muted">{search.files.toLocaleString()}</span>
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

    <div class="mt-5 flex flex-wrap items-baseline gap-x-3 gap-y-1">
      <h1 class="text-[22px] font-semibold tracking-tight">{current.query}</h1>
      <p class="num text-[13px] text-muted">
        {plural(merged.length, "result")} from {plural(users, "user")}
        {#if filtered.length !== folders.length}· {folders.length - filtered.length} hidden by filters{/if}
        · {ago(current.started_at, karma.now)}
      </p>
      <div class="ml-auto flex items-center gap-1 self-center">
        {#if wished}
          <button class="btn-ghost h-7 px-2" disabled>
            <Icon name="check" size={14} />On the wishlist
          </button>
        {:else}
          <button
            class="btn-ghost h-7 px-2"
            title="Keep searching for this in the background"
            onclick={() => wish(false)}
          >
            <Icon name="star" size={14} />Add to wishlist
          </button>
          <button
            class="btn-ghost h-7 px-2"
            title="Save on the wishlist without background searching"
            onclick={() => wish(true)}
          >
            <Icon name="pause" size={14} />Save paused
          </button>
        {/if}
      </div>
    </div>

    <!-- Stays in reach while scrolling long result lists. -->
    <div class="z-20 -mx-4 mt-2 flex flex-wrap items-center gap-2 bg-bg/90 px-4 py-2.5 backdrop-blur md:sticky md:top-0 lg:-mx-8 lg:px-8">
      <div class="relative min-w-48 flex-1">
        <Icon name="filter" size={14} class="pointer-events-none absolute top-1/2 left-2.5 -translate-y-1/2 text-muted" />
        <input class="input pl-8" placeholder="Filter results" aria-label="Filter results" bind:value={filter} />
      </div>
      <div class="segmented" role="radiogroup" aria-label="Format">
        {#each [["all", "All"], ["lossless", "Lossless"], ["lossy", "Lossy"]] as const as [value, label] (value)}
          <button role="radio" aria-checked={format === value} onclick={() => (format = value)}>{label}</button>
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
        <select class="input w-auto" aria-label="Sample rate" bind:value={sampleRate}>
          <option value={0}>Any sample rate</option>
          {#each sampleRates as [hz, count] (hz)}
            <option value={hz}>{sampleRateLabel(hz)} ({count})</option>
          {/each}
        </select>
        <select class="input w-auto" aria-label="Bit depth" bind:value={bitDepth}>
          <option value={0}>Any bit depth</option>
          {#each bitDepths as [bits, count] (bits)}
            <option value={bits}>{bits}-bit ({count})</option>
          {/each}
        </select>
      {/if}
      {#snippet toggle(on: boolean, icon: "check" | "layers", label: string, title: string, flip: () => void)}
        <button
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
      {@render toggle(freeOnly, "check", "Free slot", "Only users who can send right away", () => (freeOnly = !freeOnly))}
      {@render toggle(merge, "layers", "Merge copies", "Show identical folders from several users once", () => (merge = !merge))}
      <select class="input w-auto" aria-label="Sort" bind:value={sort}>
        <option value="best">Best first</option>
        <option value="quality">Best quality</option>
        <option value="speed">Fastest</option>
        <option value="size">Largest</option>
        <option value="name">Name</option>
      </select>
    </div>

    {#if folders.length === 0}
      <div class="card mt-3">
        {#if late && !answered}
          <Empty icon="search" title="Nobody has answered">
            Try fewer or different words. Late answers still show up here.
          </Empty>
        {:else}
          <div class="flex flex-col items-center gap-3 px-6 py-16 text-center text-muted">
            <div class="size-6 animate-spin rounded-full border-2 border-line border-t-accent"></div>
            <p>Waiting for answers to “{current.query}”…</p>
          </div>
        {/if}
      </div>
    {:else if merged.length === 0}
      <div class="card mt-3">
        <Empty icon="filter" title="Everything is filtered out">
          {plural(folders.length, "folder")} came back, but none passes your filters.
        </Empty>
      </div>
    {:else}
      <div class="card mt-1 divide-y divide-line overflow-hidden">
        {#each merged.slice(0, shown) as release (release.key)}
          <FolderCard {release} />
        {/each}
      </div>
      {#if merged.length > shown}
        <div class="mt-4 flex justify-center">
          <button class="btn-outline" onclick={() => (shown += PAGE)}>
            Show more <span class="num text-muted">({merged.length - shown} left)</span>
          </button>
        </div>
      {/if}
    {/if}
  </div>
{/if}

<script lang="ts">
  import { untrack } from "svelte";
  import Empty from "../components/Empty.svelte";
  import FolderCard from "../components/FolderCard.svelte";
  import Icon from "../components/Icon.svelte";
  import { ago, plural } from "../lib/format";
  import { releases, resultFolders, sortFolders } from "../lib/group";
  import { karma } from "../lib/store.svelte";
  import type { Wish } from "../lib/types";

  let { wishId }: { wishId: number | null } = $props();

  const PAGE = 60;

  let query = $state("");
  let lossless = $state(false);
  let adding = $state(false);
  let shown = $state(PAGE);
  /** Users whose results were new when this wish was opened. */
  let fresh = $state.raw<Set<string>>(new Set());

  const list = $derived([...karma.wishes.values()].sort((a, b) => b.fresh - a.fresh || b.id - a.id));
  const wish = $derived(wishId != null ? (karma.wishes.get(wishId) ?? null) : null);
  const results = $derived(wishId != null ? karma.wishResults.get(wishId) : undefined);

  $effect(() => {
    const id = wishId;
    fresh = new Set();
    shown = PAGE;
    if (id == null) return;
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
      fresh = new Set([...fresh, ...news]);
      void karma.wishSeen(id);
    });
  });

  const found = $derived.by(() => {
    const folders = sortFolders(resultFolders(results?.map((r) => r.result) ?? []), "best");
    const all = releases(folders, true);
    const isNew = (r: (typeof all)[number]) => r.sources.some((s) => fresh.has(s.username));
    return [...all.filter(isNew), ...all.filter((r) => !isNew(r))];
  });

  async function add(event: SubmitEvent) {
    event.preventDefault();
    const q = query.trim();
    if (!q || adding) return;
    adding = true;
    const id = await karma.addWish(q, lossless);
    adding = false;
    if (id == null) return;
    query = "";
    location.hash = `#/wishlist/${id}`;
  }

  async function remove(w: Wish) {
    await karma.removeWish(w.id);
    if (w.id === wishId) location.hash = "#/wishlist";
  }

  function searched(w: Wish): string {
    if (w.searched_at == null) return "not searched yet";
    return `searched ${ago(w.searched_at, karma.now)}`;
  }
</script>

<div class="mx-auto max-w-[1400px] px-4 py-5 lg:px-8 lg:py-6">
  <div class={wish ? "max-md:hidden" : ""}>
    <h1 class="text-[22px] font-semibold tracking-tight">Wishlist</h1>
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
    </form>
  </div>

  {#if list.length === 0}
    <div class="card mt-5">
      <Empty icon="star" title="Nothing on your wishlist">
        Add what you're looking for here, or with “Add to wishlist” on a search.
      </Empty>
    </div>
  {:else}
    <div class="mt-5 grid items-start gap-4 max-md:mt-0 md:grid-cols-[18rem_minmax(0,1fr)]">
      <ul class="card overflow-hidden p-1.5 md:sticky md:top-5 {wish ? 'max-md:hidden' : 'max-md:mt-5'}">
        {#each list as w (w.id)}
          <li
            class="group flex items-center rounded-lg {w.id === wishId ? 'bg-accent-soft' : 'hover:bg-surface-2'}"
          >
            <a
              href="#/wishlist/{w.id}"
              class="min-w-0 flex-1 px-2.5 py-2"
              aria-current={w.id === wishId ? "page" : undefined}
            >
              <span class="flex items-center gap-2">
                <span class="truncate text-[13px] font-medium" title={w.query}>{w.query}</span>
                {#if w.fresh}<span class="badge h-4 bg-accent px-1 text-accent-fg">{w.fresh} new</span>{/if}
              </span>
              <span class="num block truncate text-[12px] text-muted">
                {w.users ? plural(w.users, "user") : "nothing yet"}{w.lossless ? " · lossless" : ""} · {searched(w)}
              </span>
            </a>
            <button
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

      <section class="min-w-0 {wish ? '' : 'max-md:hidden'}" aria-label="Results">
        {#if wish}
          <div class="mb-3 flex items-center gap-2">
            <a class="icon-btn md:hidden" href="#/wishlist" aria-label="Back to the wishlist"><Icon name="back" /></a>
            <h2 class="min-w-0 truncate text-[18px] font-semibold tracking-tight">{wish.query}</h2>
            {#if wish.lossless}<span class="badge bg-ok-soft text-ok">Lossless</span>{/if}
            <span class="num ml-auto shrink-0 text-[12px] text-muted">{searched(wish)}</span>
          </div>
          {#if !results}
            <p class="text-[13px] text-muted">Loading…</p>
          {:else if found.length === 0}
            <div class="card">
              <Empty icon="search" title="Nothing yet">
                Karma keeps looking. You'll see a number next to Wishlist once something turns up.
              </Empty>
            </div>
          {:else}
            <div class="card divide-y divide-line overflow-hidden">
              {#each found.slice(0, shown) as release (release.key)}
                <FolderCard {release} {fresh} />
              {/each}
            </div>
            {#if found.length > shown}
              <div class="mt-4 flex justify-center">
                <button class="btn-outline" onclick={() => (shown += PAGE)}>
                  Show more <span class="num text-muted">({found.length - shown} left)</span>
                </button>
              </div>
            {/if}
            <p class="mt-3 text-[12px] text-muted">
              Found over time: some of these users may be offline, and free slots are from when they last answered.
            </p>
          {/if}
        {:else}
          <div class="card"><Empty icon="star" title="Pick a wish">See what was found for it.</Empty></div>
        {/if}
      </section>
    </div>
  {/if}
</div>

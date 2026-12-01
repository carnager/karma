<script lang="ts">
  // One search result: a folder, offered by one or more users.
  import { basename, bytes, displayPath, duration, isAudio, plural, quality } from "../lib/format";
  import type { Release, ResultFolder } from "../lib/group";
  import { karma } from "../lib/store.svelte";
  import type { File } from "../lib/types";
  import Icon from "./Icon.svelte";
  import QualityBadge from "./QualityBadge.svelte";
  import Segments from "./Segments.svelte";
  import Speed from "./Speed.svelte";

  let { release, fresh }: { release: Release; /** Users whose results are news. */ fresh?: Set<string> } = $props();
  const isNew = $derived(!!fresh && release.sources.some((s) => fresh.has(s.username)));
  let expanded = $state(false);
  /** Key of the source picked by hand. */
  let chosen = $state<string | null>(null);

  const allQueuedFrom = (f: ResultFolder) => f.files.every((x) => karma.isQueued(f.username, x.path));

  // The picked source, else one we already download from, else the best.
  const folder = $derived(
    release.sources.find((s) => s.key === chosen) ??
      release.sources.find(allQueuedFrom) ??
      release.sources[0]!,
  );

  const downloads = $derived(
    folder.files.flatMap((f) => karma.downloadOf(folder.username, f.path) ?? []),
  );
  const allQueued = $derived(downloads.length === folder.files.length);
  const done = $derived(downloads.filter((d) => d.state.state === "completed").length);
  const tracks = $derived(folder.files.filter((f) => isAudio(f.path)).length);
  const length = $derived(folder.files.reduce((a, f) => a + (f.duration ?? 0), 0));

  function downloadAll() {
    const files = folder.files.map((f) => f.path).filter((p) => !karma.isQueued(folder.username, p));
    void karma.download(folder.username, files);
  }

  function fileQuality(file: File) {
    return quality([file])?.label ?? "";
  }
</script>

{#snippet slot(f: ResultFolder)}
  {#if f.slotFree}
    <span class="inline-flex items-center gap-1.5 text-ok"><span class="size-1.5 rounded-full bg-ok"></span>Free</span>
  {:else}
    <span class="num inline-flex items-center gap-1.5 text-warn">
      <span class="size-1.5 rounded-full bg-warn"></span>Queue {f.queueLength}
    </span>
  {/if}
{/snippet}

<article class="group/row {expanded ? 'bg-surface-2/30' : ''}">
  <div
    class="relative grid grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 px-3 py-2.5 transition-colors
      hover:bg-surface-2/50 md:grid-cols-[auto_minmax(0,1fr)_7.5rem_5rem_10.5rem_7.5rem] md:gap-x-5"
  >
    <!-- The whole row toggles; what's on top of it lets clicks through. -->
    <button
      data-row
      class="absolute inset-0 focus-visible:-outline-offset-2"
      aria-label="{expanded ? 'Hide' : 'Show'} files of {folder.name}"
      aria-expanded={expanded}
      title={displayPath(folder.path)}
      onclick={() => (expanded = !expanded)}
    ></button>
    <Icon
      name="chevron"
      class="pointer-events-none relative text-muted transition-transform {expanded ? 'rotate-90' : ''}"
    />
    <div class="pointer-events-none relative min-w-0">
      <h3 class="flex min-w-0 items-center gap-2 font-medium">
        <span class="truncate">{folder.name}</span>
        {#if isNew}<span class="badge h-4 shrink-0 bg-accent text-accent-fg">New</span>{/if}
      </h3>
      <p class="mt-0.5 truncate text-[12px] text-muted">{displayPath(folder.path)}</p>
      <p class="mt-1.5 flex flex-wrap items-center gap-x-2.5 gap-y-1 text-[12px] text-muted md:hidden">
        <QualityBadge quality={folder.quality} />
        <span class="num">{bytes(folder.size)}</span>
        <span class="max-w-32 truncate text-fg">{folder.username}</span>
        {@render slot(folder)}
        {#if release.sources.length > 1}<span class="num">+{release.sources.length - 1}</span>{/if}
      </p>
    </div>
    <div class="pointer-events-none relative hidden md:block"><QualityBadge quality={folder.quality} /></div>
    <div class="num pointer-events-none relative hidden text-right text-[12px] leading-snug md:block">
      <p>{bytes(folder.size)}</p>
      <p class="text-muted">{tracks ? plural(tracks, "track") : plural(folder.files.length, "file")}</p>
    </div>
    <div class="pointer-events-none relative hidden min-w-0 text-[12px] leading-snug md:block">
      <p class="flex items-center gap-1.5">
        <a
          class="pointer-events-auto truncate font-medium hover:text-accent"
          title="Browse {folder.username}"
          href="#/browse/{encodeURIComponent(folder.username)}">{folder.username}</a
        >
        {#if release.sources.length > 1}
          <span
            class="num shrink-0 rounded bg-surface-2 px-1 text-[11px] text-muted"
            title="{plural(release.sources.length - 1, 'other user has', 'other users have')} the same files"
            >+{release.sources.length - 1}</span
          >
        {/if}
      </p>
      <p class="flex items-center gap-2.5 text-muted">{@render slot(folder)}<Speed value={folder.uploadSpeed} /></p>
    </div>
    <div class="pointer-events-none relative flex justify-end">
      {#if allQueued}
        <a
          class="pointer-events-auto flex w-full flex-col items-end gap-1.5 text-[12px] hover:text-accent"
          href="#/transfers"
          title="Show in transfers"
        >
          <span class="num inline-flex items-center gap-1.5 {done === downloads.length ? 'text-ok' : 'text-muted'}">
            {#if done === downloads.length}<Icon name="check" size={14} />Done{:else}{done} of {downloads.length}{/if}
          </span>
          {#if done < downloads.length}<span class="hidden w-20 md:block"><Segments {downloads} /></span>{/if}
        </a>
      {:else}
        <button
          data-download
          class="btn-outline pointer-events-auto group-hover/row:border-accent/50 max-md:size-9 max-md:px-0"
          aria-label="Download {folder.name}"
          onclick={downloadAll}
        >
          <Icon name="download" size={15} />
          <span class="max-md:hidden">{downloads.length > 0 ? "Rest" : "Download"}</span>
        </button>
      {/if}
    </div>
  </div>

  {#if expanded}
    <div class="border-t border-line/60 pt-3 pb-3 md:pl-10">
      {#if release.sources.length > 1}
        <div class="flex flex-wrap items-center gap-1.5 px-3 pb-3" role="radiogroup" aria-label="Download from">
          <span class="mr-1 text-[12px] text-muted">Same files from</span>
          {#each release.sources as source (source.key)}
            <button
              class="flex h-7 items-center gap-2 rounded-full border px-2.5 text-[12px] transition-colors {source === folder
                ? 'border-accent bg-accent-soft'
                : 'border-line bg-surface hover:border-muted/50'}"
              role="radio"
              aria-checked={source === folder}
              title={displayPath(source.path)}
              onclick={() => (chosen = source.key)}
            >
              <span class="font-medium">{source.username}</span>
              {@render slot(source)}
              <span class="text-muted"><Speed value={source.uploadSpeed} /></span>
            </button>
          {/each}
        </div>
      {/if}
      <ul class="text-[13px]">
        {#each folder.files as file (file.path)}
          {@const queued = karma.isQueued(folder.username, file.path)}
          <li class="flex items-center gap-3 rounded-lg px-3 py-0.5 hover:bg-surface-2/60">
            <Icon name={isAudio(file.path) ? "music" : "file"} size={14} class="text-muted" />
            <span class="min-w-0 flex-1 truncate" title={file.path}>{basename(file.path)}</span>
            <span class="num hidden w-24 text-right text-[12px] text-muted sm:block">{fileQuality(file)}</span>
            <span class="num w-12 text-right text-[12px] text-muted">{duration(file.duration)}</span>
            <span class="num w-16 text-right text-[12px] text-muted">{bytes(file.size)}</span>
            <button
              class="icon-btn"
              aria-label={queued ? "Queued" : `Download ${basename(file.path)}`}
              disabled={queued}
              onclick={() => karma.download(folder.username, [file.path])}
            >
              <Icon name={queued ? "check" : "download"} size={15} />
            </button>
          </li>
        {/each}
      </ul>
      <p class="num flex flex-wrap items-center gap-x-3 px-3 pt-2 text-[12px] text-muted">
        <span>
          {plural(folder.files.length, "file")} · {bytes(folder.size)}{length ? ` · ${duration(length)}` : ""}
        </span>
        <a class="text-accent hover:underline" href="#/browse/{encodeURIComponent(folder.username)}">
          Browse {folder.username}
        </a>
        <a class="text-accent hover:underline" href="#/messages/{encodeURIComponent(folder.username)}">Message</a>
      </p>
    </div>
  {/if}
</article>

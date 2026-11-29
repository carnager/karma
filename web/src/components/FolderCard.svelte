<script lang="ts">
  import { basename, bytes, displayPath, duration, quality, speed } from "../lib/format";
  import type { ResultFolder } from "../lib/group";
  import { karma } from "../lib/store.svelte";
  import type { File } from "../lib/types";
  import Icon from "./Icon.svelte";
  import QualityBadge from "./QualityBadge.svelte";

  let { folder }: { folder: ResultFolder } = $props();
  let expanded = $state(false);

  const queuedCount = $derived(
    folder.files.filter((f) => karma.isQueued(folder.username, f.path)).length,
  );
  const allQueued = $derived(queuedCount === folder.files.length);

  function downloadAll() {
    const files = folder.files.map((f) => f.path).filter((p) => !karma.isQueued(folder.username, p));
    void karma.download(folder.username, files);
  }

  function fileQuality(file: File) {
    return quality([file])?.label ?? "";
  }
</script>

<article class="card overflow-hidden">
  <div class="flex items-start gap-3 p-3">
    <button
      class="icon-btn mt-0.5"
      aria-label={expanded ? "Hide files" : "Show files"}
      aria-expanded={expanded}
      onclick={() => (expanded = !expanded)}
    >
      <Icon name="chevron" class="transition-transform {expanded ? 'rotate-90' : ''}" />
    </button>
    <div class="min-w-0 flex-1">
      <div class="flex flex-wrap items-center gap-x-2 gap-y-1">
        <h3 class="truncate font-medium" title={folder.name}>{folder.name}</h3>
        <QualityBadge quality={folder.quality} />
      </div>
      <p class="mt-0.5 truncate text-[12px] text-muted" title={folder.path}>{displayPath(folder.path)}</p>
      <p class="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1 text-[12px] text-muted">
        <a
          class="inline-flex items-center gap-1 font-medium text-fg hover:text-accent"
          href="#/browse/{encodeURIComponent(folder.username)}"
        >
          <Icon name="user" size={13} />{folder.username}
        </a>
        <span class="num">{folder.files.length} files · {bytes(folder.size)}</span>
        <span class="num">{speed(folder.uploadSpeed)}</span>
        {#if folder.slotFree}
          <span class="text-ok">Slot free</span>
        {:else}
          <span class="num text-warn">Queue {folder.queueLength}</span>
        {/if}
      </p>
    </div>
    <button class="btn-outline shrink-0" disabled={allQueued} onclick={downloadAll}>
      {#if allQueued}
        <Icon name="check" size={14} />Queued
      {:else}
        <Icon name="download" size={14} />{queuedCount > 0 ? "Rest" : "Download"}
      {/if}
    </button>
  </div>
  {#if expanded}
    <ul class="border-t border-line bg-surface-2/40">
      {#each folder.files as file (file.path)}
        {@const queued = karma.isQueued(folder.username, file.path)}
        <li class="flex items-center gap-3 border-b border-line/60 px-3 py-1.5 pl-13 text-[13px] last:border-0">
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
  {/if}
</article>

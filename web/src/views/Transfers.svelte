<script lang="ts">
  import Icon from "../components/Icon.svelte";
  import Progress from "../components/Progress.svelte";
  import UploadList from "../components/UploadList.svelte";
  import { basename, bytes, isActive, isFinished, speed, stateLabel } from "../lib/format";
  import { transferGroups } from "../lib/group";
  import { karma } from "../lib/store.svelte";
  import type { Download } from "../lib/types";

  let { tab }: { tab: "downloads" | "uploads" } = $props();

  const activeUploads = $derived(
    [...karma.uploads.values()].filter((u) => ["queued", "starting", "transferring"].includes(u.state.state))
      .length,
  );

  type Show = "all" | "active" | "done" | "failed";
  let show = $state<Show>("all");
  let open = $state<Record<string, boolean>>({});

  const all = $derived([...karma.downloads.values()]);
  const counts = $derived({
    active: all.filter((d) => isActive(d.state)).length,
    done: all.filter((d) => d.state.state === "completed").length,
    failed: all.filter((d) => d.state.state === "failed" || d.state.state === "cancelled").length,
  });

  const visible = $derived(
    all.filter((d) => {
      switch (show) {
        case "active":
          return isActive(d.state);
        case "done":
          return d.state.state === "completed";
        case "failed":
          return d.state.state === "failed" || d.state.state === "cancelled";
        default:
          return true;
      }
    }),
  );
  const groups = $derived(transferGroups(visible));

  const totalRate = $derived([...karma.rates.values()].reduce((a, b) => a + b, 0));

  function tone(d: Download): "accent" | "ok" | "err" | "muted" {
    const s = d.state.state;
    if (s === "completed") return "ok";
    if (s === "failed" || s === "cancelled") return "err";
    if (s === "transferring") return "accent";
    return "muted";
  }

  function fraction(d: Download): number {
    const s = d.state;
    if (s.state === "transferring") return s.size ? s.bytes / s.size : 0;
    return s.state === "completed" ? 1 : 0;
  }

  function stateClass(d: Download): string {
    switch (d.state.state) {
      case "completed":
        return "text-ok";
      case "failed":
      case "cancelled":
        return "text-err";
      case "transferring":
        return "text-accent";
      case "offline":
      case "unreachable":
        return "text-warn";
      default:
        return "text-muted";
    }
  }

  function detail(d: Download): string | undefined {
    const s = d.state;
    if (s.state === "failed" || s.state === "unreachable") return s.reason;
    if (s.state === "completed") return s.path;
    return undefined;
  }

  function retryAll(downloads: Download[]) {
    for (const d of downloads) {
      if (d.state.state === "failed" || d.state.state === "cancelled") void karma.retryDownload(d.id);
    }
  }

  function removeAll(downloads: Download[]) {
    for (const d of downloads) void karma.removeDownload(d.id);
  }
</script>

<div class="mx-auto max-w-6xl px-4 py-6">
  <nav class="mb-4 flex gap-4 border-b border-line text-[14px]" aria-label="Transfers">
    {#each [["downloads", "Downloads", counts.active], ["uploads", "Uploads", activeUploads]] as const as [id, label, count] (id)}
      <a
        href="#/transfers{id === 'uploads' ? '/uploads' : ''}"
        class="-mb-px flex items-center gap-1.5 border-b-2 px-0.5 pb-2 {tab === id
          ? 'border-accent font-medium text-fg'
          : 'border-transparent text-muted hover:text-fg'}"
        aria-current={tab === id ? "page" : undefined}
      >
        {label}
        {#if count > 0}<span class="num text-[12px] text-muted">{count}</span>{/if}
      </a>
    {/each}
  </nav>

  {#if tab === "uploads"}
    <UploadList />
  {:else}
  <div class="flex flex-wrap items-center gap-2">
    <div class="flex h-8 rounded-md border border-line bg-surface p-0.5 text-[13px]" role="radiogroup" aria-label="Show">
      {#each [["all", "All", all.length], ["active", "Active", counts.active], ["done", "Done", counts.done], ["failed", "Failed", counts.failed]] as const as [value, label, count] (value)}
        <button
          class="flex items-center gap-1.5 rounded px-2.5 {show === value ? 'bg-surface-2 font-medium text-fg' : 'text-muted hover:text-fg'}"
          role="radio"
          aria-checked={show === value}
          onclick={() => (show = value)}
        >
          {label}<span class="num text-[12px] text-muted">{count}</span>
        </button>
      {/each}
    </div>
    {#if totalRate > 0}
      <span class="num text-[13px] text-muted">↓ {speed(totalRate)}</span>
    {/if}
    <div class="ml-auto flex gap-1.5">
      <button class="btn-ghost" disabled={counts.done === 0} onclick={() => karma.clearFinished("completed")}>
        Clear done
      </button>
      <button class="btn-ghost" disabled={counts.done + counts.failed === 0} onclick={() => karma.clearFinished("finished")}>
        <Icon name="trash" size={14} />Clear finished
      </button>
    </div>
  </div>

  {#if groups.length === 0}
    <div class="mt-16 flex flex-col items-center text-center text-muted">
      <Icon name="transfers" size={28} class="mb-3 opacity-60" />
      <p class="text-[15px] text-fg">{all.length ? "Nothing here" : "No transfers yet"}</p>
      <p class="mt-1 text-[13px]">
        {#if all.length}Try another filter.{:else}Find something under <a class="text-accent hover:underline" href="#/search">Search</a> and download it.{/if}
      </p>
    </div>
  {:else}
    <div class="mt-4 flex flex-col gap-2">
      {#each groups as group (group.key)}
        {@const expanded = open[group.key] ?? group.downloads.length === 1}
        {@const transferring = group.downloads.filter((d) => d.state.state === "transferring")}
        {@const groupRate = transferring.reduce((a, d) => a + (karma.rates.get(d.id) ?? 0), 0)}
        <article class="card overflow-hidden">
          <div class="flex items-center gap-3 p-3">
            <button
              class="icon-btn"
              aria-label={expanded ? "Hide files" : "Show files"}
              aria-expanded={expanded}
              onclick={() => (open[group.key] = !expanded)}
            >
              <Icon name="chevron" class="transition-transform {expanded ? 'rotate-90' : ''}" />
            </button>
            <div class="min-w-0 flex-1">
              <div class="flex items-baseline gap-2">
                <h3 class="truncate font-medium" title={group.directory}>{group.name}</h3>
                <a class="shrink-0 text-[12px] text-muted hover:text-accent" href="#/browse/{encodeURIComponent(group.username)}"
                  >{group.username}</a
                >
              </div>
              <div class="mt-2 flex items-center gap-3">
                <Progress
                  value={group.total ? group.done / group.total : group.completed / group.downloads.length}
                  tone={group.active ? "accent" : group.failed ? "err" : "ok"}
                  class="max-w-sm"
                />
                <span class="num shrink-0 text-[12px] text-muted">
                  {group.completed}/{group.downloads.length} done
                  {#if group.active}· {group.active} active{/if}
                  {#if group.failed}· <span class="text-err">{group.failed} failed</span>{/if}
                  {#if groupRate > 0}· {speed(groupRate)}{/if}
                </span>
              </div>
            </div>
            <div class="flex shrink-0 gap-0.5">
              {#if group.failed}
                <button class="icon-btn" aria-label="Retry failed files" title="Retry failed" onclick={() => retryAll(group.downloads)}>
                  <Icon name="retry" size={15} />
                </button>
              {/if}
              <button class="icon-btn" aria-label="Remove folder from transfers" title="Remove" onclick={() => removeAll(group.downloads)}>
                <Icon name="x" size={15} />
              </button>
            </div>
          </div>
          {#if expanded}
            <ul class="border-t border-line bg-surface-2/40">
              {#each group.downloads as d (d.id)}
                {@const rate = karma.rates.get(d.id)}
                <li class="grid grid-cols-[1fr_auto] items-center gap-x-3 border-b border-line/60 px-3 py-2 pl-13 text-[13px] last:border-0 sm:grid-cols-[1fr_10rem_9rem_auto]">
                  <span class="min-w-0 truncate" title={d.path}>{basename(d.path)}</span>
                  <span class="hidden sm:block">
                    {#if d.state.state === "transferring"}
                      <Progress value={fraction(d)} tone={tone(d)} />
                    {/if}
                  </span>
                  <span class="num hidden truncate text-[12px] sm:block {stateClass(d)}" title={detail(d)}>
                    {#if d.state.state === "transferring"}
                      {bytes(d.state.bytes)} / {bytes(d.state.size)}{rate ? ` · ${speed(rate)}` : ""}
                    {:else}
                      {stateLabel(d.state)}{#if d.state.state === "completed"}&nbsp;· {bytes(d.state.size)}{/if}
                    {/if}
                  </span>
                  <span class="flex gap-0.5">
                    {#if d.state.state === "failed" || d.state.state === "cancelled"}
                      <button class="icon-btn" aria-label="Retry {basename(d.path)}" title={detail(d) ?? "Retry"} onclick={() => karma.retryDownload(d.id)}>
                        <Icon name="retry" size={14} />
                      </button>
                    {/if}
                    <button
                      class="icon-btn"
                      aria-label="{isFinished(d.state) ? 'Remove' : 'Cancel'} {basename(d.path)}"
                      title={isFinished(d.state) ? "Remove" : "Cancel"}
                      onclick={() => karma.removeDownload(d.id)}
                    >
                      <Icon name="x" size={14} />
                    </button>
                  </span>
                  <span class="num col-span-2 truncate text-[12px] sm:hidden {stateClass(d)}">
                    {stateLabel(d.state)}{#if d.state.state === "transferring"}&nbsp;· {Math.round(fraction(d) * 100)}%{/if}
                  </span>
                </li>
              {/each}
            </ul>
          {/if}
        </article>
      {/each}
    </div>
  {/if}
  {/if}
</div>

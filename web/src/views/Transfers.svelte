<script lang="ts">
  import Empty from "../components/Empty.svelte";
  import Icon from "../components/Icon.svelte";
  import Progress from "../components/Progress.svelte";
  import Segments from "../components/Segments.svelte";
  import Throughput from "../components/Throughput.svelte";
  import UploadList from "../components/UploadList.svelte";
  import { basename, bytes, eta, isActive, isFinished, speed, stateLabel } from "../lib/format";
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

  const peaks = $derived({
    down: karma.history.reduce((m, s) => Math.max(m, s.down), 0),
    up: karma.history.reduce((m, s) => Math.max(m, s.up), 0),
  });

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

<div class="mx-auto max-w-[1400px] px-4 py-5 lg:px-8 lg:py-6">
  <h1 class="text-[22px] font-semibold tracking-tight">Transfers</h1>

  <div class="mt-4 grid grid-cols-2 gap-3">
    {#each [["down", "Download", karma.downRate], ["up", "Upload", karma.upRate]] as const as [of, label, rate] (of)}
      <section class="card overflow-hidden">
        <div class="flex items-baseline gap-2 px-4 pt-3">
          <h2 class="flex items-center gap-1.5 self-center text-[13px] text-muted">
            <Icon name={of} size={14} class={of === "down" ? "text-down" : "text-up"} />{label}
          </h2>
          <span class="num ml-auto hidden text-[12px] text-muted sm:inline">
            {peaks[of] > 0 ? `peak ${speed(peaks[of])}` : "idle"} · 2 min
          </span>
        </div>
        <p class="px-4 text-[20px] font-semibold sm:text-[24px] tracking-tight">{speed(rate)}</p>
        <div class="mx-4 mt-1 mb-3 h-10 sm:h-16"><Throughput {of} /></div>
      </section>
    {/each}
  </div>

  <nav class="mt-6 mb-4 flex gap-5 border-b border-line text-[14px]" aria-label="Transfers">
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
    <div class="segmented" role="radiogroup" aria-label="Show">
      {#each [["all", "All", all.length], ["active", "Active", counts.active], ["done", "Done", counts.done], ["failed", "Failed", counts.failed]] as const as [value, label, count] (value)}
        <button role="radio" aria-checked={show === value} onclick={() => (show = value)}>
          {label}<span class="num text-[12px] text-muted">{count}</span>
        </button>
      {/each}
    </div>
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
    <div class="card mt-4">
      <Empty icon="download" title={all.length ? "Nothing here" : "No downloads yet"}>
        {#if all.length}
          Try another filter.
        {:else}
          Find something under <a class="text-accent hover:underline" href="#/search">Search</a> and download it.
        {/if}
      </Empty>
    </div>
  {:else}
    <div class="mt-4 flex flex-col gap-2">
      {#each groups as group (group.key)}
        {@const expanded = open[group.key] ?? group.downloads.length === 1}
        {@const transferring = group.downloads.filter((d) => d.state.state === "transferring")}
        {@const groupRate = transferring.reduce((a, d) => a + (karma.rates.get(d.id) ?? 0), 0)}
        {@const finished = group.active === 0}
        <article class="card overflow-hidden">
          <div class="relative flex items-center gap-3 px-3 py-3 transition-colors hover:bg-surface-2/40">
            <button
              class="absolute inset-0 focus-visible:-outline-offset-2"
              aria-label="{expanded ? 'Hide' : 'Show'} files of {group.name}"
              aria-expanded={expanded}
              title={group.directory}
              onclick={() => (open[group.key] = !expanded)}
            ></button>
            <Icon
              name="chevron"
              class="pointer-events-none relative text-muted transition-transform {expanded ? 'rotate-90' : ''}"
            />
            <div class="pointer-events-none relative min-w-0 flex-1">
              <div class="flex items-baseline gap-2">
                <h3 class="truncate font-medium">{group.name}</h3>
                <a
                  class="pointer-events-auto max-w-40 shrink-0 truncate text-[12px] text-muted hover:text-accent"
                  href="#/browse/{encodeURIComponent(group.username)}">{group.username}</a
                >
                <span class="num ml-auto hidden shrink-0 text-[12px] sm:block">
                  {#if groupRate > 0}<span class="font-medium">{speed(groupRate)}</span>{/if}
                </span>
              </div>
              <div class="mt-2 flex flex-wrap items-center gap-x-3 gap-y-1.5">
                {#if !finished || group.failed}
                  <div class="min-w-32 flex-1"><Segments downloads={group.downloads} /></div>
                {/if}
                <span class="num flex shrink-0 items-center gap-1 text-[12px] text-muted">
                  {#if finished && !group.failed}
                    <span class="flex items-center gap-1 text-ok"><Icon name="check" size={13} />Done</span>
                    · {group.downloads.length === 1 ? "1 file" : `${group.downloads.length} files`} · {bytes(group.total)}
                  {:else}
                    {group.completed} of {group.downloads.length} done
                    {#if group.failed}· <span class="text-err">{group.failed} failed</span>{/if}
                  {/if}
                </span>
              </div>
            </div>
            <div class="relative flex shrink-0 gap-0.5">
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
                <li class="grid grid-cols-[1fr_auto] items-center gap-x-3 border-b border-line/60 px-3 py-1.5 pl-10 text-[13px] last:border-0 sm:grid-cols-[1fr_10rem_15rem_auto]">
                  <span class="min-w-0 truncate" title={d.path}>{basename(d.path)}</span>
                  <span class="hidden sm:block">
                    {#if d.state.state === "transferring"}
                      <Progress value={fraction(d)} tone={tone(d)} />
                    {/if}
                  </span>
                  <span class="num hidden truncate text-[12px] sm:block {stateClass(d)}" title={detail(d)}>
                    {#if d.state.state === "transferring"}
                      {bytes(d.state.bytes)} of {bytes(d.state.size)}{rate
                        ? ` · ${speed(rate)} · ${eta((d.state.size - d.state.bytes) / rate)}`
                        : ""}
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

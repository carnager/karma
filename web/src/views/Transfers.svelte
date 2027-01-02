<script lang="ts">
  import Empty from "../components/Empty.svelte";
  import Icon from "../components/Icon.svelte";
  import Progress from "../components/Progress.svelte";
  import Segments from "../components/Segments.svelte";
  import Throughput from "../components/Throughput.svelte";
  import UploadList from "../components/UploadList.svelte";
  import { bytes, eta, isActive, isFinished, plural, savedName, speed, stateLabel } from "../lib/format";
  import { transferGroups, type TransferGroup } from "../lib/group";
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

  const limits = $derived({
    down: karma.settings?.download_limit ?? 0,
    up: karma.settings?.upload_limit ?? 0,
  });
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

  function stateReason(d: Download): string | undefined {
    const s = d.state;
    if ((s.state === "failed" || s.state === "unreachable") && s.reason) return s.reason;
    return undefined;
  }

  function groupIssue(downloads: Download[]): { tone: string; text: string; full: string } | null {
    const collect = (kind: "failed" | "unreachable") => {
      const reasons: string[] = [];
      for (const d of downloads) {
        if (d.state.state === kind && d.state.reason && !reasons.includes(d.state.reason)) {
          reasons.push(d.state.reason);
        }
      }
      return reasons;
    };
    const failed = collect("failed");
    if (failed.length > 0) {
      return {
        tone: "text-err",
        text: failed.length === 1 ? failed[0]! : `${failed[0]} (+${failed.length - 1} more)`,
        full: failed.join(" · "),
      };
    }
    const unreachable = collect("unreachable");
    if (unreachable.length > 0) {
      return {
        tone: "text-warn",
        text: unreachable.length === 1 ? unreachable[0]! : `${unreachable[0]} (+${unreachable.length - 1} more)`,
        full: unreachable.join(" · "),
      };
    }
    return null;
  }

  function retryAll(downloads: Download[]) {
    for (const d of downloads) {
      if (d.state.state === "failed" || d.state.state === "cancelled") void karma.retryDownload(d.id);
    }
  }

  /** Files that could come from someone else: not done, and not on their way. */
  function pending(downloads: Download[]): Download[] {
    return downloads.filter(
      (d) => !["completed", "cancelled", "transferring", "starting"].includes(d.state.state),
    );
  }

  /** Groups we're searching other sources for. */
  let looking = $state<Record<string, boolean>>({});

  /** How long answers to a search take to come in. */
  const ANSWERS_MS = 8000;

  /** Gets the rest of a folder from someone else, searching if need be. */
  async function elsewhere(group: TransferGroup) {
    const ids = pending(group.downloads).map((d) => d.id);
    let switched = await karma.switchSource(ids);
    if (switched === 0) {
      looking[group.key] = true;
      // Words only: punctuation and years in brackets find less.
      const words = group.name.replace(/[[({].*?[\])}]/g, " ").replace(/[^\p{L}\p{N}]+/gu, " ").trim();
      if (words && (await karma.search(words)) != null) {
        await new Promise((done) => setTimeout(done, ANSWERS_MS));
        switched = await karma.switchSource(ids);
      }
      looking[group.key] = false;
    }
    karma.notify(
      switched > 0
        ? `Getting ${plural(switched, "file")} from someone else`
        : `Nobody else with the very same files turned up for “${group.name}”`,
    );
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
            {limits[of] ? `limit ${speed(limits[of] * 1024)} · ` : ""}{peaks[of] > 0 ? `peak ${speed(peaks[of])}` : "idle"} · 2 min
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
      <button class="btn-ghost" disabled={!all.some((d) => d.state.state === "failed")} onclick={() => karma.clearFinished("failed")}>
        <Icon name="trash" size={14} />Clear failed
      </button>
      {#if all.some((d) => d.state.state === "cancelled")}
        <button class="btn-ghost" onclick={() => karma.clearFinished("cancelled")}>Clear cancelled</button>
      {/if}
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
        {@const issue = !expanded ? groupIssue(group.downloads) : null}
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
                  href="#/browse/{encodeURIComponent(group.usernames[0] ?? '')}">{group.usernames[0]}</a
                >
                {#if group.usernames.length > 1}
                  <span class="num shrink-0 text-[12px] text-muted" title={group.usernames.join(", ")}>
                    +{group.usernames.length - 1}
                  </span>
                {/if}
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
              {#if issue}
                <p class="mt-1 truncate text-[12px] {issue.tone}" title={issue.full}>{issue.text}</p>
              {/if}
            </div>
            <div class="relative flex shrink-0 gap-0.5">
              {#if pending(group.downloads).length > 0}
                {@const known = pending(group.downloads).some((d) => d.sources > 0)}
                <button
                  class="icon-btn"
                  aria-label={known ? "Get the rest from someone else" : "Look for others who have it"}
                  title={known ? "Get the rest from someone else" : "Look for others who have it"}
                  disabled={looking[group.key]}
                  onclick={() => elsewhere(group)}
                >
                  {#if looking[group.key]}
                    <span class="size-3.5 animate-spin rounded-full border-2 border-line border-t-accent"></span>
                  {:else}
                    <Icon name="swap" size={15} />
                  {/if}
                </button>
              {/if}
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
                {@const reason = stateReason(d)}
                <li class="grid grid-cols-[1fr_auto] items-center gap-x-3 border-b border-line/60 px-3 py-1.5 pl-10 text-[13px] last:border-0 sm:grid-cols-[1fr_10rem_15rem_auto]">
                  <span class="min-w-0">
                    <span class="block truncate" title={d.path}>{savedName(d)}</span>
                    {#if d.origin || group.usernames.length > 1}
                      <span class="block truncate text-[11px] text-muted">
                        from {d.username}{d.origin ? ` instead of ${d.origin.username}` : ""}
                      </span>
                    {/if}
                    {#if reason}
                      <span class="hidden text-[12px] leading-snug break-words sm:block {stateClass(d)}">{reason}</span>
                    {/if}
                  </span>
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
                      <button class="icon-btn" aria-label="Retry {savedName(d)}" title={detail(d) ?? "Retry"} onclick={() => karma.retryDownload(d.id)}>
                        <Icon name="retry" size={14} />
                      </button>
                    {/if}
                    <button
                      class="icon-btn"
                      aria-label="{isFinished(d.state) ? 'Remove' : 'Cancel'} {savedName(d)}"
                      title={isFinished(d.state) ? "Remove" : "Cancel"}
                      onclick={() => karma.removeDownload(d.id)}
                    >
                      <Icon name="x" size={14} />
                    </button>
                  </span>
                  <span class="num col-span-2 text-[12px] break-words sm:hidden {stateClass(d)}">
                    {stateLabel(d.state)}{#if d.state.state === "transferring"}&nbsp;· {Math.round(fraction(d) * 100)}%{:else if reason}: {reason}{/if}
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

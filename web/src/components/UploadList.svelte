<script lang="ts">
  import { basename, bytes, displayPath, dirname, speed } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import type { Upload, UploadState } from "../lib/types";
  import Icon from "./Icon.svelte";
  import Progress from "./Progress.svelte";

  const all = $derived([...karma.uploads.values()]);
  const finished = (s: UploadState) =>
    s.state === "completed" || s.state === "failed" || s.state === "cancelled";
  const doneCount = $derived(all.filter((u) => finished(u.state)).length);
  const totalRate = $derived([...karma.uploadRates.values()].reduce((a, b) => a + b, 0));

  // One group per user, most recent first.
  const groups = $derived.by(() => {
    const byUser = new Map<string, Upload[]>();
    for (const u of all) byUser.set(u.username, [...(byUser.get(u.username) ?? []), u]);
    return [...byUser.entries()]
      .map(([username, uploads]) => ({ username, uploads, newest: Math.max(...uploads.map((u) => u.id)) }))
      .sort((a, b) => b.newest - a.newest);
  });

  function label(s: UploadState): string {
    switch (s.state) {
      case "queued":
        return "Queued";
      case "starting":
        return "Starting";
      case "transferring":
        return "Uploading";
      case "completed":
        return "Done";
      case "failed":
        return "Failed";
      case "cancelled":
        return "Cancelled";
    }
  }

  function tone(s: UploadState): string {
    switch (s.state) {
      case "completed":
        return "text-ok";
      case "failed":
      case "cancelled":
        return "text-err";
      case "transferring":
        return "text-accent";
      default:
        return "text-muted";
    }
  }
</script>

<div class="flex flex-wrap items-center gap-2">
  <span class="num text-[13px] text-muted">
    {all.length - doneCount} active or queued · {doneCount} finished
    {#if totalRate > 0}· ↑ {speed(totalRate)}{/if}
  </span>
  <button class="btn-ghost ml-auto" disabled={doneCount === 0} onclick={() => karma.clearUploads()}>
    <Icon name="trash" size={14} />Clear finished
  </button>
</div>

{#if groups.length === 0}
  <div class="mt-16 flex flex-col items-center text-center text-muted">
    <Icon name="transfers" size={28} class="mb-3 opacity-60" />
    <p class="text-[15px] text-fg">No uploads yet</p>
    <p class="mt-1 text-[13px]">
      Files others download from your <a class="text-accent hover:underline" href="#/settings">shared folders</a> show
      up here.
    </p>
  </div>
{:else}
  <div class="mt-4 flex flex-col gap-2">
    {#each groups as group (group.username)}
      <article class="card overflow-hidden">
        <div class="flex items-center gap-2 border-b border-line px-3 py-2">
          <Icon name="user" size={14} class="text-muted" />
          <a class="font-medium hover:text-accent" href="#/browse/{encodeURIComponent(group.username)}">{group.username}</a>
          <span class="num text-[12px] text-muted">{group.uploads.length} files</span>
        </div>
        <ul class="bg-surface-2/40">
          {#each group.uploads as u (u.id)}
            {@const s = u.state}
            {@const rate = karma.uploadRates.get(u.id)}
            <li class="grid grid-cols-[1fr_auto] items-center gap-x-3 border-b border-line/60 px-3 py-2 text-[13px] last:border-0 sm:grid-cols-[1fr_10rem_10rem_auto]">
              <span class="min-w-0">
                <span class="block truncate" title={u.path}>{basename(u.path)}</span>
                <span class="block truncate text-[11px] text-muted">{displayPath(dirname(u.path))}</span>
              </span>
              <span class="hidden sm:block">
                {#if s.state === "transferring"}
                  <Progress value={s.size ? s.bytes / s.size : 0} />
                {/if}
              </span>
              <span class="num hidden truncate text-[12px] sm:block {tone(s)}" title={s.state === "failed" ? s.reason : undefined}>
                {#if s.state === "transferring"}
                  {bytes(s.bytes)} / {bytes(s.size)}{rate ? ` · ${speed(rate)}` : ""}
                {:else}
                  {label(s)}{#if s.state === "completed"}&nbsp;· {bytes(s.size)}{/if}{#if s.state === "failed"}: {s.reason}{/if}
                {/if}
              </span>
              <button
                class="icon-btn"
                aria-label="{finished(s) ? 'Remove' : 'Cancel'} {basename(u.path)}"
                title={finished(s) ? "Remove" : "Cancel"}
                onclick={() => karma.removeUpload(u.id)}
              >
                <Icon name="x" size={14} />
              </button>
              <span class="num col-span-2 truncate text-[12px] sm:hidden {tone(s)}">{label(s)}</span>
            </li>
          {/each}
        </ul>
      </article>
    {/each}
  </div>
{/if}

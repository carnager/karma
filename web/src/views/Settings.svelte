<script lang="ts">
  import FolderPicker from "../components/FolderPicker.svelte";
  import Icon from "../components/Icon.svelte";
  import { bytes } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import type { SettingsUpdate } from "../lib/types";

  let picking = $state<"download" | "share" | null>(null);
  let saving = $state(false);
  let error = $state<string | null>(null);

  const settings = $derived(karma.settings);

  async function save(update: SettingsUpdate, done: string) {
    saving = true;
    error = null;
    try {
      await karma.updateSettings(update);
      karma.notify(done);
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      saving = false;
    }
  }

  function pickDownload(path: string) {
    void save({ download_directory: path }, "Download folder saved");
  }

  function pickShares(paths: string[]) {
    void save({ share_directories: paths }, "Shared folders saved");
  }

  /** Where the share picker opens: next to the first shared folder. */
  function shareStart(dirs: string[]): string | undefined {
    const first = dirs[0];
    if (!first) return undefined;
    const cut = first.lastIndexOf("/");
    return cut > 0 ? first.slice(0, cut) : "/";
  }

  function removeShare(path: string) {
    if (!settings) return;
    void save(
      { share_directories: settings.share_directories.filter((d) => d !== path) },
      "Shared folder removed",
    );
  }
</script>

<div class="mx-auto max-w-3xl px-4 py-6">
  <h1 class="text-[17px] font-semibold tracking-tight">Settings</h1>
  <p class="mt-1 text-[13px] text-muted">
    Changes apply at once and are saved to karmad's config file. Folders are on the machine karmad runs on.
  </p>

  {#if error}
    <div class="card mt-4 border-err/30 bg-err-soft px-4 py-3 text-[13px] text-err" role="alert">{error}</div>
  {/if}

  {#if !settings}
    <p class="mt-6 text-[13px] text-muted">Loading…</p>
  {:else}
    <section class="card mt-5 p-4">
      <h2 class="font-medium">Downloads</h2>
      <p class="mt-0.5 text-[13px] text-muted">
        Each download goes into a subfolder named after the folder it came from. Downloads already in the queue
        keep their folder.
      </p>
      <div class="mt-3 flex items-center gap-2">
        <div class="flex min-w-0 flex-1 items-center gap-2 rounded-md border border-line bg-surface-2/50 px-3 py-2">
          <Icon name="folder" size={15} class="text-muted" />
          <span class="truncate-start font-mono text-[12px]" title={settings.download_directory}
            >{"\u200e" + settings.download_directory + "\u200e"}</span
          >
        </div>
        <button class="btn-outline" disabled={saving} onclick={() => (picking = "download")}>Change…</button>
      </div>
    </section>

    <section class="card mt-4 p-4">
      <div class="flex items-start gap-3">
        <div class="flex-1">
          <h2 class="font-medium">Shared folders</h2>
          <p class="mt-0.5 text-[13px] text-muted">What other users can browse and download from you.</p>
        </div>
        <button class="btn-outline" disabled={saving} onclick={() => (picking = "share")}>
          <Icon name="plus" size={14} />Choose folders…
        </button>
      </div>
      {#if settings.sharing_active && karma.shares}
        {@const s = karma.shares}
        <div class="mt-3 flex flex-wrap items-center gap-x-3 gap-y-1 rounded-md bg-surface-2/60 px-3 py-2 text-[13px]">
          {#if s.scanning}
            <span class="size-3.5 animate-spin rounded-full border-2 border-line border-t-accent"></span>
            <span class="num">Scanning… {s.scanned_files.toLocaleString()} files so far</span>
          {:else}
            <span class="num">
              Sharing <strong class="font-medium">{s.files.toLocaleString()}</strong> files in
              {s.folders.toLocaleString()} folders · {bytes(s.size)}
            </span>
          {/if}
          <button class="btn-ghost ml-auto h-7 px-2" disabled={s.scanning} onclick={() => karma.rescanShares()}>
            <Icon name="retry" size={14} />Rescan
          </button>
        </div>
      {/if}
      {#if settings.share_directories.length === 0}
        <p class="mt-3 text-[13px] text-muted">No shared folders.</p>
      {:else}
        <ul class="mt-3 divide-y divide-line rounded-md border border-line">
          {#each settings.share_directories as dir (dir)}
            <li class="flex items-center gap-2 px-3 py-2">
              <Icon name="folder" size={15} class="text-muted" />
              <span class="truncate-start min-w-0 flex-1 font-mono text-[12px]" title={dir}>{"\u200e" + dir + "\u200e"}</span>
              <button class="icon-btn" aria-label="Stop sharing {dir}" title="Remove" disabled={saving} onclick={() => removeShare(dir)}>
                <Icon name="x" size={15} />
              </button>
            </li>
          {/each}
        </ul>
      {/if}
    </section>
  {/if}
</div>

{#if picking === "download" && settings}
  <FolderPicker
    title="Download folder"
    start={settings.download_directory}
    confirm="Use this folder"
    allowNew
    onpick={pickDownload}
    onclose={() => (picking = null)}
  />
{:else if picking === "share" && settings}
  <FolderPicker
    title="Shared folders"
    start={shareStart(settings.share_directories)}
    confirm="Save"
    selected={settings.share_directories}
    onpickmany={pickShares}
    onclose={() => (picking = null)}
  />
{/if}

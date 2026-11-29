<script lang="ts">
  import FolderPicker from "../components/FolderPicker.svelte";
  import Icon from "../components/Icon.svelte";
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

  function pick(path: string) {
    if (!settings) return;
    if (picking === "download") {
      void save({ download_directory: path }, "Download folder saved");
    } else if (picking === "share") {
      if (settings.share_directories.includes(path)) return;
      void save({ share_directories: [...settings.share_directories, path] }, "Shared folder added");
    }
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
          <Icon name="plus" size={14} />Add folder
        </button>
      </div>
      {#if !settings.sharing_active}
        <p class="mt-3 rounded-md bg-warn-soft px-3 py-2 text-[13px] text-warn">
          Karma doesn't share files yet. These folders are saved and will be shared once sharing is built.
        </p>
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

{#if picking && settings}
  <FolderPicker
    title={picking === "download" ? "Download folder" : "Add a shared folder"}
    start={picking === "download" ? settings.download_directory : undefined}
    confirm={picking === "download" ? "Use this folder" : "Share this folder"}
    allowNew={picking === "download"}
    onpick={pick}
    onclose={() => (picking = null)}
  />
{/if}

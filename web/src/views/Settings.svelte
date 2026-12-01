<script lang="ts">
  import FolderPicker from "../components/FolderPicker.svelte";
  import Icon, { type IconName } from "../components/Icon.svelte";
  import { connectionView } from "../lib/connection";
  import { ago, bytes } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import { theme, type Theme } from "../lib/theme.svelte";
  import type { SettingsUpdate } from "../lib/types";

  let picking = $state<"download" | "share" | null>(null);
  let saving = $state(false);
  let error = $state<string | null>(null);

  const settings = $derived(karma.settings);
  const connection = $derived(connectionView(karma.status, karma.socket));

  /** How peers get through the router, in words. */
  const portText = $derived.by(() => {
    const mapping = karma.status?.port_mapping;
    const port = karma.status?.listen_port;
    if (!mapping || !port) return null;
    switch (mapping.state) {
      case "pending":
        return { dot: "bg-warn animate-pulse", title: "Asking the router to open the port…", hint: null };
      case "disabled":
        return {
          dot: "bg-muted",
          title: `Port ${port} isn't opened automatically`,
          hint: `Forward TCP port ${port} to this machine in your router, or others behind one can't reach you.`,
        };
      case "open":
        if (!mapping.reachable) {
          return {
            dot: "bg-warn",
            title: `The router forwards port ${mapping.port}, but something else is in between`,
            hint: "A second router, your provider's network or a VPN. Others behind a router may not reach you.",
          };
        }
        return {
          dot: "bg-ok",
          title: mapping.existing
            ? `Port ${mapping.port} is forwarded in your router`
            : `Port ${mapping.port} was opened in your router`,
          hint: mapping.existing
            ? "The forward was there already; Karma leaves it as it is."
            : `Over ${mapping.method === "upnp" ? "UPnP" : "NAT-PMP"}. Karma closes it again when it quits.`,
        };
      case "closed":
        return {
          dot: "bg-err",
          title:
            mapping.reason === "refused"
              ? "Your router doesn't let this machine open ports"
              : mapping.reason === "taken"
                ? `Port ${port} and those after it are taken in your router`
                : mapping.reason === "no_router"
                  ? "No router that can open ports answered"
                  : `The router didn't open the port: ${mapping.detail}`,
          hint:
            mapping.reason === "refused"
              ? `Allow it for this machine in the router (FRITZ!Box: "Selbstständige Portfreigaben erlauben"), or forward TCP port ${port} by hand.`
              : `Forward TCP port ${port} to this machine in your router if you haven't. Others behind one may not reach you otherwise.`,
        };
    }
  });

  const themes: [Theme, string, IconName][] = [
    ["system", "System", "monitor"],
    ["light", "Light", "sun"],
    ["dark", "Dark", "moon"],
  ];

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

<div class="mx-auto max-w-3xl px-4 py-5 lg:px-8 lg:py-6">
  <h1 class="text-[22px] font-semibold tracking-tight">Settings</h1>
  <p class="mt-1 text-[13px] text-muted">
    Changes apply at once and are saved to karmad's config file. Folders are on the machine karmad runs on.
  </p>

  {#if error}
    <div class="card mt-4 border-err/30 bg-err-soft px-4 py-3 text-[13px] text-err" role="alert">{error}</div>
  {/if}

  <section class="card mt-5 flex flex-wrap items-center gap-3 p-4">
    <div class="min-w-48 flex-1">
      <h2 class="font-medium">Appearance</h2>
      <p class="mt-0.5 text-[13px] text-muted">Only for this browser.</p>
    </div>
    <div class="segmented" role="radiogroup" aria-label="Theme">
      {#each themes as [value, label, icon] (value)}
        <button role="radio" aria-checked={theme.current === value} onclick={() => theme.set(value)}>
          <Icon name={icon} size={14} />{label}
        </button>
      {/each}
    </div>
  </section>

  {#if karma.status}
    {@const status = karma.status}
    <section class="card mt-4 p-4">
      <div class="flex items-center gap-3">
        <div class="min-w-0 flex-1">
          <h2 class="font-medium">Connection</h2>
          <p class="mt-0.5 flex items-center gap-2 text-[13px] text-muted">
            <span class="size-2 shrink-0 rounded-full {connection.dot}"></span>{connection.text}
          </p>
          {#if status.connection.state === "connected" && settings?.sharing_active}
            <p class="mt-0.5 flex items-center gap-2 text-[13px] text-muted">
              <span class="size-2 shrink-0 rounded-full {status.findable ? 'bg-ok' : 'bg-warn animate-pulse'}"></span>
              {status.findable
                ? "Others can find your shares by searching"
                : "Joining the search network; others can't find your shares yet"}
            </p>
          {/if}
        </div>
        {#if connection.canReconnect}
          <button class="btn-outline" onclick={() => karma.reconnect()}>
            <Icon name="plug" size={14} />{connection.action}
          </button>
        {/if}
      </div>
      {#if portText}
        <div class="mt-3 flex flex-wrap items-start gap-3 rounded-md bg-surface-2/60 px-3 py-2.5 text-[13px]">
          <span class="mt-1.5 size-2 shrink-0 rounded-full {portText.dot}"></span>
          <div class="min-w-48 flex-1">
            <p>{portText.title}</p>
            {#if portText.hint}<p class="mt-0.5 text-[12px] text-muted">{portText.hint}</p>{/if}
          </div>
          {#if settings}
            <label class="ml-5 flex shrink-0 cursor-pointer sm:ml-0 items-center gap-2 text-[12px] text-muted">
              <input
                type="checkbox"
                class="accent-[var(--accent)]"
                disabled={saving}
                checked={settings.port_mapping}
                onchange={(e) =>
                  save(
                    { port_mapping: e.currentTarget.checked },
                    e.currentTarget.checked ? "Asking the router to open the port" : "Port opening turned off",
                  )}
              />
              Open automatically
            </label>
          {/if}
        </div>
      {/if}
      {#if connection.detail}<p class="mt-2 text-[13px] text-err">{connection.detail}</p>{/if}
      <dl class="mt-3 grid grid-cols-2 gap-x-4 gap-y-3 text-[13px] sm:grid-cols-4">
        {#each [["Account", status.username], ["Server", status.server], ["Listening on", status.listen_port ? `port ${status.listen_port}` : "–"], ["karmad", status.version]] as [name, value] (name)}
          <div class="min-w-0">
            <dt class="text-[12px] text-muted">{name}</dt>
            <dd class="num truncate" title={value}>{value}</dd>
          </div>
        {/each}
      </dl>
    </section>
  {/if}

  {#if !settings}
    <p class="mt-6 text-[13px] text-muted">Loading…</p>
  {:else}
    <section class="card mt-4 p-4">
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
      <label class="mt-3 flex cursor-pointer items-start gap-2.5 text-[13px]">
        <input
          type="checkbox"
          class="mt-0.5 size-4 accent-[var(--accent)]"
          disabled={saving}
          checked={settings.switch_sources}
          onchange={(e) =>
            save(
              { switch_sources: e.currentTarget.checked },
              e.currentTarget.checked ? "Switching sources turned on" : "Switching sources turned off",
            )}
        />
        <span>
          Switch to someone else when a source keeps you waiting
          <span class="block text-[12px] text-muted">
            After 5 minutes offline, 30 minutes in a queue that doesn't move, or a failure, and only to the very same
            file.
          </span>
        </span>
      </label>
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
              {#if s.scanned_at}<span class="text-muted">· scanned {ago(s.scanned_at, karma.now)}</span>{/if}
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

  <section class="card mt-4 flex flex-wrap items-center gap-3 p-4">
    <div class="min-w-48 flex-1">
      <h2 class="font-medium">This browser</h2>
      <p class="mt-0.5 text-[13px] text-muted">
        Forgets the API token here. karmad keeps running, and
        <code class="font-mono text-[12px]">karmad token --url</code> logs you back in.
      </p>
    </div>
    <button class="btn-outline" onclick={() => karma.logout()}><Icon name="logout" size={14} />Log out</button>
  </section>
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

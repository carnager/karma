<script lang="ts">
  import Avatar from "../components/Avatar.svelte";
  import FolderPicker from "../components/FolderPicker.svelte";
  import Icon, { type IconName } from "../components/Icon.svelte";
  import VpnSettings from "../components/VpnSettings.svelte";
  import { connectionView } from "../lib/connection";
  import { desktop } from "../lib/desktop.svelte";
  import { ago, bytes } from "../lib/format";
  import { karma } from "../lib/store.svelte";
  import { theme, type Theme } from "../lib/theme.svelte";
  import type { SettingsUpdate, Status, Timers } from "../lib/types";

  let picking = $state<"download" | "share" | null>(null);
  let saving = $state(false);
  let error = $state<string | null>(null);
  let showTimers = $state(false);
  let timers = $state.raw<Timers | null>(null);
  let timersSkew = $state(0);
  let timersError = $state<string | null>(null);
  let loadingTimers = $state(false);

  const settings = $derived(karma.settings);
  const connection = $derived(connectionView(karma.status, karma.socket));

  /** The same with a VPN in place of the router. */
  function vpnPortText(mapping: Status["port_mapping"], port: number) {
    switch (mapping.state) {
      case "pending":
        return { dot: "bg-warn animate-pulse", title: "Asking the VPN for a port…", hint: null };
      case "disabled":
        return {
          dot: "bg-muted",
          title: `Karma listens on port ${port} of the VPN`,
          hint: `If your VPN gives you a fixed port, set it below as the port. Without one, others behind a router can't reach you.`,
        };
      case "open":
        return mapping.reachable
          ? {
              dot: "bg-ok",
              title: `The VPN forwards port ${mapping.port}`,
              hint: "Karma keeps it open, and gives it back when it quits.",
            }
          : {
              dot: "bg-warn",
              title: `The VPN forwards port ${mapping.port}, but maybe at another address`,
              hint: "Karma couldn't confirm that it's the address the Soulseek server sees. Others behind a router may not reach you.",
            };
      case "closed":
        return {
          dot: "bg-err",
          title:
            mapping.reason === "refused"
              ? "The VPN doesn't let you open ports"
              : mapping.reason === "no_router"
                ? "The VPN didn't answer when asked for a port"
                : `The VPN didn't open a port: ${mapping.detail}`,
          hint: "Check that your plan, the server and the WireGuard config allow port forwarding (NAT-PMP), and the gateway below.",
        };
    }
  }

  /** How peers get through the router, in words. */
  const portText = $derived.by(() => {
    const mapping = karma.status?.port_mapping;
    const port = karma.status?.listen_port;
    if (!mapping || !port) return null;
    if (karma.status?.vpn) return vpnPortText(mapping, port);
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

  /** A number typed into a settings field, if it's a whole one. */
  function number(event: Event): number | null {
    const input = event.currentTarget as HTMLInputElement;
    const value = input.value.trim() === "" ? 0 : Number(input.value);
    if (Number.isInteger(value) && value >= 0) return value;
    return null;
  }

  async function change(event: Event, now: number, update: (n: number) => SettingsUpdate, done: string) {
    const input = event.currentTarget as HTMLInputElement;
    const n = number(event);
    if (n == null) error = "That has to be a whole number.";
    else await save(update(n), done);
    // What's shown is what counts, also if it was refused.
    if (error) input.value = String(now);
  }

  // --- profile ---

  let description = $state("");
  let picture = $state<string | null>(null);

  // Only what changes here replaces what's being written.
  const savedDescription = $derived(settings?.description ?? "");
  $effect(() => {
    description = savedDescription;
  });

  const hasPicture = $derived(settings?.has_picture ?? false);
  /** Counts changes of the picture. */
  let pictures = $state(0);
  $effect(() => {
    void pictures;
    if (!hasPicture) {
      picture = null;
      return;
    }
    let gone = false;
    let url: string | null = null;
    karma.ownPicture().then(
      (blob) => {
        if (gone) return;
        url = URL.createObjectURL(blob);
        picture = url;
      },
      () => {},
    );
    return () => {
      gone = true;
      if (url) URL.revokeObjectURL(url);
    };
  });

  async function setPicture(file: Blob | null) {
    error = null;
    saving = true;
    try {
      await karma.setOwnPicture(file);
      pictures++;
      karma.notify(file ? "Picture saved" : "Picture removed");
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      saving = false;
    }
  }

  function pickPicture(event: Event & { currentTarget: HTMLInputElement }) {
    const file = event.currentTarget.files?.[0];
    event.currentTarget.value = "";
    if (file) void setPicture(file);
  }

  async function setNotifications(on: boolean) {
    const now = await desktop.set(on);
    if (on && !now) karma.notify("The browser doesn't allow notifications from this page", true);
  }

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

  async function refreshTimers() {
    loadingTimers = true;
    try {
      const snapshot = await karma.loadTimers();
      timers = snapshot;
      timersSkew = snapshot.now - Math.floor(Date.now() / 1000);
      timersError = null;
    } catch (e) {
      timersError = e instanceof Error ? e.message : String(e);
    } finally {
      loadingTimers = false;
    }
  }

  $effect(() => {
    if (!showTimers) return;
    void refreshTimers();
    const id = setInterval(() => void refreshTimers(), 5000);
    return () => clearInterval(id);
  });

  function formatSpan(seconds: number): string {
    const s = Math.max(0, Math.floor(seconds));
    if (s < 60) return `${s}s`;
    const m = Math.floor(s / 60);
    const remS = s % 60;
    if (m < 60) return remS ? `${m}m ${remS}s` : `${m}m`;
    const h = Math.floor(m / 60);
    const remM = m % 60;
    if (h < 24) return remM ? `${h}h ${remM}m` : `${h}h`;
    const d = Math.floor(h / 24);
    const remH = h % 24;
    return remH ? `${d}d ${remH}h` : `${d}d`;
  }

  function countdown(nextAt: number | null | undefined): string {
    if (nextAt == null) return "idle";
    const daemonNow = Math.floor(karma.now / 1000) + timersSkew;
    const left = nextAt - daemonNow;
    return left <= 0 ? "due now" : `in ${formatSpan(left)}`;
  }

  function clockTime(unixSeconds: number | null | undefined): string | undefined {
    if (unixSeconds == null) return undefined;
    return new Date((unixSeconds - timersSkew) * 1000).toLocaleTimeString();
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

  <section class="card mt-4 flex flex-wrap items-center gap-3 p-4">
    <div class="min-w-48 flex-1">
      <h2 class="font-medium">Notifications</h2>
      <p class="mt-0.5 text-[13px] text-muted">
        {desktop.possible
          ? "For messages, finished folders and wishlist finds, while you're looking elsewhere. Only for this browser."
          : "This browser only allows them on https, or on the machine karmad runs on."}
      </p>
    </div>
    <label class="flex cursor-pointer items-center gap-2 text-[13px]">
      <input
        type="checkbox"
        class="size-4 accent-[var(--accent)]"
        disabled={!desktop.possible}
        checked={desktop.on}
        onchange={(e) => {
          const input = e.currentTarget;
          void setNotifications(input.checked).then(() => (input.checked = desktop.on));
        }}
      />
      <Icon name="bell" size={15} />On
    </label>
  </section>

  {#if karma.status}
    {@const status = karma.status}
    <section class="card mt-4 p-4">
      <div class="flex flex-wrap items-center gap-3">
        <div class="min-w-32 flex-1">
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
        {#if connection.action && status.connection.state === "disconnected" && status.connection.retry_in_secs != null}
          <button class="btn-outline" onclick={() => karma.setOnline(false)}>Go offline</button>
        {/if}
        {#if connection.action}
          <button class="btn-outline" onclick={() => karma.setOnline(!connection.online)}>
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
          {#if settings && !(status.vpn && !settings.nat_pmp_gateway)}
            <label class="ml-5 flex shrink-0 cursor-pointer sm:ml-0 items-center gap-2 text-[12px] text-muted">
              <input
                type="checkbox"
                class="accent-[var(--accent)]"
                disabled={saving}
                checked={settings.port_mapping}
                onchange={(e) =>
                  save(
                    { port_mapping: e.currentTarget.checked },
                    e.currentTarget.checked ? `Asking the ${status.vpn ? "VPN" : "router"} to open the port` : "Port opening turned off",
                  )}
              />
              Open automatically
            </label>
          {/if}
        </div>
      {/if}
      {#if connection.detail}<p class="mt-2 text-[13px] text-err">{connection.detail}</p>{/if}
      <dl class="mt-3 grid grid-cols-2 gap-x-4 gap-y-3 text-[13px] sm:grid-cols-4">
        {#each [["Account", status.username], ["Server", status.server], ["karmad", status.version]] as [name, value] (name)}
          <div class="min-w-0">
            <dt class="text-[12px] text-muted">{name}</dt>
            <dd class="num truncate" title={value}>{value}</dd>
          </div>
        {/each}
        {#if settings}
          <div class="min-w-0">
            <dt class="text-[12px] text-muted"><label for="port">Port</label></dt>
            <dd class="mt-0.5">
              <input
                id="port"
                class="input num h-7 w-24"
                type="number"
                min="1024"
                max="65535"
                title="Changing it connects anew"
                disabled={saving}
                value={settings.listen_port}
                onchange={(e) => change(e, settings.listen_port, (n) => ({ listen_port: n }), "Port saved, connecting anew")}
              />
            </dd>
          </div>
        {/if}
      </dl>
      {#if settings && status.listen_port && status.listen_port !== settings.listen_port}
        <p class="mt-2 text-[12px] text-warn">
          Port {settings.listen_port} is taken on this machine; using {status.listen_port} instead.
        </p>
      {/if}
    </section>
  {/if}

  {#if !settings}
    <p class="mt-6 text-[13px] text-muted">Loading…</p>
  {:else}
    <VpnSettings {settings} {saving} {save} />

    <section class="card mt-4 p-4">
      <h2 class="font-medium">Transfers</h2>
      <p class="mt-0.5 text-[13px] text-muted">Changes apply to running transfers too.</p>
      <div class="mt-3 grid grid-cols-2 gap-3 sm:grid-cols-4">
        {#snippet field(label: string, unit: string, value: number, min: number, max: number, update: (n: number) => SettingsUpdate, empty: string)}
          <label class="block text-[12px] text-muted">
            {label}
            <span class="relative mt-1 block">
              <input
                class="input num {unit ? 'pr-11' : ''}"
                type="number"
                {min}
                {max}
                placeholder={empty}
                disabled={saving}
                value={value || min ? value : ""}
                onchange={(e) => change(e, value, update, "Saved")}
              />
              {#if unit}
                <span class="pointer-events-none absolute top-1/2 right-2.5 -translate-y-1/2 text-[12px]">{unit}</span>
              {/if}
            </span>
          </label>
        {/snippet}
        {@render field("Download limit", "KB/s", settings.download_limit, 0, 10_000_000, (n) => ({ download_limit: n }), "None")}
        {@render field("Upload limit", "KB/s", settings.upload_limit, 0, 10_000_000, (n) => ({ upload_limit: n }), "None")}
        {@render field("Downloads at once", "", settings.max_active_downloads, 1, 1000, (n) => ({ max_active_downloads: n }), "")}
        {@render field("Uploads at once", "", settings.upload_slots, 0, 100, (n) => ({ upload_slots: n }), "0")}
      </div>
    </section>

    <section class="card mt-4 p-4">
      <h2 class="font-medium">Profile</h2>
      <p class="mt-0.5 text-[13px] text-muted">What others see when they look you up.</p>
      <div class="mt-3 flex flex-wrap items-start gap-4">
        <div class="flex flex-col items-center gap-2">
          <Avatar username={karma.status?.username ?? ""} src={picture} size={72} />
          <label class="btn-outline h-7 cursor-pointer px-2 text-[12px] focus-within:outline-2 focus-within:outline-accent">
            Picture…
            <input class="sr-only" type="file" accept="image/png,image/jpeg,image/gif,image/webp" disabled={saving} onchange={pickPicture} />
          </label>
          {#if settings.has_picture}
            <button class="btn-ghost h-6 px-2 text-[12px]" disabled={saving} onclick={() => setPicture(null)}>Remove</button>
          {/if}
        </div>
        <form
          class="flex min-w-56 flex-1 flex-col gap-2"
          onsubmit={(e) => (e.preventDefault(), void save({ description }, "Profile saved"))}
        >
          <textarea
            class="input h-28 resize-y py-2 leading-relaxed"
            placeholder="Say something about yourself"
            aria-label="Profile text"
            maxlength="4000"
            bind:value={description}
          ></textarea>
          <button class="btn-primary self-end" disabled={saving || description.trim() === settings.description}>Save</button>
        </form>
      </div>
    </section>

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
          <p class="mt-0.5 text-[13px] text-muted">What other users can browse and download from you. New files are noticed by themselves.</p>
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

  <details class="card mt-4 p-4" bind:open={showTimers}>
    <summary class="flex cursor-pointer list-none items-center gap-2 select-none [&::-webkit-details-marker]:hidden">
      <Icon name="chevron" size={15} class="text-muted transition-transform {showTimers ? 'rotate-90' : ''}" />
      <div class="min-w-0 flex-1">
        <span class="font-medium">Under the hood</span>
        <span class="ml-2 text-[12px] text-muted">Scheduled timers &amp; wishlist rotation</span>
      </div>
    </summary>

    {#if showTimers}
      <div class="mt-4 space-y-4 border-t border-line pt-4">
        <div class="flex items-center justify-between gap-2">
          <h3 class="text-[12px] font-medium tracking-wide text-muted uppercase">Background timers</h3>
          <button
            type="button"
            class="btn-ghost h-7 px-2 text-[12px]"
            disabled={loadingTimers}
            onclick={() => refreshTimers()}
          >
            <Icon name="retry" size={13} />Refresh
          </button>
        </div>

        {#if timersError}
          <p class="text-[13px] text-err">{timersError}</p>
        {:else if !timers}
          <p class="text-[13px] text-muted">Loading timers…</p>
        {:else}
          <ul class="divide-y divide-line rounded-md border border-line">
            {#each timers.timers as t (t.id)}
              <li class="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2 text-[13px]">
                <div class="min-w-40 flex-1">
                  <span class="font-medium">{t.name}</span>
                  <span class="block truncate text-[12px] text-muted" title={t.detail}>{t.detail}</span>
                </div>
                {#if t.interval_secs != null}
                  <span class="num font-mono text-[12px] text-muted">every {formatSpan(t.interval_secs)}</span>
                {/if}
                <span
                  class="num min-w-22 text-right font-mono text-[12px] {t.next_at != null ? 'text-fg' : 'text-muted'}"
                  title={clockTime(t.next_at)}
                >
                  {countdown(t.next_at)}
                </span>
              </li>
            {/each}
          </ul>

          <div>
            <div class="flex flex-wrap items-baseline justify-between gap-2">
              <h3 class="text-[12px] font-medium tracking-wide text-muted uppercase">Wishlist rotation</h3>
              <p class="num font-mono text-[12px] text-muted">
                every {formatSpan(timers.wishlist_interval_secs)} ({timers.wishlist_interval_from_server ? "server" : "default"})
                · {timers.active_wishes} active{#if timers.paused_wishes > 0} · {timers.paused_wishes} paused{/if}{#if timers.active_wishes > 1}
                  · cycle {formatSpan(timers.active_wishes * timers.wishlist_interval_secs)}
                {/if}
              </p>
            </div>

            {#if timers.upcoming_wishes.length === 0}
              <p class="mt-2 text-[13px] text-muted">
                {timers.paused_wishes > 0 ? "All wishlist entries are paused." : "Nothing on the wishlist."}
              </p>
            {:else}
              <ol class="mt-2 divide-y divide-line rounded-md border border-line text-[13px]">
                {#each timers.upcoming_wishes as w, i (w.id)}
                  <li class="flex items-center gap-2.5 px-3 py-1.5">
                    <span class="num w-5 shrink-0 font-mono text-[12px] text-muted">{i + 1}.</span>
                    <a class="min-w-0 flex-1 truncate hover:text-accent" href="#/wishlist/{w.id}" title={w.query}>
                      {w.query}
                    </a>
                    <span class="num hidden shrink-0 text-[12px] text-muted sm:inline">
                      {w.searched_at != null ? ago(w.searched_at, karma.now) : "never"}
                    </span>
                    <span
                      class="num shrink-0 font-mono text-[12px] {w.next_at != null ? 'text-fg' : 'text-muted'}"
                      title={clockTime(w.next_at)}
                    >
                      {countdown(w.next_at)}
                    </span>
                  </li>
                {/each}
              </ol>
              {#if timers.active_wishes > timers.upcoming_wishes.length}
                <p class="num mt-1.5 text-[12px] text-muted">
                  +{timers.active_wishes - timers.upcoming_wishes.length} more active in rotation
                </p>
              {/if}
            {/if}
          </div>
        {/if}
      </div>
    {/if}
  </details>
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

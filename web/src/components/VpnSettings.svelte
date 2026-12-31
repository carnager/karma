<script lang="ts">
  import { karma } from "../lib/store.svelte";
  import type { Settings, SettingsUpdate, VpnSetup } from "../lib/types";
  import Icon from "./Icon.svelte";

  let {
    settings,
    saving,
    save,
  }: {
    settings: Settings;
    saving: boolean;
    save: (update: SettingsUpdate, done: string) => Promise<void>;
  } = $props();

  let interfaces = $state<string[]>([]);
  /** VPNs Karma made, up or not. */
  let vpns = $state<string[]>([]);
  let known = $state(false);
  let setup = $state<VpnSetup | null>(null);
  let busy = $state(false);
  let error = $state<string | null>(null);

  const current = $derived(settings.interface ?? "");
  const down = $derived(
    [...new Set([...vpns, ...(current ? [current] : [])])].filter((name) => !interfaces.includes(name)),
  );
  const startable = $derived(vpns.includes(current) && down.includes(current));
  const unused = $derived(vpns.filter((name) => name !== current));
  const connected = $derived(karma.status?.connection.state === "connected");

  function refresh() {
    karma.networkInterfaces().then(
      (found) => {
        ({ interfaces, vpns } = found);
        known = true;
      },
      () => {},
    );
  }

  // Interfaces come and go, most likely along with our connection.
  $effect(() => {
    void connected;
    refresh();
    const timer = setInterval(() => {
      if (document.visibilityState === "visible" && !busy) refresh();
    }, 5000);
    return () => clearInterval(timer);
  });

  // The commands have done their work once we're back online.
  let wentDown = false;
  $effect(() => {
    if (!connected) wentDown = true;
    else if (wentDown) {
      wentDown = false;
      setup = null;
    }
  });

  async function pick(event: Event & { currentTarget: HTMLSelectElement }) {
    const select = event.currentTarget;
    const chosen = select.value;
    setup = null;
    // Without a VPN, its gateway makes no sense.
    const update: SettingsUpdate = chosen ? { interface: chosen } : { interface: "", nat_pmp_gateway: "" };
    await save(update, chosen ? `Using only ${chosen}, connecting anew` : "VPN turned off, connecting anew");
    select.value = settings.interface ?? "";
  }

  async function setGateway(event: Event & { currentTarget: HTMLInputElement }) {
    const input = event.currentTarget;
    await save({ nat_pmp_gateway: input.value.trim() }, "Gateway saved, connecting anew");
    input.value = settings.nat_pmp_gateway ?? "";
  }

  async function importConfig(event: Event & { currentTarget: HTMLInputElement }) {
    const file = event.currentTarget.files?.[0];
    event.currentTarget.value = "";
    if (!file) return;
    error = null;
    setup = null;
    if (file.size > 65536) {
      error = "That's too big for a WireGuard config.";
      return;
    }
    wentDown = false;
    await run(async () => {
      const made = await karma.setUpVpn(await file.text());
      if (made.commands.length === 0) karma.notify(`The VPN ${made.interface} is up`);
      if (made.commands.length || made.notes.length) setup = made;
    });
  }

  async function run(work: () => Promise<void>) {
    busy = true;
    error = null;
    try {
      await work();
    } catch (e) {
      error = e instanceof Error ? e.message : String(e);
    } finally {
      busy = false;
      refresh();
    }
  }

  async function copy(text: string) {
    try {
      await navigator.clipboard.writeText(text);
      karma.notify("Copied");
    } catch {
      karma.notify("The browser doesn't allow copying from this page; select the text instead", true);
    }
  }
</script>

<section class="card mt-4 p-4">
  <div class="flex flex-wrap items-start gap-3">
    <div class="min-w-48 flex-1">
      <h2 class="font-medium">VPN</h2>
      <p class="mt-0.5 text-[13px] text-muted">
        Karma uses Soulseek only over the VPN, and stays offline while it's down. Nothing else on the machine is affected.
      </p>
    </div>
    <label class="btn-outline cursor-pointer focus-within:outline-2 focus-within:outline-accent">
      <Icon name="file" size={14} />Import WireGuard config…
      <input class="sr-only" type="file" accept=".conf,text/plain" disabled={saving || busy} onchange={importConfig} />
    </label>
  </div>

  <div class="mt-3 grid gap-3 sm:grid-cols-2">
    <label class="block text-[12px] text-muted">
      Network interface
      <select class="input mt-1" disabled={saving || busy} value={current} onfocus={refresh} onchange={pick}>
        <option value="">None, the normal connection</option>
        {#each interfaces as name (name)}<option value={name}>{name}</option>{/each}
        {#each down as name (name)}<option value={name}>{name}{known ? " (not up)" : ""}</option>{/each}
      </select>
    </label>
    {#if current || settings.nat_pmp_gateway}
      <label class="block text-[12px] text-muted">
        Gateway to ask for a port
        <input
          class="input num mt-1"
          placeholder="None"
          disabled={saving || busy}
          value={settings.nat_pmp_gateway ?? ""}
          onchange={setGateway}
        />
        <span class="mt-1 block">10.2.0.1 for Proton VPN. Leave it empty if your VPN gives you a fixed port.</span>
      </label>
    {/if}
  </div>

  {#if startable}
    <p class="mt-3 flex flex-wrap items-center gap-2 text-[13px]">
      The VPN {current} isn't up.
      <button class="btn-outline h-7 px-2 text-[12px]" disabled={saving || busy} onclick={() => run(() => karma.startVpn(current))}>
        Start
      </button>
    </p>
  {/if}
  {#each unused as name (name)}
    <p class="mt-3 flex flex-wrap items-center gap-2 text-[13px] text-muted">
      Karma set up the VPN {name}, but doesn't use it.
      <button class="btn-outline h-7 px-2 text-[12px]" disabled={saving || busy} onclick={() => run(() => karma.removeVpn(name))}>
        Remove
      </button>
    </p>
  {/each}

  {#if error}<p class="mt-3 text-[13px] text-err" role="alert">{error}</p>{/if}

  {#if setup}
    {@const commands = setup.commands.join("\n")}
    <div class="mt-3 rounded-md bg-surface-2/60 px-3 py-2.5 text-[13px]" role="status">
      {#if commands}
        <p>
          <strong class="font-medium">One step left:</strong> starting the VPN needs root. Run this in a terminal on the
          machine karmad runs on. Karma connects by itself a few seconds later.
        </p>
        <pre class="mt-2 overflow-x-auto rounded-md border border-line bg-surface px-3 py-2 font-mono text-[12px] select-all">{commands}</pre>
        <button class="btn-outline mt-2 h-7 px-2 text-[12px]" onclick={() => copy(commands)}>Copy</button>
      {/if}
      {#each setup.notes as note (note)}
        <p class="text-[12px] text-warn not-first:mt-2">{note}</p>
      {/each}
    </div>
  {/if}
</section>

<script lang="ts">
  import { ApiError, configure, request } from "../lib/api";
  import { karma } from "../lib/store.svelte";

  let token = $state("");
  let error = $state<string | null>(null);
  let checking = $state(false);

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    const candidate = token.trim();
    if (!candidate) return;
    checking = true;
    error = null;
    configure(candidate, () => {});
    try {
      await request("GET", "/status");
      karma.login(candidate);
    } catch (e) {
      configure(null, () => {});
      error =
        e instanceof ApiError && e.status === 401
          ? "That token doesn't match. Copy it again from `karmad token`."
          : `Can't reach karmad: ${e instanceof Error ? e.message : e}`;
    } finally {
      checking = false;
    }
  }
</script>

<main class="flex min-h-screen items-center justify-center px-4">
  <form class="card w-full max-w-sm p-7 shadow-sm" onsubmit={submit}>
    <div class="mb-5 flex items-center gap-2.5">
      <img src="/favicon.svg" alt="" class="size-9" />
      <h1 class="text-[20px] font-semibold tracking-tight">Karma</h1>
    </div>
    <p class="mb-4 text-[13px] leading-relaxed text-muted">
      Open the link from <code class="rounded bg-surface-2 px-1 py-0.5 font-mono text-[12px] text-fg"
        >karmad token --url</code
      >, or paste the token from
      <code class="rounded bg-surface-2 px-1 py-0.5 font-mono text-[12px] text-fg">karmad token</code>.
    </p>
    <label class="mb-1.5 block text-[12px] font-medium text-muted" for="token">Token</label>
    <!-- svelte-ignore a11y_autofocus -->
    <input
      id="token"
      class="input font-mono"
      type="password"
      autocomplete="current-password"
      autofocus
      bind:value={token}
    />
    {#if error}
      <p class="mt-2 text-[13px] text-err">{error}</p>
    {/if}
    <button class="btn-primary mt-4 w-full" disabled={checking || !token.trim()}>
      {checking ? "Checking…" : "Log in"}
    </button>
  </form>
</main>

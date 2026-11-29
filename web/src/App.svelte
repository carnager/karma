<script lang="ts">
  import Header from "./components/Header.svelte";
  import Notice from "./components/Notice.svelte";
  import { karma } from "./lib/store.svelte";
  import Browse from "./views/Browse.svelte";
  import Login from "./views/Login.svelte";
  import Search from "./views/Search.svelte";
  import Settings from "./views/Settings.svelte";
  import Transfers from "./views/Transfers.svelte";

  interface Route {
    view: "search" | "transfers" | "browse" | "settings";
    arg: string | null;
  }

  function parse(hash: string): Route {
    const [, view, arg] = hash.replace(/^#\/?/, "").match(/^([^/]*)\/?(.*)$/) ?? [];
    const decoded = arg ? decodeURIComponent(arg) : null;
    if (view === "transfers") return { view, arg: arg === "uploads" ? "uploads" : null };
    if (view === "settings") return { view, arg: null };
    if (view === "browse") return { view, arg: decoded };
    return { view: "search", arg: decoded };
  }

  let route = $state(parse(location.hash));

  $effect(() => {
    if (karma.token) void karma.start();
  });

  const searchId = $derived(route.view === "search" && route.arg ? Number(route.arg) : null);
</script>

<svelte:window onhashchange={() => (route = parse(location.hash))} />

{#if !karma.token}
  <Login />
{:else}
  <Header view={route.view} />
  <main>
    {#if route.view === "transfers"}
      <Transfers tab={route.arg === "uploads" ? "uploads" : "downloads"} />
    {:else if route.view === "settings"}
      <Settings />
    {:else if route.view === "browse"}
      <Browse username={route.arg} />
    {:else}
      <Search {searchId} />
    {/if}
  </main>
{/if}
<Notice />

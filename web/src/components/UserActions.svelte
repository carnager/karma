<script lang="ts">
  // What we keep about a user: buddy, priority, blocked.
  import { karma } from "../lib/store.svelte";
  import Icon from "./Icon.svelte";

  let { username }: { username: string } = $props();

  const user = $derived(karma.users.get(username));
  const own = $derived(username === karma.status?.username);
  let confirming = $state(false);

  function block() {
    if (!user?.blocked && !confirming) {
      confirming = true;
      return;
    }
    confirming = false;
    void karma.updateUser(username, { blocked: !user?.blocked });
  }
</script>

{#if !own}
  <button
    class="icon-btn {user?.buddy ? 'text-accent' : ''}"
    aria-pressed={!!user?.buddy}
    aria-label="Buddy"
    title={user?.buddy ? "Remove from buddies" : "Add to buddies"}
    onclick={() => karma.updateUser(username, { buddy: !user?.buddy })}
  >
    <Icon name={user?.buddy ? "check" : "userplus"} size={15} />
  </button>
  <button
    class="icon-btn {user?.preferred ? 'text-accent' : ''}"
    aria-pressed={!!user?.preferred}
    aria-label="Priority"
    title={user?.preferred ? "Their uploads come first. Click to stop that" : "Serve their uploads first"}
    onclick={() => karma.updateUser(username, { preferred: !user?.preferred })}
  >
    <Icon name="priority" size={15} />
  </button>
  <button
    class={confirming || user?.blocked ? "btn h-7 bg-err-soft px-2 text-err" : "icon-btn"}
    aria-pressed={!!user?.blocked}
    aria-label={user?.blocked ? "Unblock" : "Block"}
    title={user?.blocked ? "Unblock" : "Block: they see and get nothing of yours, and you don't hear from them"}
    onclick={block}
    onblur={() => (confirming = false)}
  >
    <Icon name="block" size={15} />{#if user?.blocked}Blocked{:else if confirming}Block?{/if}
  </button>
{/if}

<script lang="ts">
  // "⚙ N claimed" in every tab's status bar while MCP clients hold sessions
  // (claim_session / acquire_local / a Claude Code tab): the list, each with
  // Release, and Release all. Releasing takes the session back: the client's next
  // command there fails with "session reclaimed by user".
  import { claimsLive } from "./claims.svelte";
  import { isHeld, sinceText } from "./claims";
  import { mcpClaimRelease } from "./api";

  const held = $derived(claimsLive.list.filter(isHeld));
  const releasable = $derived(held.filter((c) => !c.own_tab));
  let open = $state(false);
  let el: HTMLElement | undefined = $state();
  function onWindowClick(e: MouseEvent) {
    if (open && el && !el.contains(e.target as Node)) open = false;
  }
  const title = (s: string) => claimsLive.titles[s] ?? `session ${s.slice(0, 8)}`;
</script>

<svelte:window onclick={onWindowClick} />

{#if held.length}
  <span class="wrap" bind:this={el}>
    <button type="button" class="chip claims" class:on={open} onclick={() => (open = !open)}
      title="Sessions MCP clients hold right now">⚙ {held.length} claimed</button>
    {#if open}
      <div class="pop" role="dialog" aria-label="Claimed sessions">
        {#each held as c (c.session)}
          <div class="r">
            <button type="button" class="link" onclick={() => { claimsLive.show?.(c.session); open = false; }} title="Show this tab">{title(c.session)}</button>
            <span class="dim">{c.client}{c.label ? ` · ${c.label}` : ""} · since {sinceText(c.since)}</span>
            <span class="grow"></span>
            {#if c.own_tab}<span class="dim" title="A Claude Code session's own tab: it ends with the session">own tab</span>
            {:else}<button type="button" onclick={() => mcpClaimRelease(c.session).catch(() => {})}>Release</button>{/if}
          </div>
        {/each}
        {#if releasable.length > 1}
          <div class="foot"><button type="button" onclick={() => { mcpClaimRelease().catch(() => {}); open = false; }}>Release all</button></div>
        {/if}
      </div>
    {/if}
  </span>
{/if}

<style>
  .wrap { position: relative; }
  .chip.claims { border-color: var(--mcp); }
  .pop { position: absolute; bottom: calc(100% + 6px); left: 0; z-index: 20; width: min(460px, 90vw); max-height: 60vh; overflow: auto;
    background: var(--bg-raised); border: 1px solid var(--line); border-radius: 6px; padding: 6px 8px; display: flex; flex-direction: column; gap: 4px;
    font-size: 11px; color: var(--fg); box-shadow: 0 6px 20px var(--shadow); }
  .r { display: flex; align-items: center; gap: 6px; padding: 2px 0; border-bottom: 1px solid var(--line); }
  .link { background: none; border: 0; padding: 0; color: var(--fg); font-weight: 600; cursor: pointer; text-decoration: underline; }
  .grow { flex: 1; }
  .dim { color: var(--fg-dim); }
  .foot { display: flex; justify-content: flex-end; padding-top: 2px; }
  button { font-size: 11px; padding: 1px 8px; }
</style>

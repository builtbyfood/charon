<script lang="ts">
  // The MCP bar across the top of a pane. Two forms, one component for terminal
  // and desktop tabs:
  // - a session an MCP client holds (claim_session / acquire_local / a Claude
  //   Code tab's own session): a persistent bar in the pane's flow, "In use by
  //   Claude Code · <label> · since 14:02 · Release", with the running call
  //   (spinner, tool, what) on its right. In the flow because a claim lasts: the
  //   terminal is resized once when it starts and once when it ends;
  // - otherwise, while an agent's call runs (and its result for 2 s, fading): a
  //   bar hung over the top of the pane, so the PTY / remote desktop is not
  //   resized twice per call.
  // Solid violet; text passes 4.5:1 (themes.test.ts).
  import { mcpLive, activityOf } from "./mcplive.svelte";
  import { claimOf } from "./claims.svelte";
  import { barState, fmtMs, outcome } from "./mcpactivity";
  import { claimText, isHeld } from "./claims";
  import { mcpClaimRelease } from "./api";

  let { session }: { session: string | null | undefined } = $props();

  const bar = $derived(barState(activityOf(session), mcpLive.now));
  const claim = $derived(claimOf(session));
  const held = $derived(isHeld(claim) ? claim : null);
</script>

{#if held}
  <div class="mcpbar held" role="status" aria-live="polite">
    {#if bar?.kind === "run"}<span class="spin" aria-hidden="true"></span>{:else}<span class="mark" aria-hidden="true">⚙</span>{/if}
    <b>{claimText(held)}</b>
    {#if bar?.kind === "run"}
      <span class="sep">·</span><b>{bar.call.tool}</b>
      {#if bar.call.subject}<span class="sep">·</span><span class="subj mono" title={bar.call.subject}>{bar.call.subject}</span>{/if}
    {/if}
    <span class="grow"></span>
    {#if bar?.kind === "run"}
      <span class="st">{bar.call.waiting ? "waiting for your approval" : "running"} {fmtMs(bar.elapsed)}</span>
    {:else if bar?.kind === "done"}
      <span class="st">{bar.call.tool}: {outcome(bar.call)} · {fmtMs(bar.call.duration_ms)}</span>
    {/if}
    {#if !held.own_tab}
      <button type="button" onclick={() => mcpClaimRelease(held.session).catch(() => {})}
        title="Take the session back: {held.client}'s next command here fails with 'session reclaimed by user'">Release</button>
    {/if}
  </div>
{:else}
  <div class="slot">
    {#if bar}
      {#key bar.kind === "done" ? bar.call.at : -1}
        <div class="mcpbar float" class:done={bar.kind === "done"} role="status" aria-live="polite">
          {#if bar.kind === "run"}<span class="spin" aria-hidden="true"></span>{:else}<span class="mark" aria-hidden="true">{bar.call.ok ? "✓" : "✕"}</span>{/if}
          <b>⚙ MCP</b>
          {#if bar.call.client}<span class="sep">·</span><span>{bar.call.client}</span>{/if}
          <span class="sep">·</span><b>{bar.call.tool}</b>
          {#if bar.call.subject}<span class="sep">·</span><span class="subj mono" title={bar.call.subject}>{bar.call.subject}</span>{/if}
          <span class="grow"></span>
          {#if bar.kind === "run"}
            <span class="st">{bar.call.waiting ? "waiting for your approval" : "running"} {fmtMs(bar.elapsed)}{bar.more ? ` · +${bar.more} more` : ""}</span>
          {:else}
            <span class="st">{outcome(bar.call)} · {fmtMs(bar.call.duration_ms)}</span>
          {/if}
        </div>
      {/key}
    {/if}
  </div>
{/if}

<style>
  /* Zero-height anchor in the pane's flow: the per-call bar hangs from it over the content. */
  .slot { position: relative; height: 0; z-index: 6; }
  .mcpbar { display: flex; align-items: center; gap: 6px; padding: 3px 10px; background: var(--mcp); color: var(--on-mcp);
    font-size: 12px; line-height: 16px; white-space: nowrap; overflow: hidden; flex: none; }
  .mcpbar.float { position: absolute; top: 0; left: 0; right: 0; box-shadow: 0 2px 6px var(--shadow); }
  .mcpbar.done { animation: fade 2s ease-in forwards; }
  @keyframes fade { 0%, 60% { opacity: 1; } 100% { opacity: 0; } }
  .mcpbar button { flex: none; font-size: 11px; padding: 0 8px; color: var(--on-mcp); background: transparent; border: 1px solid var(--on-mcp); border-radius: 3px; }
  .mcpbar button:hover { background: var(--on-mcp); color: var(--mcp); }
  .sep { font-weight: 700; }
  .subj { overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  .mono { font-family: var(--font-mono); }
  .grow { flex: 1; }
  .st { flex: none; font-variant-numeric: tabular-nums; }
  .spin { width: 10px; height: 10px; flex: none; border: 2px solid var(--on-mcp); border-right-color: transparent; border-radius: 50%;
    animation: spin .8s linear infinite; }
  @keyframes spin { to { transform: rotate(360deg); } }
  @media (prefers-reduced-motion: reduce) { .spin { animation-duration: 3s; } }
</style>

<script lang="ts">
  // The MCP activity bar across the top of a pane while an agent's call runs on
  // this session (run_command, open_forward, desktop_*, …), then its result for
  // 2 s, fading. One component for terminal and desktop tabs. It overlays the
  // pane's top edge instead of pushing it down, so the PTY / remote desktop is
  // not resized twice per call. Solid violet; text passes 4.5:1 (themes.test.ts).
  import { mcpLive, activityOf } from "./mcplive.svelte";
  import { barState, fmtMs, outcome } from "./mcpactivity";

  let { session }: { session: string | null | undefined } = $props();

  const bar = $derived(barState(activityOf(session), mcpLive.now));
</script>

<div class="slot">
  {#if bar}
    {#key bar.kind === "done" ? bar.call.at : -1}
      <div class="mcpbar" class:done={bar.kind === "done"} class:bad={bar.kind === "done" && !bar.call.ok} role="status" aria-live="polite">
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

<style>
  /* Zero-height anchor in the pane's flow: the bar hangs from it over the content. */
  .slot { position: relative; height: 0; z-index: 6; }
  .mcpbar { position: absolute; top: 0; left: 0; right: 0; display: flex; align-items: center; gap: 6px;
    padding: 3px 10px; background: var(--mcp); color: var(--on-mcp); font-size: 12px; line-height: 16px;
    white-space: nowrap; overflow: hidden; box-shadow: 0 2px 6px var(--shadow); }
  .mcpbar.done { animation: fade 2s ease-in forwards; }
  .mcpbar.bad .mark { font-weight: 700; }
  @keyframes fade { 0%, 60% { opacity: 1; } 100% { opacity: 0; } }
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

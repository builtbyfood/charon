<script lang="ts">
  // "mcp" chip in a tab's status bar: this session's last MCP calls (time, tool,
  // what was asked, tier decision, duration, outcome), so what an agent just did
  // can be read after the activity bar has faded. Shown once an agent has touched
  // the session. Records only what data/mcp.log does, never output.
  import { mcpLive, activityOf } from "./mcplive.svelte";
  import { busy, decisionText, fmtMs, outcome, RECENT_MAX } from "./mcpactivity";

  let { session }: { session: string | null | undefined } = $props();

  const a = $derived(activityOf(session));
  let open = $state(false);
  let el: HTMLElement | undefined = $state();

  const when = (t: number) => new Date(t).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  function onWindowClick(e: MouseEvent) {
    if (open && el && !el.contains(e.target as Node)) open = false;
  }
</script>

<svelte:window onclick={onWindowClick} />

{#if a && (a.inflight.length || a.recent.length)}
  <span class="wrap" bind:this={el}>
    <button type="button" class="chip mcp" class:on={open} class:busy={busy(a)} onclick={() => (open = !open)}
      title="MCP calls on this session (last {RECENT_MAX})">
      {#if busy(a)}<span class="pdot" aria-hidden="true"></span>{/if}mcp {a.recent.length + a.inflight.length}
    </button>
    {#if open}
      <div class="pop" role="dialog" aria-label="MCP calls on this session">
        <div class="hd dim">Last {RECENT_MAX} MCP calls on this session, newest first. What was asked, never output.</div>
        {#each a.inflight as f, i (f.since + f.tool + i)}
          <div class="r run">
            <span class="t">{when(f.since)}</span><b>{f.tool}</b>
            <span class="grow"></span>
            <span class="st">{f.waiting ? "waiting for your approval" : "running"} {fmtMs(mcpLive.now - f.since)}</span>
            {#if f.subject}<div class="subj mono" title={f.subject}>{f.subject}</div>{/if}
          </div>
        {/each}
        {#each a.recent as d, i (d.at + d.tool + i)}
          <div class="r" class:bad={!d.ok}>
            <span class="t">{when(d.at - d.duration_ms)}</span><b>{d.tool}</b>
            <span class="dim">{decisionText(d)}</span>
            <span class="grow"></span>
            <span class="st">{outcome(d)} · {fmtMs(d.duration_ms)}</span>
            {#if d.subject}<div class="subj mono" title={d.subject}>{d.subject}</div>{/if}
            {#if d.error}<div class="subj why" title={d.error}>{d.error}</div>{/if}
          </div>
        {/each}
      </div>
    {/if}
  </span>
{/if}

<style>
  .wrap { position: relative; }
  .chip.mcp { display: inline-flex; align-items: center; gap: 4px; }
  .chip.mcp.busy { border-color: var(--mcp); }
  .pdot { width: 7px; height: 7px; border-radius: 50%; background: var(--mcp); animation: pulse 1s ease-in-out infinite; }
  @keyframes pulse { 50% { opacity: .35; } }
  .pop { position: absolute; bottom: calc(100% + 6px); left: 0; z-index: 20; width: min(520px, 90vw); max-height: 60vh; overflow: auto;
    background: var(--bg-raised); border: 1px solid var(--line); border-radius: 6px; padding: 6px 8px; display: flex; flex-direction: column; gap: 4px;
    font-size: 11px; color: var(--fg); box-shadow: 0 6px 20px var(--shadow); }
  .hd { padding-bottom: 2px; border-bottom: 1px solid var(--line); }
  .r { display: flex; flex-wrap: wrap; align-items: baseline; gap: 6px; padding: 2px 0; border-bottom: 1px solid var(--line); }
  .t { color: var(--fg-dim); font-variant-numeric: tabular-nums; }
  .grow { flex: 1; }
  .st { color: var(--fg-dim); }
  .r.run .st { color: var(--fg); font-weight: 600; }
  .r.bad .st, .why { color: var(--danger); }
  .subj { flex-basis: 100%; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; color: var(--fg-dim); padding-left: 2px; }
  .mono { font-family: var(--font-mono); }
  .dim { color: var(--fg-dim); }
</style>

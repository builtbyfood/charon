<script lang="ts">
  // Settings → MCP: enable/disable the server, its port, show/regenerate the token, copy
  // a client config, and watch the live call log with tier decisions.
  import { onMount, onDestroy } from "svelte";
  import { writeText, mcpStatus, mcpSetEnabled, mcpRegenToken, mcpSetPort, mcpRetryPort, mcpNewTokenAtStart, mcpConfig, mcpLog, onMcpRunning, type McpStatus, type McpLogLine } from "./api";
  import { busyText, parsePort, tokenLasts } from "./mcpport";

  let { localTier = "read", onlocaltier, onclose }: {
    /** MCP tier of the bare Local tab (profile local.mcp_tier); App owns the profile and saves it. */
    localTier?: string;
    onlocaltier?: (tier: string) => void;
    onclose: () => void;
  } = $props();
  const TIERS = ["read", "exec-approve", "trusted"];

  let status = $state<McpStatus | null>(null);
  let showToken = $state(false);
  let busy = $state(false);
  let error = $state("");
  let copied = $state("");
  let log = $state<McpLogLine[]>([]);
  let timer: ReturnType<typeof setInterval> | undefined;
  /** The port field; null = not edited, it shows the saved port. */
  let portText = $state<string | null>(null);
  /** Port or token changed while this is open. */
  let changed = $state(false);
  let unlisten: (() => void) | undefined;
  let gone = false;

  onMount(async () => {
    try { status = await mcpStatus(); } catch (e) { error = String(e); }
    // The server may still be starting (it waits for its port).
    const un = await onMcpRunning(async () => { if (!busy) try { status = await mcpStatus(); } catch { /* the next one */ } });
    if (gone) un(); else unlisten = un;
    refreshLog();
    timer = setInterval(refreshLog, 1500);
  });
  onDestroy(() => { gone = true; clearInterval(timer); unlisten?.(); });

  async function refreshLog() { try { log = await mcpLog(100); } catch { /* ignore */ } }

  async function run(what: () => Promise<McpStatus>) {
    busy = true; error = "";
    const old = status;
    try { status = await what(); }
    catch (e) { error = String(e); try { status = await mcpStatus(); } catch { /* keep what we had */ } }
    finally { busy = false; }
    if (old?.saved_port && status && (old.saved_port !== status.saved_port || old.token !== status.token)) changed = true;
  }
  const toggle = () => { if (status) run(() => mcpSetEnabled(!status!.enabled)); };
  const regen = () => run(mcpRegenToken);
  async function setPort() {
    const p = parsePort(portText ?? "");
    if ("error" in p) { error = p.error; return; }
    await run(() => mcpSetPort(p.port));
    if (!error) portText = null;
  }
  async function newPort() { await run(() => mcpSetPort(null)); if (!error) portText = null; }
  const taken = $derived(status ? busyText(status) : null);
  const lasts = $derived(status ? tokenLasts(status) : null);
  async function copy(kind: "http" | "stdio") {
    try { await writeText(await mcpConfig(kind)); copied = kind; setTimeout(() => (copied = ""), 1500); }
    catch (e) { error = String(e); }
  }
  const when = (ts: string) => { const n = Number(ts); return n ? new Date(n * 1000).toLocaleTimeString() : ts; };
</script>

<div class="backdrop" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) onclose(); }}>
  <div class="dialog">
    <h2>MCP server</h2>
    <p>Let an agent (Claude Code, Cursor…) drive your sessions. Per-connection tier
      (<span class="mono">read</span> / <span class="mono">exec-approve</span> / <span class="mono">trusted</span>) is set on each host or folder; the default for ad-hoc sessions is
      <span class="mono">{status?.default_tier ?? "read"}</span>.</p>

    {#if status}
      <div class="row">
        <label class="sw"><input type="checkbox" checked={status.enabled} disabled={busy} onchange={toggle} /> Enable server</label>
        <span class="state" class:on={status.running && !taken}>{status.running ? `listening on 127.0.0.1:${status.port}${taken ? " (temporary)" : ""}` : "stopped"}</span>
      </div>

      {#if taken}
        <div class="taken" role="alert">
          <b>{taken}</b>
          {#if status.busy?.same_data}
            <span>Close one of the two, then try again. Agents that use stdio stay with the other one.</span>
          {:else}
            <span>Agents that use stdio go on working. Agents set up over HTTP can't reach this Charon, and send their token to whatever uses port {status.busy?.port}. A new port comes with a new token.</span>
          {/if}
          <div class="tokrow">
            <button type="button" onclick={() => run(mcpRetryPort)} disabled={busy}>Try port {status.busy?.port} again</button>
            {#if !status.busy?.same_data}<button type="button" onclick={newPort} disabled={busy}>Use a new port</button>{/if}
          </div>
        </div>
      {/if}

      <div class="field">
        <label for="mcp-port">Port <span class="dim">(kept from one start to the next)</span></label>
        <div class="tokrow">
          <input id="mcp-port" class="mono port" inputmode="numeric" placeholder="chosen at start" value={portText ?? (status.saved_port || "")}
            oninput={(e) => (portText = e.currentTarget.value)} onkeydown={(e) => { if (e.key === "Enter" && portText !== null) setPort(); }} />
          <button type="button" onclick={setPort} disabled={busy || !!status.busy?.same_data || portText === null || portText.trim() === String(status.saved_port)}>Set port</button>
          <button type="button" onclick={newPort} disabled={busy || !!status.busy?.same_data}>Choose a free port</button>
        </div>
        {#if status.port_unsaved}<span class="warn">The port could not be saved, so it changes at the next start ({status.port_unsaved}).</span>{/if}
        <span>After a change of port or token, agents set up over HTTP need the new config. Agents that use stdio don't.</span>
        {#if changed}<span class="note" role="status">Changed. Copy the HTTP config again for each agent that uses HTTP.</span>{/if}
      </div>

      <div class="field">
        <label for="mcp-local-tier">Local tab tier</label>
        <div class="tokrow">
          <select id="mcp-local-tier" value={TIERS.includes(localTier) ? localTier : "read"} onchange={(e) => onlocaltier?.(e.currentTarget.value)}>
            {#each TIERS as t (t)}<option value={t}>{t}</option>{/each}
          </select>
          <span class="dim">For the plain <b>Local</b> button. A saved local connection uses its own tier; <b>Local (admin)</b> stays read unless its connection says otherwise.</span>
        </div>
        {#if localTier === "trusted"}<span class="warn">trusted: an agent can run any command in your local shells without asking.</span>{/if}
      </div>

      <div class="field">
        <span>Bearer token <span class="dim">({lasts?.label})</span></span>
        <div class="tokrow">
          <input class="mono" readonly value={showToken ? status.token : "•".repeat(24)} />
          <button type="button" onclick={() => (showToken = !showToken)}>{showToken ? "hide" : "show"}</button>
          <button type="button" onclick={() => writeText(status!.token)}>copy</button>
          <button type="button" onclick={regen} disabled={busy}>regenerate</button>
        </div>
        <label class="sw"><input type="checkbox" checked={status.new_token_at_start} disabled={busy} onchange={(e) => run(() => mcpNewTokenAtStart(e.currentTarget.checked))} /> New token at every start</label>
        {#if lasts?.why}<span class="warn">{lasts.why}</span>{/if}
      </div>

      <div class="field">
        <span>Client config</span>
        <div class="tokrow">
          <button type="button" onclick={() => copy("stdio")}>{copied === "stdio" ? "copied!" : "Copy stdio config"}</button>
          <button type="button" onclick={() => copy("http")} disabled={!!taken || !status.saved_port}>{copied === "http" ? "copied!" : "Copy HTTP config"}</button>
        </div>
        <span>Use stdio if your agent supports it: it finds Charon by itself, also after a change of port or token.</span>
        <span>{lasts?.config}</span>
      </div>

      <div class="field">
        <span>Call log</span>
        <div class="log mono">
          {#each log as l, i (l.ts + l.tool + i)}
            <div class="ll" class:err={!l.ok}>
              <span class="t">{when(l.ts)}</span>
              <span class="tool">{l.tool}</span>
              <span class="dec dec-{l.decision}">{l.decision}</span>
              <span class="dim">{l.tier}{l.session ? ` · ${l.session.slice(0, 8)}` : ""}</span>
              <span class="det">{l.exit_code !== undefined && l.exit_code !== null ? `exit ${l.exit_code} · ` : ""}{l.duration_ms}ms</span>
              {#if l.subject}<div class="subj" title={l.subject}>{l.subject}</div>{/if}
              {#if l.error}<div class="subj why" title={l.error}>{l.error}</div>{/if}
            </div>
          {/each}
          {#if !log.length}<div class="dim">no calls yet</div>{/if}
        </div>
      </div>
    {/if}
    {#if error}<p class="err">{error}</p>{/if}
    <div class="foot"><button type="button" onclick={onclose}>Close</button></div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: var(--overlay); display: grid; place-content: center; z-index: 10; }
  .dialog { background: var(--bg-raised); border: 1px solid var(--line); border-radius: 6px; padding: 14px 16px; width: 560px; max-width: 92vw; max-height: 90vh; overflow: auto; display: flex; flex-direction: column; gap: 10px; }
  h2 { margin: 0; font-size: 15px; font-weight: 600; }
  p { margin: 0; color: var(--fg-dim); font-size: 12px; }
  .row { display: flex; align-items: center; gap: 10px; }
  .sw { display: flex; align-items: center; gap: 6px; }
  .state { color: var(--fg-dim); font-size: 12px; }
  .state.on { color: var(--ok); }
  .field { display: flex; flex-direction: column; gap: 4px; font-size: 12px; color: var(--fg-dim); }
  .tokrow { display: flex; gap: 6px; align-items: center; }
  .tokrow input { flex: 1; min-width: 0; }
  .tokrow input.port { flex: 0 0 140px; }
  .taken { border: 1px solid var(--warn); border-radius: 4px; padding: 8px 10px; display: flex; flex-direction: column; gap: 6px; font-size: 12px; color: var(--fg); }
  .note { color: var(--ok); }
  .mono { font-family: var(--font-mono); }
  .dim { color: var(--fg-dim); }
  .log { background: var(--bg-sunken); border: 1px solid var(--line); border-radius: 4px; max-height: 220px; overflow: auto; padding: 4px 6px; font-size: 11px; }
  .ll { display: grid; grid-template-columns: 62px 110px 72px auto 1fr; gap: 6px; align-items: baseline; }
  .ll.err { color: var(--danger); }
  .ll .tool { color: var(--fg); }
  .dec-allow, .dec-approved { color: var(--ok); }
  .dec-deny, .dec-denied { color: var(--danger); }
  .det { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--fg-dim); }
  .subj { grid-column: 2 / -1; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--fg); }
  .subj.why { color: var(--danger); }
  .err { color: var(--danger); margin: 0; }
  .warn { color: var(--danger); }
  select { flex: none; }
  .foot { display: flex; justify-content: flex-end; }
  button { padding: 2px 8px; }
  button:disabled { opacity: .5; }
</style>

<script lang="ts">
  // ⇄ chip in an SSH tab's status bar (Round 6): the session's port forwards,
  // their state and traffic, Start/Stop, Open in browser, and one-off forwards.
  import { onMount } from "svelte";
  import { forwardAddAdhoc, forwardParse, forwardRemove, forwardStart, forwardStop, forwardsList, openUrl,
    type ForwardKind, type ForwardStatus } from "./api";
  import { humanSize } from "./paths";
  import { flag } from "./forwards";

  let { session }: { session: string } = $props();

  let rows = $state<ForwardStatus[]>([]);
  let open = $state(false);
  let error = $state("");
  let kind = $state<ForwardKind>("local");
  let spec = $state("");
  let el: HTMLElement | undefined = $state();

  const errors = $derived(rows.filter((r) => r.state === "error").length);
  const upCount = $derived(rows.filter((r) => r.state === "up").length);

  // What the console last heard per forward, so each change is logged once (Ctrl+Shift+I).
  const seen = new Map<string, string>();
  function logChanges(next: ForwardStatus[]) {
    for (const r of next) {
      const prev = seen.get(r.id);
      const now = JSON.stringify([r.state, r.error, r.note, r.connections, r.last_error]);
      if (prev === now) continue;
      seen.set(r.id, now);
      const p = prev ? JSON.parse(prev) : [];
      const tag = `[charon] forward: ${r.label}`;
      if (p[0] !== r.state || p[1] !== r.error)
        console.info(`${tag} ${r.state}${r.state === "up" && r.bound_port ? ` (listening, port ${r.bound_port})` : ""}${r.error ? `: ${r.error}` : ""}`);
      if (r.note && p[2] !== r.note) console.info(`${tag} note: ${r.note}`);
      if ((p[3] ?? 0) !== r.connections) console.info(`${tag} connections ${r.connections}, ↓ ${r.bytes_in} B ↑ ${r.bytes_out} B`);
      if (r.last_error && p[4] !== r.last_error) console.info(`${tag} channel failed: ${r.last_error}`);
    }
  }
  async function refresh() {
    try { rows = await forwardsList(session); } catch { rows = []; }
    logChanges(rows);
  }
  async function act(p: Promise<unknown>) {
    error = "";
    try { await p; } catch (e) { error = String(e); }
    await refresh();
  }
  async function add(e: SubmitEvent) {
    e.preventDefault();
    if (!spec.trim()) return;
    error = "";
    try {
      const f = await forwardParse(kind, spec.trim());
      await forwardAddAdhoc(session, { ...f, auto: false });
      spec = "";
    } catch (err) { error = String(err); }
    await refresh();
  }
  function onWindowClick(e: MouseEvent) {
    if (open && el && !el.contains(e.target as Node)) open = false;
  }

  onMount(() => {
    refresh();
    // Quicker while the list is showing (counters move); slow otherwise (the chip's dot).
    let t: ReturnType<typeof setTimeout>;
    const tick = () => { t = setTimeout(async () => { await refresh(); tick(); }, open ? 1000 : 4000); };
    tick();
    return () => clearTimeout(t);
  });
</script>

<svelte:window onclick={onWindowClick} />

<span class="wrap" bind:this={el}>
  <button type="button" class="chip fwd" class:err={errors > 0} class:on={open} onclick={() => { open = !open; if (open) refresh(); }}
    title={rows.length ? `Port forwards: ${upCount} up${errors ? `, ${errors} failed` : ""}` : "Port forwards: none yet (add one here, or on the connection)"}>
    ⇄ {rows.length ? `${rows.length} ${rows.length === 1 ? "forward" : "forwards"}` : "forwards"}
  </button>
  {#if open}
    <div class="pop" role="dialog" aria-label="Port forwards">
      {#each rows as r (r.id)}
        <div class="r">
          <div class="line">
            <span class="sdot {r.state}" title={r.state}></span>
            <span class="kflag">{flag(r.kind)}</span>
            <span class="mono lbl" title={r.label}>{r.bound_port && r.port === 0 ? r.label.replace(":0", `:${r.bound_port}`) : r.label}</span>
            {#if r.adhoc}<span class="dim">ad hoc</span>{/if}
            {#if r.exposes}<span class="warn" title="Reachable from other machines">exposed</span>{/if}
            <span class="grow"></span>
            {#if r.url && r.state === "up"}<button type="button" onclick={() => openUrl(r.url!).catch((e) => (error = String(e)))} title={r.url}>Open in browser</button>{/if}
            {#if r.state === "up" || r.state === "starting"}
              <button type="button" onclick={() => act(forwardStop(session, r.id))}>Stop</button>
            {:else}
              <button type="button" onclick={() => act(forwardStart(session, r.id))}>Start</button>
            {/if}
            {#if r.adhoc}<button type="button" aria-label="Remove" title="Remove this one-off forward" onclick={() => act(forwardRemove(session, r.id))}>✕</button>{/if}
          </div>
          <div class="meta dim">
            {r.state}{#if r.state === "up"} · {r.connections} {r.connections === 1 ? "connection" : "connections"} · ↓ {humanSize(r.bytes_in)} · ↑ {humanSize(r.bytes_out)}{/if}
          </div>
          {#if r.error}<div class="e">{r.error}</div>{/if}
          {#if r.note}<div class="warn small">{r.note}</div>{/if}
          {#if r.last_error && r.state === "up"}<div class="dim small" title="The last connection through it that failed">last failure: {r.last_error}</div>{/if}
        </div>
      {:else}
        <p class="dim small">No forwards on this session. Saved ones go on the connection (Edit → Port forwards).</p>
      {/each}
      <form class="add" onsubmit={add}>
        <select bind:value={kind} aria-label="Forward type">
          <option value="local">-L</option>
          <option value="remote">-R</option>
          <option value="dynamic">-D</option>
        </select>
        <input class="mono" bind:value={spec} spellcheck="false" aria-label="Forward"
          placeholder={kind === "dynamic" ? "[bind:]port, e.g. 1080" : "[bind:]port:host:hostport, e.g. 8443:web:443"} />
        <button type="submit">Add ad hoc</button>
      </form>
      <p class="dim small">Ad-hoc forwards are not saved and don't come back after a reconnect.</p>
      {#if error}<div class="e">{error}</div>{/if}
    </div>
  {/if}
</span>

<style>
  .wrap { position: relative; }
  .fwd.err { border-color: var(--danger); color: var(--danger); }
  .pop { position: absolute; bottom: calc(100% + 6px); left: 0; z-index: 20; width: min(480px, 90vw); max-height: 60vh; overflow: auto;
    background: var(--bg-raised); border: 1px solid var(--line); border-radius: 6px; padding: 8px; display: flex; flex-direction: column; gap: 6px;
    font-size: 12px; color: var(--fg); box-shadow: 0 6px 20px var(--shadow); }
  .r { border-bottom: 1px solid var(--line); padding-bottom: 6px; }
  .line { display: flex; align-items: center; gap: 5px; }
  .lbl { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .grow { flex: 1; }
  .meta { padding-left: 14px; font-size: 11px; }
  .sdot { width: 8px; height: 8px; border-radius: 50%; background: var(--fg-dim); flex: none; }
  .sdot.up { background: var(--ok); }
  .sdot.starting { background: var(--warn); }
  .sdot.error { background: var(--danger); }
  .kflag { font-family: var(--font-mono); font-size: 10px; padding: 0 3px; border: 1px solid var(--line); border-radius: 3px; }
  .mono { font-family: var(--font-mono); }
  .dim { color: var(--fg-dim); }
  .small { font-size: 11px; margin: 0; padding-left: 14px; }
  .warn { color: var(--warn); }
  .e { color: var(--danger); padding-left: 14px; font-size: 11px; white-space: pre-wrap; }
  .add { display: flex; gap: 4px; }
  .add input { flex: 1; min-width: 0; }
  button { font-size: 11px; padding: 1px 6px; }
</style>

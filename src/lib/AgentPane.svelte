<script lang="ts" module>
  import type { AgentStartOpts } from "./api";
  /** An Agent tab (Round 5). `headless`: Charon runs the session and you prompt it
   *  here; `watch`: a read-only mirror of a session's transcript (e.g. one running
   *  in a terminal). `id` is the run's id (unique per tab). */
  export interface AgentOpen {
    id: string;
    mode: "headless" | "watch";
    cwd: string;
    /** The session shown (its transcript is loaded first); none = a new session. */
    sessionId?: string;
    /** Headless: how to start the run when the tab opens. */
    start?: AgentStartOpts;
  }
</script>

<script lang="ts">
  import { onMount, tick } from "svelte";
  import { agentStart, agentPrompt, agentInterrupt, agentStop, agentRevoke, agentTranscript, onAgentEvent, onAgentState, writeText,
    type AgentState } from "./api";
  import { addRecord, fmtCost, fmtDuration, relaxedText, type ChatItem, type ChatCtx } from "./agentchat";
  import { badgeText } from "./agentlist";

  let { open, active, onsession }: {
    open: AgentOpen;
    active: boolean;
    /** The session id once known (a new session's id is pinned at start). */
    onsession?: (sessionId: string) => void;
  } = $props();

  let items = $state<ChatItem[]>([]);
  const ctx: ChatCtx = {};
  // svelte-ignore state_referenced_locally
  let sessionId = $state<string | null>(open.sessionId ?? null);
  // svelte-ignore state_referenced_locally
  let runState = $state<AgentState>(open.mode === "watch" ? "idle" : "starting");
  let error = $state("");
  // Session allows ("Allow … for this session"), as rule patterns; gone when the run ends.
  let allows = $state<string[]>([]);
  let draft = $state("");
  let model = $state<string | null>(null);
  let lastCost = $state<number | null>(null);
  let lastMs = $state<number | null>(null);
  let offset = 0;
  let logEl = $state<HTMLDivElement | null>(null);
  let inputEl = $state<HTMLTextAreaElement | null>(null);
  let stick = true;
  const headless = $derived(open.mode === "headless");
  const relaxed = $derived(relaxedText(open.start?.permission_mode));
  const busy = $derived(runState === "running" || runState === "starting" || runState === "waiting-permission");

  function add(rec: unknown) {
    addRecord(items, rec, ctx);
    const r = rec as Record<string, unknown>;
    if (r?.type === "system" && typeof r.model === "string") model = r.model;
    if (r?.type === "result") {
      if (typeof r.total_cost_usd === "number") lastCost = r.total_cost_usd;
      if (typeof r.duration_ms === "number") lastMs = r.duration_ms;
    }
    if (stick) tick().then(() => logEl?.scrollTo({ top: logEl.scrollHeight }));
  }
  function note(text: string, err = false) {
    items.push({ kind: "note", key: `n${Date.now()}${Math.random()}`, text, error: err });
  }

  /** The transcript so far (from `offset`), in chunks. */
  async function loadTranscript(): Promise<void> {
    if (!sessionId) return;
    for (;;) {
      const c = await agentTranscript(sessionId, offset);
      for (const r of c.records) add(r);
      offset = c.offset;
      if (!c.more) break;
    }
  }

  async function startRun(opts: AgentStartOpts) {
    error = ""; runState = "starting";
    try {
      const r = await agentStart(open.id, opts);
      if (r.session_id && r.session_id !== sessionId) { sessionId = r.session_id; onsession?.(r.session_id); }
    } catch (e) { error = String(e); runState = "stopped"; }
  }

  function resume() {
    if (!sessionId) return;
    const s = open.start ?? { cwd: open.cwd };
    startRun({ cwd: open.cwd, resume: sessionId, model: s.model, permission_mode: s.permission_mode, allowed_tools: s.allowed_tools });
  }

  async function send() {
    const text = draft.trim();
    if (!text) return;
    if (runState === "stopped") { error = "This session is not running: Resume first."; return; }
    try { await agentPrompt(open.id, text); draft = ""; stick = true; } catch (e) { error = String(e); }
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); }
  }
  function onScroll() {
    if (!logEl) return;
    stick = logEl.scrollHeight - logEl.scrollTop - logEl.clientHeight < 40;
  }

  onMount(() => {
    let alive = true;
    const offs: (() => void)[] = [];
    let poll: ReturnType<typeof setInterval> | undefined;
    (async () => {
      if (headless) {
        offs.push(await onAgentEvent(open.id, (e) => {
          if (e.kind === "msg") add(e.msg);
          else if (e.kind === "text") note(e.text);
          else if (e.kind === "allows") allows = e.allows;
          else if (e.kind === "exit") allows = [];
          else if (e.kind === "ended") {
            runState = "stopped";
            if (e.code && e.code !== 0) note(`Claude Code exited with code ${e.code}${e.stderr ? `: ${e.stderr}` : ""}`, true);
            else note("Session ended. Resume continues it.");
          }
        }));
        offs.push(await onAgentState((e) => {
          if (e.id !== open.id) return;
          runState = e.state;
          if (e.session_id && e.session_id !== sessionId) { sessionId = e.session_id; onsession?.(e.session_id); }
        }));
      }
      try { await loadTranscript(); } catch (e) { if (open.start?.resume || open.mode === "watch") note(`Transcript: ${String(e)}`, true); }
      if (!alive) return;
      if (headless && open.start) await startRun(open.start);
      else if (headless) runState = "stopped";
      if (open.mode === "watch") {
        // Follow the file while the tab is open (the session runs elsewhere).
        poll = setInterval(() => { if (active) loadTranscript().catch(() => {}); }, 1500);
      }
    })();
    return () => {
      alive = false;
      offs.forEach((f) => f());
      clearInterval(poll);
      // Closing the tab ends its run (the transcript stays; Resume continues it).
      if (headless) agentStop(open.id).catch(() => {});
    };
  });

  $effect(() => { if (active && headless) queueMicrotask(() => inputEl?.focus()); });
</script>

<div class="agent">
  {#if relaxed}<div class="relaxed">{relaxed}</div>{/if}
  <div class="bar">
    <span class="badge {runState}">{open.mode === "watch" ? "watching" : badgeText(runState)}</span>
    <span class="mono dim" title={open.cwd}>{open.cwd}</span>
    <span class="grow"></span>
    {#if sessionId}<button type="button" title="Copy the session id ({sessionId})" onclick={() => writeText(sessionId!)}>Copy id</button>{/if}
    {#if headless}
      {#if busy && runState !== "starting"}<button type="button" onclick={() => agentInterrupt(open.id).catch((e) => (error = String(e)))} title="Stop the current turn; the session stays open">Interrupt</button>{/if}
      {#if runState === "stopped"}
        {#if sessionId}<button type="button" class="primary" onclick={resume}>Resume</button>{/if}
      {:else}
        <button type="button" onclick={() => agentStop(open.id).catch(() => {})} title="End the Claude Code process (the transcript stays; Resume continues it)">Stop</button>
      {/if}
    {/if}
  </div>
  {#if allows.length}
    <div class="allows">
      <span class="dim">Allowed this session:</span>
      {#each allows as a (a)}
        <button type="button" class="chip mono" title="Revoke: {a} asks again" onclick={() => agentRevoke(open.id, a).catch((e) => (error = String(e)))}>{a} ×</button>
      {/each}
    </div>
  {/if}
  <div class="log" bind:this={logEl} onscroll={onScroll}>
    {#if items.length === 0}
      <p class="dim empty">{open.mode === "watch" ? "Nothing in this session's transcript yet." : sessionId && open.start?.resume ? "Loading…" : "Type a prompt below. Tool uses that need permission ask you in a dialog."}</p>
    {/if}
    {#each items as it (it.key)}
      {#if it.kind === "user"}
        <div class="user">{it.text}</div>
      {:else if it.kind === "assistant"}
        <div class="assistant">{it.text}</div>
      {:else if it.kind === "tool"}
        <details class="tool" class:err={it.error}>
          <summary><span class="tname">{it.name}</span> <span class="mono">{it.subject}</span>{#if it.result === null}<span class="dim"> …</span>{/if}</summary>
          <pre class="mono">{JSON.stringify(it.input, null, 2)}</pre>
          {#if it.result !== null}<pre class="mono result">{it.result || "(no output)"}</pre>{/if}
        </details>
      {:else if it.kind === "turn"}
        <div class="turn" class:err={it.error}>{it.error ? `turn failed${it.text ? `: ${it.text}` : ""}` : "turn done"}{it.ms != null ? ` · ${fmtDuration(it.ms)}` : ""}{it.cost != null ? ` · ${fmtCost(it.cost)} so far` : ""}</div>
      {:else}
        <div class="note" class:err={it.error}>{it.text}</div>
      {/if}
    {/each}
  </div>
  {#if error}<div class="error">{error}</div>{/if}
  {#if headless}
    <div class="compose">
      <textarea bind:this={inputEl} bind:value={draft} onkeydown={onKey} rows="3" spellcheck="false"
        placeholder={runState === "stopped" ? "Resume the session to send a prompt" : "Prompt (Enter sends, Shift+Enter for a new line)"}
        disabled={runState === "stopped"}></textarea>
      <button type="button" class="primary" onclick={send} disabled={runState === "stopped" || !draft.trim()}>Send</button>
    </div>
  {/if}
  <div class="foot dim">
    {#if model}<span>{model}</span>{/if}
    {#if lastCost != null}<span>{fmtCost(lastCost)}</span>{/if}
    {#if lastMs != null}<span>last turn {fmtDuration(lastMs)}</span>{/if}
    {#if open.mode === "watch"}<span>read-only: type in the session's own terminal</span>{/if}
  </div>
</div>

<style>
  .agent { display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--bg); color: var(--fg); font-size: 13px; }
  /* As the desktop AGENT CONTROL bar. */
  .relaxed { padding: 5px 10px; background: color-mix(in srgb, var(--danger) 22%, var(--bg-raised)); border-bottom: 2px solid var(--danger); font-size: 12px; font-weight: 700; color: var(--danger); letter-spacing: .04em; }
  .allows { display: flex; flex-wrap: wrap; align-items: center; gap: 4px; padding: 3px 8px; border-bottom: 1px solid var(--line); font-size: 12px; }
  .chip { padding: 0 6px; font-size: 11px; border-radius: 10px; }
  .bar { display: flex; align-items: center; gap: 8px; padding: 4px 8px; border-bottom: 1px solid var(--line); }
  .bar .mono { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .grow { flex: 1; }
  .badge { font-size: 11px; padding: 1px 6px; border-radius: 8px; border: 1px solid var(--line); white-space: nowrap; }
  .badge.running, .badge.starting { border-color: var(--accent); color: var(--accent); }
  .badge.waiting-permission, .badge.waiting-input { border-color: var(--warn); color: var(--warn); }
  .badge.stopped { color: var(--fg-dim); }
  .log { flex: 1; overflow: auto; padding: 10px 12px; display: flex; flex-direction: column; gap: 8px; min-height: 0; }
  .empty { margin: auto; }
  .user { align-self: flex-end; max-width: 80%; background: var(--bg-raised); border: 1px solid var(--line); border-radius: 6px; padding: 6px 10px; white-space: pre-wrap; word-break: break-word; }
  .assistant { white-space: pre-wrap; word-break: break-word; line-height: 1.45; }
  .tool { border-left: 3px solid var(--accent); padding: 2px 8px; background: var(--bg-sunken); border-radius: 3px; }
  .tool.err { border-left-color: var(--danger); }
  .tool summary { cursor: pointer; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .tname { font-weight: 600; }
  .tool pre { margin: 4px 0; white-space: pre-wrap; word-break: break-all; max-height: 300px; overflow: auto; font-size: 12px; }
  .tool .result { border-top: 1px solid var(--line); padding-top: 4px; }
  .turn, .note { font-size: 11px; color: var(--fg-dim); text-align: center; }
  .turn.err, .note.err, .error { color: var(--danger); }
  .error { padding: 4px 10px; font-size: 12px; white-space: pre-wrap; }
  .compose { display: flex; gap: 6px; padding: 6px 8px; border-top: 1px solid var(--line); }
  .compose textarea { flex: 1; resize: vertical; min-height: 40px; font: inherit; background: var(--bg-sunken); color: var(--fg); border: 1px solid var(--line); border-radius: 4px; padding: 6px; }
  .compose button { align-self: flex-end; }
  .foot { display: flex; gap: 12px; padding: 2px 10px 4px; font-size: 11px; }
  .dim { color: var(--fg-dim); }
  .mono { font-family: var(--font-mono); }
  .primary { border-color: var(--accent); }
</style>

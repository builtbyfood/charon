<script lang="ts">
  // Sidebar → Agents (Round 5): Claude Code sessions on this machine, by project
  // folder, with live badges for the ones Charon runs. Actions open a terminal
  // tab (interactive), an Agent tab (headless or watch), or start a new session.
  import { onMount } from "svelte";
  import { open as pickOpen } from "@tauri-apps/plugin-dialog";
  import { agentsList, agentsVersion, agentsAuth, type AgentAuth, agentStop, onAgentState, writeText,
    type AgentsListing, type AgentStartOpts, type PermissionMode } from "./api";
  import { groupSessions, badgeText, fmtAgo, wantsUser, CHEAPEST_MODEL, type AgentRow } from "./agentlist";
  import { fmtCost } from "./agentchat";
  import { claimsLive } from "./claims.svelte";
  import { byClient, sinceText } from "./claims";
  import { mcpClaimRelease } from "./api";
  // Sessions MCP clients hold now, under the client holding them.
  const claimGroups = $derived(byClient(claimsLive.list));

  let { onheadless, onwatch, onterminal, onshow, onattention }: {
    /** Open an Agent tab running `opts` (a new or resumed headless session). */
    onheadless: (opts: AgentStartOpts, title: string, sessionId?: string) => void;
    /** Open a read-only Agent tab following a session's transcript. */
    onwatch: (sessionId: string, cwd: string, title: string) => void;
    /** Run `opts` interactively in a new terminal tab. */
    onterminal: (opts: AgentStartOpts, title: string) => void;
    /** Show the tab of a live session (its run / terminal agent id). */
    onshow: (liveId: string) => void;
    /** How many sessions are waiting on the user (for the sidebar tab). */
    onattention?: (n: number) => void;
  } = $props();

  let listing = $state<AgentsListing | null>(null);
  let error = $state("");
  let loading = $state(false);
  let filter = $state("");
  let version = $state("");
  let now = $state(Date.now());
  let collapsed = $state<Set<string>>(new Set());
  /** The "New session" form, for a folder (null = closed). */
  let form = $state<{ cwd: string; prompt: string; model: string; mode: PermissionMode; tools: string; where: "terminal" | "headless" } | null>(null);
  let formError = $state("");
  // Who headless sessions bill, read when the form opens.
  let auth = $state<AgentAuth | null>(null);
  let authError = $state("");

  const groups = $derived(listing ? groupSessions(listing.sessions, listing.live, now, filter) : []);
  $effect(() => { onattention?.(listing ? listing.live.filter((l) => wantsUser(l.state)).length : 0); });

  async function refresh() {
    loading = true;
    try { listing = await agentsList(); error = ""; } catch (e) { error = String(e); }
    loading = false; now = Date.now();
  }
  let again: ReturnType<typeof setTimeout> | undefined;
  /** Re-list soon (several state changes in a row → one listing). */
  function refreshSoon() { clearTimeout(again); again = setTimeout(refresh, 600); }

  onMount(() => {
    refresh();
    const tickTimer = setInterval(() => (now = Date.now()), 30_000);
    let off: (() => void) | undefined;
    onAgentState((e) => {
      const l = listing?.live.find((x) => x.id === e.id);
      if (l && e.state !== "stopped") {
        l.state = e.state;
        if (e.session_id) l.session_id = e.session_id;
        if (e.activity !== undefined) l.activity = e.activity;
      } else refreshSoon(); // new, ended, or not listed yet: the disk has changed too
    }).then((f) => (off = f));
    return () => { clearInterval(tickTimer); clearTimeout(again); off?.(); };
  });

  async function showVersion() {
    try { version = await agentsVersion(); } catch (e) { version = String(e); }
  }

  function title(r: AgentRow) { return r.title.length > 60 ? `${r.title.slice(0, 60)}…` : r.title; }

  function newHere(cwd: string) {
    form = { cwd, prompt: "", model: CHEAPEST_MODEL, mode: "default", tools: "", where: "headless" };
    formError = "";
    authError = "";
    agentsAuth().then((a) => (auth = a), (e) => { auth = null; authError = String(e); });
  }
  async function newElsewhere() {
    const d = await pickOpen({ directory: true, title: "Folder to start Claude Code in" }).catch(() => null);
    if (typeof d === "string") newHere(d);
  }
  /** One rule per line (rules like `Bash(git log:*)` may hold commas and spaces). */
  const toolList = (s: string) => s.split("\n").map((x) => x.trim()).filter(Boolean);
  function submitNew(e: SubmitEvent) {
    e.preventDefault();
    if (!form) return;
    const opts: AgentStartOpts = {
      cwd: form.cwd,
      prompt: form.prompt.trim() || undefined,
      model: form.model.trim() || undefined,
      permission_mode: form.mode === "default" ? undefined : form.mode,
      allowed_tools: toolList(form.tools),
    };
    if (form.where === "terminal" && opts.prompt?.includes("\n")) { formError = "A prompt typed into a terminal must be one line"; return; }
    const t = form.prompt.trim().split("\n")[0].slice(0, 40) || form.cwd.split(/[\\/]/).filter(Boolean).pop() || "claude";
    if (form.where === "terminal") onterminal(opts, t); else onheadless(opts, t);
    form = null;
    refreshSoon();
  }

  function resumeHeadless(r: AgentRow, cwd: string) {
    if (!r.sessionId) return;
    onheadless({ cwd, resume: r.sessionId }, title(r), r.sessionId);
  }
  function resumeTerminal(r: AgentRow, cwd: string) {
    if (!r.sessionId) return;
    onterminal({ cwd, resume: r.sessionId }, title(r));
    refreshSoon();
  }
  function toggle(cwd: string) {
    const s = new Set(collapsed);
    if (s.has(cwd)) s.delete(cwd); else s.add(cwd);
    collapsed = s;
  }
</script>

<div class="agents">
  <div class="head">
    <span class="host" title={listing?.claude ?? "Claude Code not found"}>This computer{listing ? ` · ${listing.host}` : ""}</span>
    <button type="button" onclick={refresh} disabled={loading} title="Read the session list again">↻</button>
    <button type="button" onclick={showVersion} title="claude --version">ver</button>
  </div>
  {#if version}<div class="ver mono">{version}</div>{/if}
  {#if listing && !listing.claude}
    <p class="warn">Claude Code (<span class="mono">claude</span>) was not found on PATH. Install it (<span class="mono">npm i -g @anthropic-ai/claude-code</span> or the native installer), or set its path in Settings → Agents. Past sessions are still listed.</p>
  {/if}
  {#if error}<p class="err">{error}</p>{/if}
  {#if claimGroups.length}
    <div class="claims">
      <div class="chead">In use by agents</div>
      {#each claimGroups as g (g.client)}
        <div class="cclient">⚙ {g.client}</div>
        {#each g.claims as c (c.session)}
          <div class="crow">
            <button type="button" class="ctab" onclick={() => claimsLive.show?.(c.session)} title="Show this tab">{claimsLive.titles[c.session] ?? `session ${c.session.slice(0, 8)}`}</button>
            <span class="dim">{c.label ? `${c.label} · ` : ""}since {sinceText(c.since)}</span>
            {#if !c.own_tab}<button type="button" class="small" onclick={() => mcpClaimRelease(c.session).catch(() => {})} title="Take it back: the agent's next command there fails">Release</button>{/if}
          </div>
        {/each}
      {/each}
    </div>
  {/if}
  <input class="filter" placeholder="Filter sessions" bind:value={filter} spellcheck="false" />
  <div class="list">
    {#if listing && groups.length === 0}
      <p class="hint">{filter ? "No session matches." : `No Claude Code sessions in ${listing.claude_dir ?? "~/.claude"} yet.`}</p>
    {/if}
    {#each groups as g (g.cwd)}
      <div class="proj">
        <button type="button" class="pname" onclick={() => toggle(g.cwd)} title={g.cwd}>
          <span class="caret">{collapsed.has(g.cwd) ? "▸" : "▾"}</span>{g.name}<span class="dim"> {g.rows.length}</span>
        </button>
        <button type="button" class="small" onclick={() => newHere(g.cwd)} title="New Claude Code session in {g.cwd}">+ New</button>
      </div>
      {#if form && form.cwd === g.cwd}{@render newForm()}{/if}
      {#if !collapsed.has(g.cwd)}
        {#each g.rows as r (r.key)}
          <div class="row" class:live={!!r.live}>
            <div class="line1">
              {#if badgeText(r.badge)}<span class="badge {r.badge}">{badgeText(r.badge)}</span>{/if}
              <span class="title" title={r.disk?.first_prompt ?? r.title}>{title(r)}</span>
            </div>
            <div class="meta dim">
              {#if r.live}<span>{r.live.kind === "terminal" ? "in a terminal tab" : "in an Agent tab"}</span>{/if}
              {#if r.live?.permission_mode}<span class="relaxed">{r.live.permission_mode}</span>{/if}
              {#if r.disk?.model}<span>{r.disk.model.replace(/^claude-/, "")}</span>{/if}
              <span>{fmtAgo(r.lastMs, now)}</span>
              {#if r.disk?.cost_usd != null}<span>{fmtCost(r.disk.cost_usd)}</span>{/if}
              {#if r.disk?.git_branch}<span class="mono">{r.disk.git_branch}</span>{/if}
            </div>
            {#if r.live?.activity}<div class="meta mono dim act" title={r.live.activity}>{r.live.activity}</div>{/if}
            <div class="acts">
              {#if r.live}
                <button type="button" onclick={() => onshow(r.live!.id)}>Show tab</button>
                {#if r.live.kind === "headless"}<button type="button" onclick={() => agentStop(r.live!.id).catch(() => {})} title="End the process (the transcript stays)">Stop</button>{/if}
              {:else if r.sessionId}
                <button type="button" onclick={() => resumeTerminal(r, g.cwd)} title="claude --resume in a new terminal tab (you type to it)">Open in tab</button>
                <button type="button" onclick={() => resumeHeadless(r, g.cwd)} title="Continue it in an Agent tab, run by Charon (permission prompts come to a dialog)">Resume headless</button>
              {/if}
              {#if r.sessionId}
                {#if r.live?.kind !== "headless"}<button type="button" onclick={() => onwatch(r.sessionId!, g.cwd, title(r))} title="A read-only view of the transcript, following it live">Watch</button>{/if}
                <button type="button" onclick={() => writeText(r.sessionId!)} title={r.sessionId}>Copy id</button>
              {/if}
            </div>
          </div>
        {/each}
      {/if}
    {/each}
  </div>
  <div class="foot">
    <button type="button" onclick={newElsewhere}>New session…</button>
  </div>
  {#if form && !groups.some((g) => g.cwd === form!.cwd)}{@render newForm()}{/if}
</div>

{#snippet newForm()}
  {#if form}
    <form class="new" onsubmit={submitNew}>
      <div class="dim mono cwd" title={form.cwd}>{form.cwd}</div>
      <textarea bind:value={form.prompt} rows="3" placeholder="First prompt (optional)" spellcheck="false"></textarea>
      <label>Model <input bind:value={form.model} placeholder="default (or sonnet, opus, haiku, a full id)" spellcheck="false" /></label>
      <p class="bill" class:err={auth ? !auth.logged_in : !!authError} title="claude auth status, in Charon's environment. Headless sessions bill here; a terminal tab uses its shell's environment, which may differ.">
        Bills: {auth ? auth.label : authError || "…"}{#if form.model.trim() === CHEAPEST_MODEL} · cheapest model{/if}
      </p>
      <label>Permissions
        <select bind:value={form.mode}>
          <option value="default">ask (routed to Charon)</option>
          <option value="acceptEdits">accept edits without asking</option>
          <option value="plan">plan only</option>
          <option value="bypassPermissions">bypass all permission checks</option>
          <option value="dontAsk">don't ask: refuse what would ask</option>
        </select>
      </label>
      {#if form.mode === "acceptEdits" || form.mode === "bypassPermissions"}<p class="warn">The session will {form.mode === "bypassPermissions" ? "run any tool" : "change files"} without asking you.</p>{/if}
      <label>Allowed tools <textarea bind:value={form.tools} rows="2" placeholder={"one rule per line, e.g.\nBash(git status)"} spellcheck="false"></textarea></label>
      <div class="where">
        <label><input type="radio" bind:group={form.where} value="headless" /> Agent tab (headless)</label>
        <label><input type="radio" bind:group={form.where} value="terminal" /> Terminal tab</label>
      </div>
      {#if formError}<p class="err">{formError}</p>{/if}
      <div class="btns">
        <button type="button" onclick={() => (form = null)}>Cancel</button>
        <button type="submit" class="primary">Start</button>
      </div>
    </form>
  {/if}
{/snippet}

<style>
  .agents { display: flex; flex-direction: column; min-height: 0; flex: 1; font-size: 12px; }
  .head { display: flex; align-items: center; gap: 4px; padding: 6px 8px 2px; }
  .host { flex: 1; font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .bill { margin: 0; font-size: 11px; color: var(--fg-dim); }
  .ver { padding: 0 8px; color: var(--fg-dim); font-size: 11px; }
  .filter { margin: 4px 8px; }
  .claims { margin: 4px 8px; padding: 4px 6px; border: 1px solid var(--mcp); border-radius: 4px; }
  .chead { font-weight: 600; font-size: 11px; color: var(--fg-dim); }
  .cclient { font-weight: 600; margin-top: 2px; }
  .crow { display: flex; align-items: center; gap: 6px; padding-left: 12px; }
  .ctab { border: none; background: none; color: var(--fg); padding: 0; text-decoration: underline; cursor: pointer; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .crow .dim { flex: 1; color: var(--fg-dim); font-size: 11px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .list { flex: 1; overflow: auto; min-height: 0; padding: 0 4px 6px; }
  .proj { display: flex; align-items: center; gap: 4px; margin-top: 6px; }
  .pname { flex: 1; text-align: left; border: none; background: none; color: var(--fg); font-weight: 600; padding: 2px 4px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .caret { display: inline-block; width: 12px; color: var(--fg-dim); }
  .small { font-size: 11px; padding: 1px 6px; }
  .row { margin: 2px 0 2px 14px; padding: 4px 6px; border-radius: 4px; border: 1px solid transparent; }
  .row:hover { background: var(--bg-raised); border-color: var(--line); }
  .row.live { border-left: 3px solid var(--accent); }
  .line1 { display: flex; gap: 6px; align-items: baseline; }
  .title { overflow: hidden; text-overflow: ellipsis; display: -webkit-box; -webkit-line-clamp: 2; line-clamp: 2; -webkit-box-orient: vertical; word-break: break-word; }
  .meta { display: flex; flex-wrap: wrap; gap: 0 8px; font-size: 11px; margin-top: 1px; }
  .act { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .acts { display: none; flex-wrap: wrap; gap: 3px; margin-top: 3px; }
  .row:hover .acts, .row:focus-within .acts, .row.live .acts { display: flex; }
  .acts button { font-size: 11px; padding: 1px 6px; }
  .badge { font-size: 10px; padding: 0 5px; border-radius: 8px; border: 1px solid var(--line); white-space: nowrap; flex: none; }
  .badge.running, .badge.starting, .badge.active { border-color: var(--accent); color: var(--accent); }
  .badge.waiting-permission, .badge.waiting-input { border-color: var(--warn); color: var(--warn); font-weight: 600; }
  .badge.stopped, .badge.idle { color: var(--fg-dim); }
  .relaxed { color: var(--danger); }
  .foot { padding: 6px 8px; border-top: 1px solid var(--line); }
  .new { display: flex; flex-direction: column; gap: 4px; margin: 4px 4px 6px 14px; padding: 6px; border: 1px solid var(--line); border-radius: 4px; background: var(--bg-raised); }
  .new label { display: flex; flex-direction: column; gap: 2px; color: var(--fg-dim); }
  .new textarea, .new input, .new select { font: inherit; }
  .new textarea { resize: vertical; }
  .where { display: flex; gap: 10px; }
  .where label { flex-direction: row; align-items: center; gap: 3px; color: var(--fg); }
  .cwd { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .btns { display: flex; justify-content: flex-end; gap: 4px; }
  .hint { color: var(--fg-dim); padding: 8px; }
  .warn { color: var(--warn); margin: 4px 8px; }
  .err { color: var(--danger); margin: 4px 8px; white-space: pre-wrap; }
  .dim { color: var(--fg-dim); }
  .mono { font-family: var(--font-mono); }
  .primary { border-color: var(--accent); }
</style>

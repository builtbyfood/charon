<script lang="ts">
  // An iLO's HTML5 console in a tab (Round 8). The iLO's own page runs in a frame, on
  // this tab's loopback proxy (src-tauri/src/bridge/web.rs), which logs in, keeps the
  // session key and ends the session. The page has no access to Charon: it is another
  // origin, and what it posts here is checked (consolemsg.ts).
  import { onDestroy, onMount, tick, untrack } from "svelte";
  import {
    desktopMouse, desktopPress, desktopSteadyKeys, desktopTakeOver, desktopType, desktopTypeStop, desktopAllowTyping, desktopSignOut, listConnections, saveConnection, notifyChanged,
    writeText, type McpPaneReq,
  } from "./api";
  import { addLine, clock, keysText, logText, noteText, type LogLine } from "./consolelog";
  import { refusalKind } from "./autoreconnect";
  import { missing, modelText, putStep, stepLines, stepsText, whyText, type Model, type StepEvent, type Steps } from "./consolesteps";
  import SendText from "./SendText.svelte";
  import { Asks, fromPage, pageIdle, pageShot, pageState, type PageState } from "./consolemsg";
  import { DeskLink, type DesktopOpen } from "./desklink.svelte";
  import DeskAgentBar from "./DeskAgentBar.svelte";
  import DeskPrompts from "./DeskPrompts.svelte";
  import DeskOff from "./DeskOff.svelte";
  import McpBar from "./McpBar.svelte";
  import McpChip from "./McpChip.svelte";
  import ClaimsChip from "./ClaimsChip.svelte";

  let { open, title = "", color, active = false, onsession, onabort, onclosed, onoff, onwaiting, onretype }: {
    open: DesktopOpen;
    title?: string;
    color?: string;
    active?: boolean;
    onsession?: (sid: string) => void;
    onabort?: () => void;
    onclosed?: (reason: string) => void;
    onoff?: (off: boolean) => void;
    onretype?: () => void;
    onwaiting?: (waiting: boolean) => void;
  } = $props();

  /** The page's console socket must open within this, or something is wrong with the page. */
  const PAGE_TIMEOUT = 45_000;

  let frameEl = $state<HTMLIFrameElement | null>(null);
  /** The page in the frame; null = none. `n` makes a new frame for every load. */
  let page = $state<{ url: string; origin: string; n: number } | null>(null);
  let loads = 0;
  let pageTimer: ReturnType<typeof setTimeout> | undefined;
  /** The address to load again after "Take over". */
  let lastUrl = "";

  // Keys: the switch in the status bar, the Send text box, and what is being typed.
  let steady = $state(true);
  let hold = $state(10);
  /** What happened to the connection, over all of this tab's connections. */
  let log = $state.raw<LogLine[]>([]);
  let logShown = $state(false);
  let logins = 0;
  // How far this connection got, and what the iLO says it is.
  let steps = $state.raw<Steps>({});
  let model = $state.raw<Model | null>(null);
  /** The user allowed typing on an iLO Charon doesn't know; for this connection. The proxy
   *  (bridge/web.rs) is what blocks; this only shows it. */
  let allowed = $state(false);
  let asking = $state(false);
  let allowError = $state("");
  const viewOnly = $derived(!!model?.viewOnly && !allowed);
  /** The page's own login form is on screen. */
  let loginForm = $state(false);
  let frameLoads = 0;
  let pictureTimer: ReturnType<typeof setTimeout> | undefined;
  const step = (e: StepEvent) => { steps = putStep(steps, e); };
  const say = (text: string) => { log = addLine(log, text, Date.now()); };
  let sending = $state(false);
  let typing = $state<{ sent: number; total: number } | null>(null);
  let agentTyping = false;
  /** Where the agent last put the pointer, console pixels, and the picture's place in the frame. */
  let agentPtr = $state<{ x: number; y: number } | null>(null);
  let shape = $state<PageState | null>(null);
  const agentDot = $derived(agentPtr && shape?.rect && shape.width && shape.height
    ? { left: shape.rect.x + (agentPtr.x * shape.rect.w) / shape.width, top: shape.rect.y + (agentPtr.y * shape.rect.h) / shape.height } : null);

  const asks = new Asks((m) => post(m));
  function post(m: Record<string, unknown>) {
    if (page) frameEl?.contentWindow?.postMessage(m, page.origin);
  }

  function load(url: string) {
    lastUrl = url;
    page = { url, origin: new URL(url).origin, n: ++loads };
    frameLoads++;
    clearTimeout(pageTimer);
    pageTimer = setTimeout(() => {
      const m = missing(steps);
      if (m) step({ step: m.step, ok: false, why: m.why });
      pageFailed(`the iLO's page did not open its console${m ? ` (${whyText(m.why)})` : ""}`);
    }, PAGE_TIMEOUT);
  }
  /** The page can't work: sign out now, so no session stays on the iLO. */
  function pageFailed(why: string) {
    unload(why);
    // What was found out about an unknown iLO is what matters now.
    if (model?.viewOnly) logShown = true;
    link.lost(why, false);
    // Trying again signs out first by itself.
    if (!link.retry) signOut();
  }
  function signOut() { desktopSignOut(open.sid).catch(() => {}); }
  /** The frame loaded something. A page that doesn't answer has no script of Charon's, so
   *  it is not the console page: the page went somewhere else by itself. */
  async function onload() {
    const n = ++frameLoads;
    if (!model?.viewOnly) return;
    const there = await asks.ask("info", {}, 4000).then(() => true, () => false);
    if (there || n !== frameLoads || !page || status !== "connecting") return;
    step({ step: "page", ok: false, why: "redirected" });
    pageFailed("the iLO sent the console page somewhere else");
  }
  /** Wait for the first picture; the console stays open without one. */
  function watchPicture(since = Date.now()) {
    clearTimeout(pictureTimer);
    pictureTimer = setTimeout(async () => {
      if (status !== "up") return;
      const s = await pageNow().catch(() => null);
      if (status !== "up") return;
      if (s?.frames_total) { step({ step: "picture", ok: true }); return; }
      const waited = Date.now() - since;
      if (waited > 10_000) step({ step: "picture", ok: false, why: s && !s.found ? "no_canvas" : s && !s.page_visible ? "not_shown" : "no_picture" });
      watchPicture(since);
    }, Date.now() - since > 10_000 ? 3000 : 500);
  }
  async function allowTyping() {
    allowError = "";
    try { await desktopAllowTyping(open.sid); }
    catch (e) { allowError = String(e); return; }
    allowed = true; asking = false;
    say("typing allowed for this connection");
    tick().then(focusTerm);
  }
  function unload(why: string) {
    clearTimeout(pageTimer);
    clearTimeout(pictureTimer);
    page = null; typing = null; agentPtr = null;
    allowed = false; asking = false; allowError = ""; loginForm = false;
    asks.drop(why);
  }

  // Connecting, prompts, reconnect and agent control (desklink.svelte.ts).
  // svelte-ignore state_referenced_locally
  const link: DeskLink = new DeskLink({
    open, title: () => title,
    start: async (c) => {
      steady = c.settings.steady_keys !== false; hold = c.settings.key_hold_ms ?? 10;
      say(logins++ ? "signed in to the iLO again (new session)" : "signed in to the iLO");
      load(c.url);
    },
    stop: () => unload("the console was closed"),
    onevent: (e) => {
      if (e.kind === "typing") { typing = e.sent === null ? null : { sent: e.sent, total: e.total }; return; }
      if (e.kind === "model") { model = { name: e.name, firmware: e.firmware, viewOnly: e.view_only }; return; }
      if (e.kind === "step") {
        // A new connection starts the list again.
        if (e.step === "tls") { steps = {}; model = null; }
        step(e);
        return;
      }
      if (e.kind === "note") { const t = noteText(e.what, e.ms); if (t) say(t); return; }
      if (!page) return; // an earlier page's end
      switch (e.kind) {
        case "connected":
          clearTimeout(pageTimer);
          say("console connected");
          link.up();
          watchPicture();
          if (active) focusTerm();
          break;
        case "refused":
          // The page would show a dialog of its own, with "Acquire" as the default.
          if (e.reason.code === "page_failed") { pageFailed(e.reason.message); link.code = e.reason.code; break; }
          unload(e.reason.message);
          link.code = e.reason.code;
          // An iLO Charon doesn't know is never taken over.
          if (e.reason.code === "in_use" && !model?.viewOnly) { link.status = "inuse"; link.message = ""; break; }
          if (model?.viewOnly) logShown = true;
          link.showClosed(e.reason.message);
          signOut();
          break;
        case "closed": {
          const why = e.error || "the console connection was lost", code = e.reason?.code;
          say(`console connection ended: ${why}`);
          unload(why);
          link.code = code;
          // For a reason that trying again doesn't change: Reconnect signs in anew, once. The
          // sign-in that is left, if any, is of no more use.
          if (refusalKind(code ?? "error") === "stop") { link.showClosed(why); signOut(); }
          else link.lost(why, link.status === "up");
          break;
        }
      }
    },
    mcp: mcpDo,
    onrevoked: () => { agentPtr = null; if (agentTyping) stopTyping(); },
    onsession: (sid) => onsession?.(sid), onabort: () => onabort?.(), onclosed: (why) => onclosed?.(why), onoff: (off) => onoff?.(off), onwaiting: (w) => onwaiting?.(w), onretype: () => onretype?.(),
  });
  const status = $derived(link.status);
  $effect(() => { if (link.offNote) untrack(() => say(link.offNote)); });

  async function takeOver() {
    link.status = "connecting";
    try { await desktopTakeOver(open.sid); load(lastUrl); }
    catch { link.reconnect(); }
  }

  const stopTyping = () => { desktopTypeStop(open.sid).catch(() => {}); };

  /** How keys are sent: at once in this tab, and kept in the connection. */
  async function setKeys(on: boolean, ms: number) {
    steady = on; hold = ms;
    say(keysText(on, ms));
    try {
      await desktopSteadyKeys(open.sid, on, ms);
      const n = open.nodeId ? (await listConnections()).find((x) => x.id === open.nodeId) : undefined;
      if (n?.kind !== "ilo") return;
      await saveConnection({ ...n, settings: { ...n.settings, desktop: { ...n.settings.desktop, steady_keys: on, key_hold_ms: ms } } });
      notifyChanged("connections");
    } catch (e) { console.warn("[charon] console: steady keys not saved", e); }
  }

  // ---- agent control (MCP desktop tools): the page has the picture, Rust sends input

  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
  async function pageNow(): Promise<PageState> { return (shape = pageState(await asks.ask("info"))); }
  /** One wheel notch, as a browser reports it and the iLO's page passes it on. */
  const NOTCH = 100;

  async function mcpDo(p: McpPaneReq): Promise<Record<string, unknown>> {
    const layout = link.info?.settings.key_layout;
    switch (p.op) {
      case "info": {
        const base = { kind: "ilo", state: status, view_only: viewOnly || undefined, message: link.message || undefined, via: link.info?.via ?? undefined, pointer: agentPtr };
        if (status !== "up") return base;
        const { rect, dpr, ...s } = await pageNow();
        return { ...base, ...s, view_scale: rect && s.width ? +((rect.w * dpr) / s.width).toFixed(3) : null };
      }
      case "screenshot": {
        const { rect: _, dpr: __, ...s } = pageShot(await asks.ask("shot", { scale: p.scale ?? 0.5 }));
        return { ...s };
      }
      case "wait_idle": {
        const limit = (p.timeout_s ?? 10) * 1000;
        const { rect: _, dpr: __, ...s } = pageIdle(await asks.ask("idle", { limit }, limit + 3000));
        return { ...s, note: s.idle ? "the picture stayed still for 500 ms" : "the picture was still changing" };
      }
      case "move": case "click": case "scroll": {
        const { width, height } = await pageNow();
        if (!width || !height) throw new Error("nothing on screen yet");
        const x = Math.max(0, Math.min(width - 1, Math.round(p.x ?? 0))), y = Math.max(0, Math.min(height - 1, Math.round(p.y ?? 0)));
        const at = (buttons = 0, wheel = 0) => desktopMouse(open.sid, { x, y, width, height, buttons, wheel });
        agentPtr = { x, y };
        await at();
        if (p.op === "click") {
          const btn = p.button === "right" ? 2 : p.button === "middle" ? 4 : 1;
          for (let i = 0; i < (p.double ? 2 : 1); i++) {
            if (i) await sleep(80);
            try { await sleep(20); await at(btn); await sleep(50); } finally { await at(); }
          }
        }
        if (p.op === "scroll" && p.dy) {
          for (let i = 0; i < Math.min(50, Math.abs(p.dy)); i++) { await at(0, p.dy > 0 ? NOTCH : -NOTCH); await sleep(15); }
        }
        return { x, y, ...(p.op === "click" ? { released: true } : {}), desktop_width: width, desktop_height: height };
      }
      case "type": {
        agentTyping = true;
        try {
          const r = await desktopType({ id: open.sid, text: p.text ?? "", layout, delay_ms: link.info?.settings.key_delay_ms ?? undefined });
          if (r.cancelled) throw new Error(`stopped by the user after ${r.sent} of ${r.total} keys`);
          return { typed: r.sent };
        } finally { agentTyping = false; }
      }
      case "key":
        await desktopPress(open.sid, p.keys ?? [], layout ?? undefined);
        return { keys: (p.keys ?? []).join("+") };
    }
  }

  function onMessage(e: MessageEvent) {
    const m = page && fromPage(e, frameEl?.contentWindow, page.origin);
    if (!m) return;
    switch (m.kind) {
      case "reply": asks.answer(m); break;
      case "login":
        if (status === "up") { loginForm = m.shown; break; }
        if (!m.shown) break;
        step({ step: "page", ok: false, why: "login_form" });
        pageFailed("the iLO's page asks for a login of its own instead of showing the console. Don't type a password there: Charon had already signed in");
        break;
      case "sendtext": if (status === "up" && !viewOnly) sending = true; break;
      case "focus": frameEl?.dispatchEvent(new FocusEvent("focusin", { bubbles: true })); break; // App: the active split pane
    }
  }

  // ---- tab plumbing (App.svelte treats this like a Terminal)

  export function reconnect() { say("Reconnect pressed"); link.reconnect(); }
  export function disconnect() { if (!link.off) say("Disconnect pressed"); link.disconnect(); }
  /** The user disconnected this tab. */
  export function isOff(): boolean { return link.off; }
  export async function detach(): Promise<undefined> { link.detach(); return undefined; }
  export function undetach() { link.undetach(); }
  export function focusTerm() {
    frameEl?.focus({ preventScroll: true });
    post({ charon: "focus" });
  }
  export function cellSize(): { w: number; h: number } | null { return null; }
  export function filesShown(): boolean { return false; }
  export function setFiles(_on: boolean) {}
  export function sessionOf(): string | null { return open.sid; }

  function onkeydown(e: KeyboardEvent) {
    // A key that is still held would press the button again and again.
    if (e.repeat && (e.key === "Enter" || e.key === " ") && (e.target as HTMLElement).tagName === "BUTTON") { e.preventDefault(); return; }
    // The page's script catches it while the console has the keyboard.
    if (e.ctrlKey && e.shiftKey && !e.altKey && e.code === "KeyV" && status === "up" && !viewOnly && !sending) { e.preventDefault(); sending = true; }
  }

  $effect(() => { if (active && status === "up") tick().then(focusTerm); });

  onMount(() => {
    window.addEventListener("message", onMessage);
    link.mount();
  });
  onDestroy(() => {
    window.removeEventListener("message", onMessage);
    link.destroy();
  });
</script>

<!-- svelte-ignore a11y_no_static_element_interactions -->
<div class="desk" style:--session-color={color ?? "var(--accent)"} {onkeydown}>
  <DeskAgentBar {link} />
  <McpBar session={open.sid} />
  <div class="screen">
    {#if page}
      {#key page.n}
        <!-- Scripts and its own origin, nothing else: no pop-ups, downloads, dialogs or leaving the frame. -->
        <iframe bind:this={frameEl} {onload} inert={loginForm} src={page.url} title="iLO console {title}" sandbox="allow-scripts allow-same-origin allow-forms" referrerpolicy="no-referrer"></iframe>
      {/key}
    {/if}
    {#if agentDot && link.granted}
      <div class="agent-ptr" style:left="{agentDot.left}px" style:top="{agentDot.top}px"></div>
    {/if}
    {#if status === "up" && loginForm}
      <div class="cover"><div class="idle">
        <p class="err">The iLO's page is showing a login form of its own.</p>
        <p class="dim">Don't type a password there. Charon signs in for you: press Reconnect.</p>
        <p><button type="button" onclick={reconnect}>Reconnect</button></p>
      </div></div>
    {/if}
    {#if status !== "up"}
      <div class="cover">
        <div class="idle">
          {#if status === "inuse"}
            <p class="err">Someone else is using this console.</p>
            <p class="dim">Taking over ends their console session. The server itself is not affected.</p>
            <p><button type="button" onclick={() => link.showClosed("the console is in use")}>Cancel</button>
              <button type="button" class="danger" onclick={takeOver}>Take over</button></p>
          {:else if status === "connecting"}<p>Connecting to {link.info?.host ?? open.host ?? title}{link.info?.via ? ` via ${link.info.via}` : ""}…</p>
          {:else if status === "closed"}<DeskOff {link} {active} onreconnect={reconnect} />
          {/if}
        </div>
      </div>
    {/if}
  </div>

  <DeskPrompts {link} {title} />
  {#if status === "up" && asking && viewOnly}
    <div class="ask" role="alertdialog" aria-label="Allow typing">
      <p>Charon doesn't know the console of this iLO ({modelText(model)}). A key could arrive as another key.
        Once allowed, your keys and mouse, agents you gave control, and the page's own buttons (power too) reach the server, until this connection ends.</p>
      {#if allowError}<p class="err">{allowError}</p>{/if}
      <p class="buttons"><button type="button" onclick={() => { asking = false; allowError = ""; }}>Cancel</button>
        <button type="button" class="danger" onclick={allowTyping}>Allow typing</button></p>
    </div>
  {/if}
  {#if status === "up" && sending && !viewOnly}
    <SendText sid={open.sid} settings={link.info?.settings ?? {}} {typing} onclose={() => { sending = false; tick().then(focusTerm); }} />
  {:else if status === "up" && typing}
    <div class="typing"><span>Typing {typing.sent} of {typing.total} keys…</span><button type="button" onclick={stopTyping}>Cancel</button></div>
  {/if}

  {#if logShown}
    <div class="log">
      <div class="logbar"><span>Connection list. Times only, never keys or text.</span><span class="spacer"></span>
        <button type="button" onclick={() => writeText(stepsText(steps, model) + "\n" + logText(log, keysText(steady, hold)))}>Copy</button>
        <button type="button" onclick={() => (logShown = false)}>Close</button></div>
      <div class="lists">
      <table><tbody>{#each stepLines(steps, model) as l (l.id)}
        <tr class={l.state}><td>{l.state === "waiting" ? "–" : l.state}</td><td>{l.label}</td><td>{l.note}</td></tr>
      {/each}</tbody></table>
      <ul>{#each [...log].reverse() as l}<li><span class="at">{clock(l.at)}</span> {l.text}</li>{/each}</ul>
      </div>
    </div>
  {/if}

  <div class="status" class:up={status === "up"} class:closed={status === "closed"}>
    <span class="dot"></span>
    <span>iLO {link.info ? `${link.info.host}:${link.info.port}` : open.host ?? ""}{link.info?.via ? ` via ${link.info.via}` : ""}</span>
    {#if model}<span class="model" title={viewOnly || allowed ? "Charon doesn't know this iLO's console" : undefined}>{modelText(model)}</span>{/if}
    {#if status === "up" && viewOnly}
      <span class="badge">View only</span>
      <button type="button" onclick={() => (asking = !asking)} aria-expanded={asking}>Allow typing…</button>
    {/if}
    <McpChip session={open.sid} />
    <ClaimsChip />
    <span class="spacer"></span>
    {#if status === "up" && !viewOnly}
      <label class="steady" title="Sends each key as a short tap, so a slow network can't make the server repeat it. Off = as the iLO's own page sends keys.">
        <input type="checkbox" checked={steady} onchange={(e) => setKeys(e.currentTarget.checked, hold)} /> steady keys</label>
      <select value={hold} disabled={!steady} onchange={(e) => setKeys(steady, Number(e.currentTarget.value))} aria-label="How a key is sent"
        title="How a key goes to the iLO. 10 ms: down, then up 10 ms later. Together: both in one packet, so a network stall can't fall between them; try it if characters still repeat, and go back if characters go missing.">
        <option value={10}>10 ms</option>
        <option value={0}>together</option>
        {#if hold !== 10 && hold !== 0}<option value={hold}>{hold} ms</option>{/if}
      </select>
      <button type="button" onclick={() => (sending = !sending)} title="Type a text into the console (Ctrl+Shift+V)">Send text</button>
    {/if}
    <button type="button" onclick={() => (logShown = !logShown)} aria-expanded={logShown} title="Stalls, reconnects and late key-ups in this tab">Connection list</button>
    {#if !link.off}
      <button type="button" class="conn" onclick={disconnect} title="Log out of the iLO and leave the tab open">Disconnect</button>
    {/if}
    <button type="button" class="conn" onclick={reconnect} title="Log out of the iLO and connect again">Reconnect</button>
  </div>
</div>

<style>
  .desk { display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--term-bg); }
  .screen { flex: 1; min-height: 0; position: relative; display: flex; }
  iframe { flex: 1; min-width: 0; border: 0; display: block; }
  /* Over the page until its console is open, so its own login form or notices never show. */
  .cover { position: absolute; inset: 0; display: flex; background: var(--term-bg); }
  .idle { margin: auto; text-align: center; color: var(--fg-dim); font-size: 13px; }
  .idle .err { color: var(--danger); max-width: 70ch; }
  .dim { color: var(--fg-dim); }
  .agent-ptr { position: absolute; width: 14px; height: 14px; margin: -7px 0 0 -7px; border: 2px solid var(--danger); border-radius: 50%; pointer-events: none; }
  .typing { display: flex; align-items: center; gap: 8px; padding: 5px 10px; background: var(--bg-raised); border-top: 1px solid var(--line); font-size: 12px; }
  .log { background: var(--bg-raised); border-top: 1px solid var(--line); font-size: 12px; max-height: 45%; display: flex; flex-direction: column; }
  .logbar { display: flex; align-items: center; gap: 8px; padding: 4px 10px; color: var(--fg-dim); }
  .lists { overflow: auto; }
  .log ul { margin: 0; padding: 6px 10px; list-style: none; }
  .log table { border-collapse: collapse; margin: 0 10px; }
  .log td { padding: 1px 12px 1px 0; vertical-align: top; }
  .log td:first-child { color: var(--fg-dim); }
  .log .ok td:first-child { color: var(--ok); } .log .failed td:first-child { color: var(--danger); }
  .ask { padding: 8px 10px; background: var(--bg-raised); border-top: 1px solid var(--line); font-size: 12px; }
  .ask p { margin: 0 0 6px; max-width: 90ch; } .ask .err { color: var(--danger); } .ask .buttons { margin: 0; display: flex; gap: 8px; }
  .badge { border: 1px solid var(--warn); color: var(--warn); border-radius: 3px; padding: 0 5px; }
  .at { color: var(--fg-dim); font-variant-numeric: tabular-nums; }
  .status select { font-size: 11px; padding: 0 2px; }
  .steady { display: flex; align-items: center; gap: 4px; }
  .steady input { margin: 0; }
  .danger { border-color: var(--danger); }
  .status { font-size: 11px; color: var(--fg-dim); padding: 2px 8px; border-top: 1px solid var(--line); display: flex; align-items: center; gap: 8px; }
  .spacer { flex: 1; }
  .status button { padding: 0 8px; font-size: 11px; }
  .status .conn { color: var(--fg); }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--fg-dim); }
  .up .dot { background: var(--ok); } .closed .dot { background: var(--danger); }
</style>

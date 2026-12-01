<script module lang="ts">
  /** What an RDP/VNC tab opens. `sid` is the session id, kept when the tab moves windows. */
  export interface DesktopOpen {
    kind: "rdp" | "vnc";
    sid: string;
    nodeId?: string; host?: string; port?: number; user?: string;
  }
  // The IronRDP wasm module (6 MB) loads once, the first time an RDP tab connects.
  type RdpModule = typeof import("@devolutions/iron-remote-desktop-rdp");
  let rdpModule: Promise<RdpModule> | null = null;
  function loadRdp(): Promise<RdpModule> {
    rdpModule ??= import("@devolutions/iron-remote-desktop-rdp").then(async (m) => { await m.init("WARN"); return m; });
    rdpModule.catch(() => (rdpModule = null));
    return rdpModule;
  }
</script>

<script lang="ts">
  // An RDP or VNC desktop in a tab (Round 4). The client runs here (IronRDP's wasm
  // backend / noVNC) and talks to Charon's local bridge over a single-use
  // WebSocket route from `desktop_connect`; the bridge dials (directly or through
  // the jump host), checks the certificate (TOFU) and, for VNC, logs in.
  import { onMount, onDestroy, tick } from "svelte";
  import type RFB from "@novnc/novnc";
  import {
    desktopConnect, desktopCertAnswer, desktopRevoke, onDesktopCert, onDesktopEvent, onDesktopGrant, onHostKeyPrompt, sshHostKeyAnswer,
    onMcpDesktop, mcpAnswer, sessionClose, isOpenError, vaultSet, linkCredential, notifyChanged, readText, writeText,
    desktopFilesList, desktopFileRead, desktopSaveTarget, desktopFileWrite,
    type CertPrompt, type HostKeyPrompt, type DesktopConnected, type McpDesktopReq, type ResizeMode,
  } from "./api";
  import { open as pickOpen } from "@tauri-apps/plugin-dialog";
  import { addDropTarget } from "./filedrop";
  import { chunks, describeSet, fileMeta, fmtBytes } from "./rdpfiles";
  import { nextRetry, retryText, worthRetrying, type Retry } from "./autoreconnect";
  import { SCANCODES, codeFor, comboPlan, desktopPoint, hashPixels, keysymFor, keysymForChar, rdpSize, rdpTextPlan } from "./desktopkeys";
  import McpBar from "./McpBar.svelte";
  import McpChip from "./McpChip.svelte";

  let { open, title = "", color, active = false, onsession, onabort, onclosed }: {
    open: DesktopOpen;
    title?: string;
    color?: string;
    active?: boolean;
    onsession?: (sid: string) => void;
    /** The user rejected the certificate / host key: close the tab. */
    onabort?: () => void;
    onclosed?: (reason: string) => void;
  } = $props();

  type Status = "connecting" | "cert" | "hostkey" | "auth" | "up" | "closed";
  let status = $state<Status>("connecting");
  let message = $state("");
  let paneEl = $state<HTMLDivElement | null>(null);
  let canvasEl = $state<HTMLCanvasElement | null>(null);
  let vncEl = $state<HTMLDivElement | null>(null);
  let paneW = $state(0), paneH = $state(0);
  let info = $state<DesktopConnected | null>(null);
  /** Desktop size in desktop pixels (RDP: the canvas; VNC: the framebuffer). */
  let desk = $state({ w: 0, h: 0 });
  /** View: "fit" scales the desktop into the pane, "1:1" shows it pixel for pixel (scrolls). */
  let view = $state<"fit" | "1:1">("fit");
  const mode = $derived<ResizeMode>(info?.settings.resize ?? "dynamic");
  const viewOnly = $derived(open.kind === "vnc" && info?.settings.view_only === true);

  // Prompts.
  let cert = $state<CertPrompt | null>(null);
  let certAnswered = $state(false);
  let hostkey = $state<HostKeyPrompt | null>(null);
  let authUser = $state(""), authPw = $state(""), saveAs = $state(""), authError = $state("");
  let pwEl = $state<HTMLInputElement | null>(null);

  // Agent control (MCP desktop tools).
  let granted = $state(false);
  let grantEnds = $state<number | null>(null);
  let grantTimer: ReturnType<typeof setTimeout> | undefined;
  let now = $state(Date.now());
  let clock: ReturnType<typeof setInterval> | undefined;
  /** Where the agent last put the pointer (desktop pixels), drawn in its own colour. */
  let agentPtr = $state<{ x: number; y: number } | null>(null);
  let userPtr: { x: number; y: number } | null = null;

  type RdpSession = Awaited<ReturnType<InstanceType<RdpModule["Backend"]["SessionBuilder"]>["connect"]>>;
  let rdp: RdpSession | null = null;
  let rdpMod: RdpModule | null = null;
  let rfb: RFB | null = null;
  let handedOff = false;
  let destroyed = false;
  let unlisten: (() => void)[] = [];
  let attemptUnlisten: (() => void)[] = [];
  let lastClipIn = "", lastClipOut = "";

  // RDP clipboard files (copy/paste and drag-and-drop, like mstsc): the web
  // client's provider moves the bytes; files land where the user picks.
  type FtProvider = InstanceType<RdpModule["RdpFileTransferProvider"]>;
  type RemoteFile = Parameters<FtProvider["downloadFile"]>[0];
  let ft = $state<FtProvider | null>(null);
  /** Files the remote copied, waiting for "Save to…". */
  let incoming = $state<RemoteFile[] | null>(null);
  /** What a transfer is doing now / did last. */
  let xfer = $state<{ text: string; busy: boolean; err?: boolean } | null>(null);
  let dropping = $state(false);
  /** RDP shared folders: what the bridge says about them this connection. */
  let drivesNote = $state<{ ok: boolean; text: string } | null>(null);

  // Auto-reconnect after an unexpected drop (autoreconnect.ts).
  let retry = $state<Retry | null>(null);
  let retryTimer: ReturnType<typeof setTimeout> | undefined;
  /** Tries since the last good connection (0 = not in a retry run). */
  let attempts = 0;

  function cancelRetry() { clearTimeout(retryTimer); retryTimer = undefined; retry = null; }
  /** The connection was lost (or a retry failed): try again later, or say why and stop. */
  function lost(why: string, wasUp: boolean) {
    cancelRetry();
    const next = !destroyed && !handedOff && worthRetrying({ clean: false, wasUp: wasUp || attempts > 0, why }) ? nextRetry(attempts, Date.now()) : null;
    showClosed(why);
    if (!next) { attempts = 0; return; }
    retry = next;
    console.info(`[charon] desktop: ${open.kind} connection lost (${why}); retry ${next.attempt} in ${next.at - Date.now()} ms`);
    retryTimer = setTimeout(() => { retry = null; attempts = next.attempt; connect(); }, next.at - Date.now());
  }
  /** The user's Reconnect (button, tab menu): now, and a fresh retry count. */
  export function reconnect() { cancelRetry(); attempts = 0; connect(); }

  // ---- connect

  async function connect(password?: string, user?: string) {
    if (destroyed) return;
    clearTimeout(retryTimer); retry = null;
    disconnectClient();
    status = "connecting"; message = ""; cert = null; certAnswered = false; hostkey = null;
    for (const u of attemptUnlisten) u();
    attemptUnlisten = [
      await onDesktopCert(open.sid, (p) => { cert = p; certAnswered = false; status = "cert"; }),
      await onHostKeyPrompt(open.sid, (p) => { hostkey = p; status = "hostkey"; }),
      // Only "connected" matters here: IronRDP and noVNC report their own ends (and a
      // previous attempt's route may close after this one started).
      await onDesktopEvent(open.sid, (e) => {
        if (e.kind === "connected" && (status === "cert" || status === "hostkey")) status = "connecting";
        if (e.kind === "drives") drivesNote = { ok: e.ok, text: e.ok ? `drives: ${e.message}` : `drives not shared: ${e.message}` };
      }),
    ];
    let c: DesktopConnected;
    try {
      c = await desktopConnect({ id: open.sid, kind: open.kind, node_id: open.nodeId, host: open.host, port: open.port,
        user: user ?? open.user, password });
    } catch (e) {
      const oe = isOpenError(e) ? e : { kind: "error" as const, message: String(e), user: undefined };
      if (oe.kind === "need_credential") { attempts = 0; askCredentials(password !== undefined ? oe.message : "", oe.user ?? user); return; }
      if (attempts > 0) lost(oe.message, true); else showClosed(oe.message);
      return;
    }
    // The RDP password goes to the client and nowhere else (not into reactive state).
    const rdpPassword = c.password ?? "";
    drivesNote = c.drives_error ? { ok: false, text: `drives not shared: ${c.drives_error}` } : null;
    info = { ...c, password: null };
    onsession?.(open.sid);
    setGrant(c.control, c.control_expires_in_ms);
    try {
      if (open.kind === "rdp") await connectRdp(c, rdpPassword);
      else await connectVnc(c);
    } catch (e) {
      const why = errorText(e);
      console.info(`[charon] desktop: ${open.kind} connect failed: ${why}`);
      if ((status as Status) === "closed") return; // a close event already said why
      if (isWrongPassword(e, why)) { attempts = 0; askCredentials(why, c.user ?? undefined); return; }
      if (attempts > 0) lost(why, true); else showClosed(why);
    }
  }

  function showClosed(why: string) {
    if (status === "closed" && message === why) return;
    status = "closed"; message = why;
    cert = null; hostkey = null;
    onclosed?.(why);
  }

  /** IronRDP throws an IronError (kind() + backtrace()); everything else is an Error or a string. */
  function errorText(e: unknown): string {
    const ie = e as { kind?: () => number; backtrace?: () => string };
    if (ie && typeof ie.backtrace === "function") return ie.backtrace().split("\n")[0].trim() || "RDP error";
    return e instanceof Error ? e.message : String(e);
  }
  function isWrongPassword(e: unknown, why: string): boolean {
    const ie = e as { kind?: () => number };
    // IronErrorKind: WrongPassword = 1, LogonFailure = 2.
    if (ie && typeof ie.kind === "function" && (ie.kind() === 1 || ie.kind() === 2)) return true;
    return /password|authentication fail|logon fail/i.test(why);
  }

  function askCredentials(why: string, user?: string) {
    authError = why;
    authUser = user ?? authUser ?? "";
    authPw = "";
    status = "auth";
    tick().then(() => pwEl?.focus());
  }
  const defaultSaveName = () => `${title || open.host || "desktop"} (${open.kind})`;
  async function submitAuth(e: SubmitEvent) {
    e.preventDefault();
    const user = authUser.trim() || undefined;
    if (open.kind === "rdp" && !user) { authError = "a user name is required"; return; }
    const pw = authPw;
    authPw = "";
    if (saveAs.trim() && open.nodeId) {
      try {
        await vaultSet(saveAs.trim(), { kind: "password", value: pw });
        await linkCredential(open.nodeId, saveAs.trim(), user);
        notifyChanged("vault"); notifyChanged("connections");
        await connect(undefined, user);
        return;
      } catch (err) { authError = `could not save: ${String(err)}`; }
    }
    await connect(pw, user);
  }

  async function answerCert(accept: boolean) {
    if (!cert || certAnswered) return;
    certAnswered = true;
    await desktopCertAnswer(open.sid, accept).catch(() => {});
    if (!accept) { cert = null; onabort?.(); }
  }
  async function answerHostKey(accept: boolean) {
    if (!hostkey) return;
    const k = hostkey;
    await sshHostKeyAnswer(k.session, accept).catch(() => {});
    hostkey = null;
    if (accept) status = "connecting"; else onabort?.();
  }

  // ---- RDP

  function rdpInitialSize(): { width: number; height: number; scale: number } {
    const s = info?.settings;
    if (mode === "fixed" && s?.width && s?.height) return { width: s.width - (s.width % 2), height: s.height, scale: 100 };
    return rdpSize(paneW || 1280, paneH || 800, window.devicePixelRatio || 1);
  }

  async function connectRdp(c: DesktopConnected, password: string) {
    const m = await loadRdp();
    rdpMod = m;
    await tick();
    if (!canvasEl || destroyed) return;
    const B = m.Backend;
    const size = rdpInitialSize();
    let b = new B.SessionBuilder();
    b = b.username(c.user ?? "").password(password).destination(`${c.host}:${c.port}`)
      .proxyAddress(c.url).authToken("charon").serverDomain(c.settings.domain ?? "")
      .renderCanvas((trackFrames(canvasEl, false), canvasEl))
      .setCursorStyleCallbackContext(null)
      .setCursorStyleCallback((style: string, url?: string, x?: number, y?: number) => {
        if (!canvasEl) return;
        canvasEl.style.cursor = style === "hidden" ? "none" : style === "url" && url ? `url(${url}) ${Math.round(x ?? 0)} ${Math.round(y ?? 0)}, default` : "default";
      })
      .remoteClipboardChangedCallback((data: { items(): { mimeType(): string; value(): unknown }[] }) => {
        for (const it of data.items()) {
          if (it.mimeType() === "text/plain") {
            const text = String(it.value());
            lastClipIn = text; lastClipOut = text;
            writeText(text).catch(() => {});
          }
        }
      })
      .forceClipboardUpdateCallback(() => { pushClipboard(true); })
      .canvasResizedCallback(() => { if (canvasEl) desk = { w: canvasEl.width, h: canvasEl.height }; })
      .desktopSize(new B.DesktopSize(size.width, size.height));
    if (mode === "dynamic") b = b.extension(m.displayControl(true));
    const provider = new m.RdpFileTransferProvider({ chunkSize: 64 * 1024 });
    for (const ext of provider.getBuilderExtensions()) b = b.extension(ext);
    password = "";
    c.password = null;
    const session = await b.connect();
    if (destroyed || handedOff) { session.shutdown(); return; }
    rdp = session;
    provider.setSession(session);
    ft = provider;
    provider.on("files-available", (files) => { if (ft === provider) incoming = files.length ? files : null; });
    provider.on("error", (e) => { if (ft === provider) xfer = { text: `file transfer: ${e.fileName ? e.fileName + ": " : ""}${e.message}`, busy: false, err: true }; });
    provider.on("upload-progress", (p) => { if (ft === provider) xfer = { text: `remote is pasting ${p.fileName} · ${Math.round(p.percentage)}%`, busy: p.percentage < 100 }; });
    provider.on("upload-complete", (f) => { if (ft === provider) xfer = { text: `pasted ${f.name}`, busy: false }; });
    const ds = session.desktopSize();
    desk = { w: ds.width, h: ds.height };
    lastSize = `${ds.width}x${ds.height}`;
    status = "up"; message = ""; attempts = 0;
    if (active) focusTerm();
    session.run().then(
      // Ended by protocol (logoff, an admin's disconnect, another login): no retry.
      (t: { reason(): string }) => { if (rdp === session) { rdp = null; showClosed(t.reason() || "session ended"); } },
      (e: unknown) => { if (rdp === session) { rdp = null; lost(errorText(e), true); } },
    );
  }

  function rdpInputs(events: unknown[]) {
    if (!rdp || !rdpMod) return;
    const t = new rdpMod.Backend.InputTransaction();
    for (const e of events) t.addEvent(e as never);
    rdp.applyInputs(t);
  }
  const D = () => rdpMod!.Backend.DeviceEvent;

  async function pushClipboard(force = false) {
    if (status !== "up") return;
    let text: string;
    try { text = await readText(); } catch { return; }
    if (!text || (!force && text === lastClipOut)) return;
    lastClipOut = text;
    if (rdp && rdpMod) {
      const d = new rdpMod.Backend.ClipboardData();
      d.addText("text/plain", text);
      await rdp.onClipboardPaste(d).catch(() => {});
    } else if (rfb && text !== lastClipIn) {
      rfb.clipboardPasteFrom(text);
    }
  }

  // Resize: RDP Display Control follows the pane (debounced 200 ms).
  let lastSize = "";
  let resizeTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    const w = paneW, h = paneH;
    if (open.kind !== "rdp" || mode !== "dynamic" || status !== "up" || !w || !h || !active) return;
    clearTimeout(resizeTimer);
    resizeTimer = setTimeout(() => {
      const s = rdpSize(w, h, window.devicePixelRatio || 1);
      const key = `${s.width}x${s.height}`;
      if (!rdp || key === lastSize) return;
      lastSize = key;
      try { rdp.resize(s.width, s.height, s.scale, null, null); } catch (e) { console.info(`[charon] desktop: resize failed: ${errorText(e)}`); }
    }, 200);
  });

  // ---- VNC

  async function connectVnc(c: DesktopConnected) {
    const { default: RFBClass } = await import("@novnc/novnc");
    await tick();
    if (!vncEl || destroyed) return;
    const r = new RFBClass(vncEl, c.url, { shared: true });
    rfb = r;
    r.viewOnly = c.settings.view_only === true;
    r.focusOnClick = true;
    r.background = "var(--term-bg)";
    applyVncView(r);
    r.addEventListener("connect", () => {
      if (rfb !== r) return;
      status = "up"; message = ""; attempts = 0;
      measureVnc();
      const cv = vncCanvas();
      if (cv) trackFrames(cv, true);
      if (active) focusTerm();
    });
    r.addEventListener("disconnect", (ev: Event) => {
      if (rfb !== r) return;
      rfb = null;
      const clean = (ev as CustomEvent<{ clean: boolean }>).detail?.clean;
      if (status === "auth" || status === "closed") return;
      const wasUp = status === "up";
      if (clean) showClosed("disconnected"); else lost(message || "connection lost", wasUp);
    });
    r.addEventListener("securityfailure", (ev: Event) => {
      const d = (ev as CustomEvent<{ status: number; reason?: string }>).detail;
      const why = d?.reason || "the VNC server refused the login";
      if (/password|authentication/i.test(why)) askCredentials(why, c.user ?? undefined);
      else message = why;
    });
    r.addEventListener("clipboard", (ev: Event) => {
      const text = (ev as CustomEvent<{ text: string }>).detail?.text ?? "";
      lastClipIn = text; lastClipOut = text;
      writeText(text).catch(() => {});
    });
  }
  function applyVncView(r: RFB) {
    // dynamic: ask the server to follow the pane (ExtendedDesktopSize), scale when it can't;
    // fit: scale only; fixed / 1:1: pixel for pixel, scrolling.
    r.resizeSession = mode === "dynamic";
    r.scaleViewport = view === "fit" && mode !== "fixed";
    r.clipViewport = false;
  }
  $effect(() => { void view; void mode; if (rfb) applyVncView(rfb); });
  function vncCanvas(): HTMLCanvasElement | null { return vncEl?.querySelector("canvas") ?? null; }
  function measureVnc() { const cv = vncCanvas(); if (cv) desk = { w: cv.width, h: cv.height }; }

  // ---- shared

  function disconnectClient() {
    if (ft) { const p = ft; ft = null; try { p.dispose(); } catch { /* gone */ } }
    incoming = null; xfer = null;
    if (rdp) { const s = rdp; rdp = null; try { s.shutdown(); } catch { /* already gone */ } }
    if (rfb) { const r = rfb; rfb = null; try { r.disconnect(); } catch { /* already gone */ } }
  }

  /** The canvas the desktop is drawn on (RDP's own, or noVNC's). */
  function surface(): HTMLCanvasElement | null { return open.kind === "rdp" ? canvasEl : vncCanvas(); }

  // RDP canvas CSS size: fit = scaled into the pane, 1:1 / fixed = device pixels.
  const rdpStyle = $derived.by(() => {
    if (!desk.w || !desk.h) return "";
    const dpr = typeof window === "undefined" ? 1 : window.devicePixelRatio || 1;
    let w = desk.w / dpr, h = desk.h / dpr;
    if (view === "fit" && mode !== "fixed" && paneW && paneH) {
      const s = Math.min(paneW / desk.w, paneH / desk.h);
      w = desk.w * s; h = desk.h * s;
    }
    return `width:${w}px;height:${h}px`;
  });

  function onKey(e: KeyboardEvent) {
    if (status !== "up" || viewOnly) return;
    if (open.kind !== "rdp" || !rdp) return; // noVNC listens on its own canvas
    e.preventDefault(); e.stopPropagation();
    const down = e.type === "keydown";
    const sc = SCANCODES[e.code];
    if (sc !== undefined) {
      if (down && ["CapsLock", "NumLock", "ScrollLock", "KanaMode"].includes(e.code)) syncLocks(e);
      rdpInputs([down ? D().keyPressed(sc) : D().keyReleased(sc)]);
    } else if (e.key.length === 1) {
      rdpInputs([down ? D().unicodePressed(e.key) : D().unicodeReleased(e.key)]);
    }
  }
  function syncLocks(e: KeyboardEvent) {
    try { rdp?.synchronizeLockKeys(e.getModifierState("ScrollLock"), e.getModifierState("NumLock"), e.getModifierState("CapsLock"), e.getModifierState("KanaMode")); } catch { /* old server */ }
  }
  function rdpPoint(e: MouseEvent) {
    if (!canvasEl) return null;
    return desktopPoint(e.clientX, e.clientY, canvasEl.getBoundingClientRect(), canvasEl);
  }
  function onPointerMove(e: PointerEvent) {
    if (!rdp || viewOnly) return;
    const p = rdpPoint(e); if (!p) return;
    userPtr = p;
    rdpInputs([D().mouseMove(p.x, p.y)]);
  }
  function onPointerButton(e: PointerEvent) {
    if (!rdp || viewOnly) return;
    e.preventDefault();
    paneEl?.focus({ preventScroll: true });
    const p = rdpPoint(e);
    const ev = [] as unknown[];
    if (p) ev.push(D().mouseMove(p.x, p.y));
    ev.push(e.type === "pointerdown" ? D().mouseButtonPressed(e.button) : D().mouseButtonReleased(e.button));
    rdpInputs(ev);
  }
  function onWheel(e: WheelEvent) {
    if (!rdp || viewOnly) return;
    e.preventDefault();
    const vertical = e.deltaY !== 0;
    const amount = vertical ? e.deltaY : e.deltaX;
    rdpInputs([D().wheelRotations(vertical, -amount, e.deltaMode as 0 | 1 | 2)]);
  }
  function onFocusIn() { pushClipboard(); }
  function onFocusOut() { try { rdp?.releaseAllInputs(); } catch { /* gone */ } }

  function sendCtrlAltDel() {
    if (rfb) { rfb.sendCtrlAltDel(); return; }
    if (rdp) rdpInputs([D().keyPressed(0x1d), D().keyPressed(0x38), D().keyPressed(0xe053), D().keyReleased(0xe053), D().keyReleased(0x38), D().keyReleased(0x1d)]);
  }

  // ---- agent control

  function setGrant(on: boolean, ms: number | null) {
    clearTimeout(grantTimer);
    granted = on;
    grantEnds = on && ms !== null ? Date.now() + ms : null;
    if (!on) agentPtr = null;
    if (on && ms !== null) grantTimer = setTimeout(() => setGrant(false, null), ms);
  }
  async function revoke() { await desktopRevoke(open.sid).catch(() => {}); setGrant(false, null); }
  const grantLeft = $derived(grantEnds === null ? "" : (() => {
    const s = Math.max(0, Math.round((grantEnds - now) / 1000));
    return s >= 60 ? `${Math.ceil(s / 60)} min left` : `${s}s left`;
  })());

  /** Where on screen a desktop pixel is (for the agent's pointer marker). */
  const agentDot = $derived.by(() => {
    void paneW; void paneH; void desk;
    const cv = agentPtr ? surface() : null;
    if (!agentPtr || !cv || !paneEl || !cv.width) return null;
    const r = cv.getBoundingClientRect(), pr = paneEl.getBoundingClientRect();
    return { left: r.left - pr.left + paneEl.scrollLeft + (agentPtr.x * r.width) / cv.width, top: r.top - pr.top + paneEl.scrollTop + (agentPtr.y * r.height) / cv.height };
  });

  function vncPointer(x: number, y: number, mask: number) {
    const sock = (rfb as unknown as { _sock: unknown })?._sock;
    if (!rfb || !sock) throw new Error("not connected");
    (rfb.constructor as typeof RFB).messages.pointerEvent(sock, x, y, mask);
  }
  const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

  // Frames drawn on the desktop canvas (RDP: IronRDP's putImageData; VNC: noVNC's
  // flip). MCP reports their age, so a picture that stopped updating is visible
  // as such instead of passing for an idle desktop.
  let frames = 0, lastFrameAt = 0;
  const noteFrame = () => { frames++; lastFrameAt = Date.now(); };
  function wrapContext(ctx: unknown) {
    const c = ctx as CanvasRenderingContext2D & { __charonFrames?: true };
    if (!c || typeof c.putImageData !== "function" || c.__charonFrames) return;
    c.__charonFrames = true;
    const put = c.putImageData, draw = c.drawImage;
    c.putImageData = function (this: CanvasRenderingContext2D, ...a: unknown[]) { noteFrame(); return (put as (...x: unknown[]) => void).apply(this, a); } as typeof c.putImageData;
    c.drawImage = function (this: CanvasRenderingContext2D, ...a: unknown[]) { noteFrame(); return (draw as (...x: unknown[]) => void).apply(this, a); } as typeof c.drawImage;
  }
  /** Count frames on `cv`. `existing`: the client already has its 2D context (noVNC). */
  function trackFrames(cv: HTMLCanvasElement, existing: boolean) {
    const t = cv as HTMLCanvasElement & { __charonTracked?: true };
    if (t.__charonTracked) return;
    t.__charonTracked = true;
    const orig = cv.getContext.bind(cv) as (type: string, opts?: unknown) => RenderingContext | null;
    (cv as unknown as { getContext: typeof orig }).getContext = (type, opts) => { const ctx = orig(type, opts); if (type === "2d") wrapContext(ctx); return ctx; };
    if (existing) wrapContext(orig("2d"));
  }
  const frameInfo = () => ({
    frame_age_ms: lastFrameAt ? Date.now() - lastFrameAt : null,
    frames_total: frames,
    page_visible: document.visibilityState === "visible",
    window_focused: document.hasFocus(),
  });
  /** The desktop size as drawn now (the cached `desk` lags a dynamic resize). */
  function liveSize(cv: HTMLCanvasElement | null): { w: number; h: number } {
    if (cv && cv.width && cv.height) {
      if (cv.width !== desk.w || cv.height !== desk.h) desk = { w: cv.width, h: cv.height };
      return { w: cv.width, h: cv.height };
    }
    return desk;
  }
  /** Press, hold briefly, release — separate input events, like a real click. */
  async function pointerClick(x: number, y: number, btn: number, times: number) {
    for (let i = 0; i < times; i++) {
      if (i > 0) await sleep(80);
      if (rdp) {
        rdpInputs([D().mouseMove(x, y), D().mouseButtonPressed(btn)]);
        await sleep(40);
        rdpInputs([D().mouseMove(x, y), D().mouseButtonReleased(btn)]);
      } else {
        const mask = btn === 0 ? 1 : btn === 1 ? 2 : 4;
        vncPointer(x, y, mask);
        await sleep(40);
        vncPointer(x, y, 0);
      }
      console.info(`[charon] desktop: mcp click ${x},${y} button=${btn} down+up sent`);
    }
  }

  async function mcpDo(p: McpDesktopReq): Promise<Record<string, unknown>> {
    if (p.op !== "info" && status !== "up") throw new Error(`the desktop is not connected (${status}${message ? ": " + message : ""})`);
    const cv = surface();
    const size = liveSize(cv);
    switch (p.op) {
      case "info": {
        const r = cv?.getBoundingClientRect();
        return { kind: open.kind, state: status, message: message || undefined, width: size.w, height: size.h,
          view_scale: r && size.w ? +(r.width * (window.devicePixelRatio || 1) / size.w).toFixed(3) : null,
          pointer: agentPtr ?? userPtr, resize_mode: mode, view_only: viewOnly, via: info?.via ?? undefined, ...frameInfo() };
      }
      case "screenshot": {
        if (!cv || !cv.width) throw new Error("nothing on screen yet");
        // Mid-update: let the burst finish (≤ 1 s) so the picture isn't half drawn.
        const t0 = Date.now();
        while (lastFrameAt && Date.now() - lastFrameAt < 150 && Date.now() - t0 < 1000) await sleep(50);
        const scale = p.scale ?? 0.5;
        const out = document.createElement("canvas");
        out.width = Math.max(1, Math.round(cv.width * scale)); out.height = Math.max(1, Math.round(cv.height * scale));
        const g = out.getContext("2d")!;
        g.imageSmoothingQuality = "high";
        g.drawImage(cv, 0, 0, out.width, out.height);
        const png = out.toDataURL("image/png").split(",")[1];
        return { png_b64: png, width: cv.width, height: cv.height, scale, image_width: out.width, image_height: out.height, ...frameInfo() };
      }
      case "wait_idle": {
        if (!cv) throw new Error("nothing on screen yet");
        // Changes = frames drawn (or, as a fallback, the picture's hash moving).
        const small = document.createElement("canvas"); small.width = 96; small.height = 60;
        const g = small.getContext("2d", { willReadFrequently: true })!;
        const sample = () => { g.drawImage(cv, 0, 0, small.width, small.height); return hashPixels(g.getImageData(0, 0, small.width, small.height).data); };
        const start = Date.now(), limit = (p.timeout_s ?? 10) * 1000, frames0 = frames;
        let last = sample(), lastCount = frames, since = Date.now();
        const done = (idle: boolean) => {
          const seen = frames - frames0;
          const fi = frameInfo();
          return { idle, waited_ms: Date.now() - start, frames_seen: seen, ...fi,
            note: seen > 0 ? "frames arrived while waiting; the desktop then stayed still"
              : !fi.page_visible ? "no frames arrived and the Charon window is hidden or minimised: the picture may be stale"
              : "no frames arrived: nothing on the desktop changed, or the server is not sending updates" };
        };
        while (Date.now() - start < limit) {
          await sleep(100);
          const h = sample();
          if (h !== last || frames !== lastCount) { last = h; lastCount = frames; since = Date.now(); }
          else if (Date.now() - since >= 500) return done(true);
        }
        return done(false);
      }
      case "move": case "click": case "scroll": {
        if (viewOnly) throw new Error("this VNC connection is view-only");
        const x = Math.max(0, Math.min(size.w - 1, Math.round(p.x ?? 0))), y = Math.max(0, Math.min(size.h - 1, Math.round(p.y ?? 0)));
        agentPtr = { x, y };
        const btn = p.button === "right" ? 2 : p.button === "middle" ? 1 : 0;
        const times = p.op === "click" ? (p.double ? 2 : 1) : 0;
        if (rdp) rdpInputs([D().mouseMove(x, y)]); else vncPointer(x, y, 0);
        if (times) await pointerClick(x, y, btn, times);
        if (p.op === "scroll" && p.dy) {
          if (rdp) rdpInputs([D().wheelRotations(true, -(p.dy * 120), 0)]);
          else {
            const wheel = p.dy > 0 ? 16 : 8;
            for (let i = 0; i < Math.min(50, Math.abs(p.dy)); i++) { vncPointer(x, y, wheel); vncPointer(x, y, 0); }
          }
        }
        return { x, y, ...(times ? { released: true } : {}), desktop_width: size.w, desktop_height: size.h };
      }
      case "type": {
        if (viewOnly) throw new Error("this VNC connection is view-only");
        const text = p.text ?? "";
        if (rdp) {
          for (const step of rdpTextPlan(text)) {
            if ("unicode" in step) rdpInputs([D().unicodePressed(step.unicode), D().unicodeReleased(step.unicode)]);
            else { const sc = SCANCODES[step.code]; rdpInputs([D().keyPressed(sc), D().keyReleased(sc)]); }
          }
        } else if (rfb) {
          for (const ch of text.replace(/\r\n/g, "\n")) { const k = keysymForChar(ch); rfb.sendKey(k, null, true); rfb.sendKey(k, null, false); }
        }
        return { typed: [...text].length };
      }
      case "key": {
        if (viewOnly) throw new Error("this VNC connection is view-only");
        const keys = p.keys ?? [];
        for (const step of comboPlan(keys)) {
          if (rdp) {
            const code = codeFor(step.name);
            if (code && SCANCODES[code] !== undefined) rdpInputs([step.down ? D().keyPressed(SCANCODES[code]) : D().keyReleased(SCANCODES[code])]);
            else rdpInputs([step.down ? D().unicodePressed(step.name) : D().unicodeReleased(step.name)]);
          } else if (rfb) {
            const k = keysymFor(step.name);
            if (k === null) throw new Error(`no VNC key for ${step.name}`);
            rfb.sendKey(k, codeFor(step.name), step.down);
          }
        }
        return { keys: keys.join("+") };
      }
    }
  }

  // ---- clipboard files (RDP)

  /** Save the files the remote copied into a folder the user picks. */
  async function saveIncoming() {
    const files = incoming, p = ft;
    if (!files || !p) return;
    const dir = await pickOpen({ directory: true, title: "Save the remote's files to" }).catch(() => null);
    if (typeof dir !== "string" || ft !== p) return;
    incoming = null;
    const total = files.filter((f) => !f.isDirectory).length;
    let done = 0, failed = 0;
    for (let i = 0; i < files.length; i++) {
      const f = files[i];
      try {
        const target = await desktopSaveTarget(dir, f.path ?? null, f.name, !!f.isDirectory);
        if (f.isDirectory) continue;
        xfer = { text: `saving ${done + 1}/${total}: ${f.name} (${fmtBytes(f.size)})`, busy: true };
        const blob = await p.downloadFile(f, i).completion;
        for (const c of chunks(blob.size)) {
          await desktopFileWrite(target, c.start, new Uint8Array(await blob.slice(c.start, c.end).arrayBuffer()));
          xfer = { text: `saving ${done + 1}/${total}: ${f.name} · ${Math.round((c.end / Math.max(1, blob.size)) * 100)}%`, busy: true };
        }
        done++;
      } catch (e) {
        failed++;
        console.info(`[charon] desktop: save ${f.name} failed: ${errorText(e)}`);
        xfer = { text: `${f.name}: ${errorText(e)}`, busy: false, err: true };
      }
    }
    if (ft === p) xfer = { text: `saved ${done} file${done === 1 ? "" : "s"} to ${dir}${failed ? ` · ${failed} failed` : ""}`, busy: false, err: failed > 0 };
  }

  /** Put local files/folders on the remote clipboard; the user pastes them there. */
  async function sendPaths(paths: string[]) {
    const p = ft;
    if (!p || !paths.length || status !== "up") return;
    try {
      xfer = { text: "reading files…", busy: true };
      const entries = await desktopFilesList(paths);
      const list = [];
      for (const e of entries) {
        const meta = fileMeta(e);
        const file = e.is_dir ? null : new File([await desktopFileRead(e.local)], e.name, { lastModified: e.last_modified });
        list.push({ ...meta, file });
      }
      if (ft !== p) return;
      p.uploadFiles(list);
      xfer = { text: `${describeSet(list)} on the remote clipboard: paste (Ctrl+V) where you want them`, busy: false };
      focusTerm();
    } catch (e) {
      xfer = { text: `send failed: ${errorText(e)}`, busy: false, err: true };
    }
  }
  async function pickAndSend() {
    const r = await pickOpen({ multiple: true, title: "Send files to the remote desktop" }).catch(() => null);
    const paths = Array.isArray(r) ? r : typeof r === "string" ? [r] : [];
    await sendPaths(paths);
  }

  // ---- tab plumbing (App.svelte treats this like a Terminal)

  /** Moving to another window: drop the connection, keep the session; the new window reconnects. */
  export async function detach(): Promise<undefined> {
    handedOff = true;
    cancelRetry();
    disconnectClient();
    return undefined;
  }
  /** The move failed: connect again here. */
  export function undetach() { handedOff = false; connect(); }
  export function focusTerm() {
    if (open.kind === "vnc") rfb?.focus({ preventScroll: true });
    else paneEl?.focus({ preventScroll: true });
  }
  export function cellSize(): { w: number; h: number } | null { return null; }
  export function filesShown(): boolean { return false; }
  export function setFiles(_on: boolean) {}
  export function sessionOf(): string | null { return open.sid; }

  $effect(() => { if (active && status === "up") tick().then(focusTerm); });

  onMount(async () => {
    clock = setInterval(() => (now = Date.now()), 1000);
    unlisten.push(await onDesktopGrant((g) => { if (g.session === open.sid) setGrant(g.granted, g.expires_in_ms); }));
    unlisten.push(await onMcpDesktop(async (p) => {
      if (p.session !== open.sid || handedOff) return;
      try { mcpAnswer(p.req_id, { ok: true, ...(await mcpDo(p)) }); }
      catch (e) { mcpAnswer(p.req_id, { ok: false, error: e instanceof Error ? e.message : String(e) }); }
    }));
    if (open.kind === "rdp" && paneEl) {
      unlisten.push(addDropTarget({ zone: "desktop", el: paneEl, hover: (on) => (dropping = on && status === "up"), drop: (paths) => { dropping = false; sendPaths(paths); } }));
    }
    const refocus = () => { if (active && document.hasFocus()) pushClipboard(); };
    window.addEventListener("focus", refocus);
    unlisten.push(() => window.removeEventListener("focus", refocus));
    connect();
  });

  onDestroy(() => {
    destroyed = true;
    cancelRetry();
    clearInterval(clock); clearTimeout(grantTimer); clearTimeout(resizeTimer);
    for (const u of [...unlisten, ...attemptUnlisten]) u();
    disconnectClient();
    if (!handedOff) {
      desktopRevoke(open.sid).catch(() => {});
      sessionClose(open.sid).catch(() => {});
    }
  });
</script>

<div class="desk" style:--session-color={color ?? "var(--accent)"}>
  {#if granted}
    <div class="agent" role="alert">
      <span class="tag">AGENT CONTROL</span>
      <span class="msg">An MCP agent can click and type on this desktop{grantLeft ? ` (${grantLeft})` : " until you revoke it or close the tab"}.</span>
      <button type="button" class="revoke" onclick={revoke}>Revoke</button>
    </div>
  {/if}
  {#if incoming || xfer}
    <div class="xfer" class:err={xfer?.err}>
      {#if incoming}
        <span>The remote copied {describeSet(incoming)}.</span>
        <button type="button" class="primary" onclick={saveIncoming}>Save to…</button>
        <button type="button" onclick={() => (incoming = null)} title="Leave them on the remote clipboard">Dismiss</button>
      {:else if xfer}
        <span class:busy={xfer.busy}>{xfer.text}</span>
        {#if !xfer.busy}<button type="button" onclick={() => (xfer = null)} aria-label="Dismiss">✕</button>{/if}
      {/if}
    </div>
  {/if}
  <McpBar session={open.sid} />
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div class="screen" class:dropping class:fit={view === "fit" && mode !== "fixed"} data-drop={open.kind === "rdp" ? "desktop" : undefined} bind:this={paneEl} bind:clientWidth={paneW} bind:clientHeight={paneH}
    tabindex="0" role="application" aria-label="{open.kind.toUpperCase()} desktop {title}"
    onkeydown={onKey} onkeyup={onKey} onfocusin={onFocusIn} onfocusout={onFocusOut}>
    {#if open.kind === "rdp"}
      <canvas bind:this={canvasEl} style={rdpStyle} hidden={status !== "up"}
        onpointermove={onPointerMove} onpointerdown={onPointerButton} onpointerup={onPointerButton}
        onwheel={onWheel} oncontextmenu={(e) => e.preventDefault()}></canvas>
    {:else}
      <div class="vnc" bind:this={vncEl} hidden={status !== "up"}></div>
    {/if}
    {#if agentDot && granted}
      <div class="agent-ptr" style:left="{agentDot.left}px" style:top="{agentDot.top}px"></div>
    {/if}
    {#if status !== "up"}
      <div class="idle">
        {#if status === "connecting"}<p>Connecting to {info?.host ?? open.host ?? title}{info?.via ? ` via ${info.via}` : ""}…</p>
        {:else if status === "closed"}<p class="err">{message || "disconnected"}</p>
          {#if retry}<p class="dim">{retryText(retry, now)} <button type="button" onclick={() => { cancelRetry(); attempts = 0; }}>Cancel</button></p>{/if}
          <p><button type="button" onclick={reconnect}>{retry ? "Reconnect now" : "Reconnect"}</button></p>
        {/if}
      </div>
    {/if}
  </div>

  {#if status === "cert" && cert}
    <div class="prompt">
      {#if cert.changed}
        <div class="p-title danger">The certificate of <span class="mono">{cert.host}:{cert.port}</span> CHANGED</div>
        <div class="p-note">It is not the one you accepted before (<span class="mono">{cert.changed}</span>). Windows hosts renew their own certificate now and then; anything else may mean the connection is being intercepted.</div>
      {:else}
        <div class="p-title">New certificate for <span class="mono">{cert.host}:{cert.port}</span></div>
      {/if}
      <div class="p-note">{cert.cert.subject}{cert.cert.self_signed ? " (self-signed)" : ` · issued by ${cert.cert.issuer}`}
        {#if cert.cert.not_after} · valid until {new Date(cert.cert.not_after * 1000).toLocaleDateString()}{#if cert.cert.not_after * 1000 < Date.now()} <span class="err">(expired)</span>{/if}{/if}</div>
      <div class="p-fp mono">SHA-256 {cert.cert.fingerprint}</div>
      <div class="p-btns">
        {#if certAnswered}<span class="dim">…</span>{/if}
        <button type="button" disabled={certAnswered} onclick={() => answerCert(false)}>Reject</button>
        <button type="button" class="primary" disabled={certAnswered} onclick={() => answerCert(true)}>{cert.changed ? "Replace & connect" : "Accept & save"}</button>
      </div>
    </div>
  {/if}
  {#if status === "hostkey" && hostkey}
    <div class="prompt">
      <div class="p-title">Unknown host key for the jump host <span class="mono">{hostkey.host}:{hostkey.port}</span></div>
      <div class="p-fp mono">{hostkey.key_type} {hostkey.fingerprint}</div>
      <div class="p-btns">
        <button type="button" onclick={() => answerHostKey(false)}>Reject</button>
        <button type="button" class="primary" onclick={() => answerHostKey(true)}>Accept &amp; save</button>
      </div>
    </div>
  {/if}
  {#if status === "auth"}
    <form class="auth" onsubmit={submitAuth}>
      <input class="user" placeholder={open.kind === "rdp" ? "user or DOMAIN\\user" : "user (if the server asks)"} bind:value={authUser} autocomplete="off" spellcheck="false" />
      <span class="who">@{info?.host ?? open.host ?? title}</span>
      <input type="password" placeholder="Password" bind:value={authPw} bind:this={pwEl} autocomplete="off" spellcheck="false" />
      {#if open.nodeId}
        <label class="save"><input type="checkbox" checked={saveAs !== ""} onchange={(e) => (saveAs = e.currentTarget.checked ? defaultSaveName() : "")} /> save to vault as</label>
        <input class="name" placeholder="name" bind:value={saveAs} disabled={saveAs === ""} spellcheck="false" />
      {/if}
      <button type="submit" disabled={!authPw}>Connect</button>
      {#if authError}<span class="err">{authError}</span>{/if}
    </form>
  {/if}

  <div class="status" class:up={status === "up"} class:closed={status === "closed"}>
    <span class="dot"></span>
    <span>{open.kind.toUpperCase()} {info ? `${info.host}:${info.port}` : open.host ?? ""}{info?.via ? ` via ${info.via}` : ""}</span>
    {#if status === "up" && desk.w}<span class="dim">{desk.w}×{desk.h}{mode === "dynamic" && open.kind === "rdp" ? " · follows the pane" : ""}{viewOnly ? " · view only" : ""}</span>{/if}
    {#if status === "up" && message}<span class="dim">{message}</span>{/if}
    {#if status === "up" && drivesNote}<span class="dim" class:drv-err={!drivesNote.ok} title={drivesNote.text}>{drivesNote.text}</span>{/if}
    <McpChip session={open.sid} />
    <span class="spacer"></span>
    {#if status === "up"}
      {#if mode !== "fixed"}
        <button type="button" onclick={() => (view = view === "fit" ? "1:1" : "fit")} title="Fit the desktop to the pane, or show it pixel for pixel">{view === "fit" ? "1:1" : "Fit"}</button>
      {/if}
      {#if open.kind === "rdp" && ft}<button type="button" onclick={pickAndSend} title="Put local files on the remote clipboard, then paste them in the remote desktop (or drop files onto it)">Send files…</button>{/if}
      {#if !viewOnly}<button type="button" onclick={sendCtrlAltDel} title="Send Ctrl+Alt+Del to the remote desktop">Ctrl+Alt+Del</button>{/if}
    {/if}
    {#if status === "up" || status === "connecting" || status === "closed"}
      <button type="button" onclick={reconnect} title="Drop the connection and connect again">Reconnect</button>
    {/if}
  </div>
</div>

<style>
  .desk { display: flex; flex-direction: column; height: 100%; min-height: 0; background: var(--term-bg); }
  .screen { flex: 1; min-height: 0; overflow: auto; position: relative; outline: none; display: flex; }
  .screen.fit { overflow: hidden; align-items: center; justify-content: center; }
  .screen:focus-visible { box-shadow: inset 0 0 0 1px var(--session-color); }
  canvas { display: block; flex: none; touch-action: none; }
  .vnc { flex: 1; min-width: 0; min-height: 0; }
  .idle { margin: auto; text-align: center; color: var(--fg-dim); font-size: 13px; }
  .idle .err { color: var(--danger); max-width: 70ch; }
  .agent { display: flex; align-items: center; gap: 8px; padding: 5px 10px; background: color-mix(in srgb, var(--danger) 22%, var(--bg-raised)); border-bottom: 2px solid var(--danger); font-size: 12px; color: var(--fg); }
  .agent .tag { font-weight: 700; color: var(--danger); letter-spacing: .04em; }
  .agent .msg { margin-right: auto; }
  .agent .revoke { border-color: var(--danger); color: var(--fg); }
  .agent-ptr { position: absolute; width: 18px; height: 18px; margin: -9px 0 0 -9px; border: 2px solid var(--danger); border-radius: 50%; box-shadow: 0 0 0 2px var(--term-bg); pointer-events: none; z-index: 3; }
  .prompt { padding: 8px 10px; background: var(--bg-raised); border-top: 1px solid var(--line); display: flex; flex-direction: column; gap: 4px; font-size: 12px; }
  .p-title { color: var(--fg); font-weight: 600; }
  .p-title.danger { color: var(--danger); }
  .p-fp { color: var(--warn); font-size: 12px; word-break: break-all; }
  .p-note { color: var(--fg-dim); }
  .p-btns { display: flex; gap: 6px; justify-content: flex-end; align-items: center; }
  .auth { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px 8px; background: var(--bg-raised); border-top: 1px solid var(--line); }
  .auth .who { font-family: var(--font-mono); color: var(--fg-dim); margin-left: -4px; }
  .auth input[type="password"] { width: 180px; font-family: var(--font-mono); }
  .auth .user { width: 170px; font-family: var(--font-mono); }
  .auth .save { display: flex; align-items: center; gap: 4px; color: var(--fg-dim); }
  .auth .name { width: 160px; font-family: var(--font-mono); }
  .auth .name:disabled { opacity: .4; }
  .err { color: var(--danger); }
  .dim { color: var(--fg-dim); }
  .mono { font-family: var(--font-mono); }
  .primary { border-color: var(--accent); }
  .status { font-size: 11px; color: var(--fg-dim); padding: 2px 8px; border-top: 1px solid var(--line); display: flex; align-items: center; gap: 8px; }
  .status .spacer { flex: 1; }
  .xfer { display: flex; align-items: center; gap: 8px; padding: 4px 10px; font-size: 12px; background: var(--bg-raised); border-bottom: 1px solid var(--line); }
  .xfer > span { margin-right: auto; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .xfer .busy { color: var(--accent); }
  .xfer.err > span { color: var(--danger); }
  .screen.dropping { box-shadow: inset 0 0 0 3px var(--accent); }
  .status .drv-err { color: var(--warn); }
  .status button { padding: 0 8px; font-size: 11px; }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: var(--fg-dim); }
  .up .dot { background: var(--ok); } .closed .dot { background: var(--danger); }
</style>

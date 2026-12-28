// What every desktop-like tab shares (RDP and VNC in DesktopPane, iLO in
// ConsolePane): connecting through `desktop_connect`, the certificate, host-key and
// login prompts (DeskPrompts.svelte), reconnecting after a drop, and agent control
// (DeskAgentBar.svelte). What is shown and how input gets there is the pane's part.
import { tick } from "svelte";
import {
  desktopConnect, desktopCertAnswer, desktopDisconnect, desktopTabState, desktopRevoke, onDesktopCert, onDesktopEvent, onDesktopGrant, onHostKeyPrompt, onMcpDesktop,
  sshHostKeyAnswer, mcpAnswer, sessionClose, isOpenError, vaultSet, linkCredential, notifyChanged,
  type CertPrompt, type DesktopConnected, type DesktopEvent, type HostKeyPrompt, type McpPaneReq,
} from "./api";
import { nextRetry, refusalKind, retryText, worthRetrying, type Retry } from "./autoreconnect";

/** What a desktop tab opens. `sid` is the session id, kept when the tab moves windows. */
export interface DesktopOpen {
  kind: "rdp" | "vnc" | "ilo";
  sid: string;
  nodeId?: string; host?: string; port?: number; user?: string;
  /** The user disconnected it: it waits for Reconnect, also after a restart or a move. */
  off?: boolean;
}

/** "inuse": someone else has the console (iLO), the user decides. */
export type DeskStatus = "connecting" | "cert" | "hostkey" | "auth" | "inuse" | "up" | "closed";

export interface DeskHooks {
  open: DesktopOpen;
  title: () => string;
  /** Start the client on a route. `password` is only given for RDP. */
  start: (c: DesktopConnected, password: string) => Promise<void>;
  /** Drop the client; its own end events must not reach `lost` any more. */
  stop: () => void;
  onevent?: (e: DesktopEvent) => void;
  mcp: (p: McpPaneReq) => Promise<Record<string, unknown>>;
  /** The agent's control ended: Revoke, or its time ran out. */
  onrevoked?: () => void;
  onsession?: (sid: string) => void;
  onabort?: () => void;
  onclosed?: (reason: string) => void;
  /** The user disconnected the tab, or it connects again: kept with the tab (`DesktopOpen.off`). */
  onoff?: (off: boolean) => void;
  /** Reconnect was pressed, but the saved connection is of another type now. */
  onretype?: () => void;
  /** The tab asks the user something, or no longer does. */
  onwaiting?: (waiting: boolean) => void;
}

/** IronRDP throws an IronError (kind() + backtrace()); everything else is an Error or a string. */
export function errorText(e: unknown): string {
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

export class DeskLink {
  #status = $state<DeskStatus>("connecting");
  get status() { return this.#status; }
  set status(s: DeskStatus) { this.#status = s; this.#report(); }
  message = $state("");
  info = $state<DesktopConnected | null>(null);
  /** The user disconnected the tab; only the user connects it again. */
  off = $state(false);
  /** What went wrong while disconnecting. */
  offNote = $state("");
  /** An agent did (close_connection), so an agent may connect it again. */
  offByAgent = $state(false);
  /** Why the last attempt or connection ended, as a code (OpenError.kind). */
  code: string | undefined;

  // Prompts.
  cert = $state<CertPrompt | null>(null);
  certAnswered = $state(false);
  hostkey = $state<HostKeyPrompt | null>(null);
  authUser = $state("");
  authPw = $state("");
  saveAs = $state("");
  authError = $state("");
  pwEl = $state<HTMLInputElement | null>(null);

  // Agent control (MCP desktop tools).
  granted = $state(false);
  grantEnds = $state<number | null>(null);
  now = $state(Date.now());
  readonly grantLeft = $derived.by(() => {
    if (this.grantEnds === null) return "";
    const s = Math.max(0, Math.round((this.grantEnds - this.now) / 1000));
    return s >= 60 ? `${Math.ceil(s / 60)} min left` : `${s}s left`;
  });

  // Auto-reconnect after an unexpected drop (autoreconnect.ts).
  retry = $state<Retry | null>(null);
  readonly retryLine = $derived(this.retry ? retryText(this.retry, this.now) : "");

  handedOff = false;
  destroyed = false;
  readonly open: DesktopOpen;
  /** Tries since the last good connection (0 = not in a retry run). */
  #attempts = 0;
  /** Counts connection attempts, so an answer to an older one is ignored. */
  #turn = 0;
  #retryTimer: ReturnType<typeof setTimeout> | undefined;
  #grantTimer: ReturnType<typeof setTimeout> | undefined;
  #clock: ReturnType<typeof setInterval> | undefined;
  #unlisten: (() => void)[] = [];
  #attemptUnlisten: (() => void)[] = [];
  #h: DeskHooks;

  constructor(h: DeskHooks) { this.#h = h; this.open = h.open; }

  #reporting = false;
  /** Tell Rust how the tab is, once what changes together has changed. */
  #report() {
    if (this.#reporting) return;
    this.#reporting = true;
    queueMicrotask(() => {
      this.#reporting = false;
      if (this.destroyed || this.handedOff) return;
      const s = this.#status;
      this.#h.onwaiting?.(s === "cert" || s === "hostkey" || s === "auth" || s === "inuse");
      desktopTabState({ id: this.open.sid, kind: this.open.kind, nodeId: this.open.nodeId, status: s, retrying: !!this.retry,
        code: s === "auth" || s === "closed" ? this.code : undefined, off: this.off }).catch(() => {});
    });
  }

  /** Listen and connect (onMount). */
  async mount() {
    this.#clock = setInterval(() => (this.now = Date.now()), 1000);
    this.#unlisten.push(await onDesktopGrant((g) => { if (g.session === this.open.sid) this.setGrant(g.granted, g.expires_in_ms); }));
    this.#unlisten.push(await onMcpDesktop(async (p) => {
      if (p.session !== this.open.sid || this.handedOff) return;
      try {
        if (p.op === "disconnect") { mcpAnswer(p.req_id, { ok: true, logged_out: !(await this.disconnect(true)) }); return; }
        if (p.op === "reconnect") {
          if (this.off && !this.offByAgent) throw new Error("the user disconnected this tab");
          this.reconnect();
          mcpAnswer(p.req_id, { ok: true });
          return;
        }
        if (p.op !== "info" && this.status !== "up") throw new Error(`the desktop is not connected (${this.status}${this.message ? ": " + this.message : ""})`);
        mcpAnswer(p.req_id, { ok: true, ...(await this.#h.mcp(p as McpPaneReq)) });
      } catch (e) { mcpAnswer(p.req_id, { ok: false, error: e instanceof Error ? e.message : String(e) }); }
    }));
    if (this.destroyed) { this.#dropListeners(); return; }
    if (this.open.off) { this.off = true; this.status = "closed"; this.message = "Disconnected"; return; }
    this.connect();
  }
  /** The tab closed (onDestroy). A tab moving windows keeps its session. */
  destroy() {
    this.destroyed = true;
    this.cancelRetry();
    clearInterval(this.#clock); clearTimeout(this.#grantTimer);
    this.#dropListeners();
    this.#h.stop();
    if (!this.handedOff) {
      desktopRevoke(this.open.sid).catch(() => {});
      sessionClose(this.open.sid).catch(() => {});
    }
  }
  #dropListeners() {
    for (const u of [...this.#unlisten, ...this.#attemptUnlisten]) u();
    this.#unlisten = []; this.#attemptUnlisten = [];
  }

  // ---- connect

  /** Which attempt this is; another number later = the attempt was given up. */
  get turn() { return this.#turn; }

  /** `pressed`: the user asked for it with Reconnect. */
  async connect(password?: string, user?: string, pressed = false) {
    if (this.destroyed) return;
    if (this.off) { this.off = false; this.#h.onoff?.(false); }
    this.offNote = ""; this.code = undefined;
    const turn = ++this.#turn;
    const stale = () => turn !== this.#turn || this.destroyed || this.handedOff;
    clearTimeout(this.#retryTimer); this.retry = null;
    this.#h.stop();
    this.status = "connecting"; this.message = ""; this.cert = null; this.certAnswered = false; this.hostkey = null;
    for (const u of this.#attemptUnlisten) u();
    const { sid } = this.open;
    this.#attemptUnlisten = [
      await onDesktopCert(sid, (p) => { this.cert = p; this.certAnswered = false; this.status = "cert"; }),
      await onHostKeyPrompt(sid, (p) => { this.hostkey = p; this.status = "hostkey"; }),
      await onDesktopEvent(sid, (e) => {
        if (e.kind === "connected" && (this.status === "cert" || this.status === "hostkey")) this.status = "connecting";
        this.#h.onevent?.(e);
      }),
    ];
    let c: DesktopConnected;
    try {
      c = await desktopConnect({ id: sid, kind: this.open.kind, node_id: this.open.nodeId, host: this.open.host, port: this.open.port,
        user: user ?? this.open.user, password });
    } catch (e) {
      if (stale()) return;
      const oe = isOpenError(e) ? e : { kind: "error" as const, message: String(e), user: undefined };
      this.code = oe.kind;
      switch (refusalKind(oe.kind)) {
        case "ask": this.askCredentials(oe.kind === "need_credential" && password === undefined ? "" : oe.message, oe.user ?? user); return;
        case "stop":
          this.#attempts = 0; this.showClosed(oe.message);
          if (pressed && oe.kind === "type_changed") this.#h.onretype?.();
          return;
      }
      if (this.#attempts > 0) this.lost(oe.message, true); else this.showClosed(oe.message);
      return;
    }
    if (stale()) {
      // Disconnected while it was logging in: what it opened meanwhile goes too.
      if (this.off) this.#end(this.offByAgent);
      return;
    }
    if (this.status !== "connecting") { this.status = "connecting"; this.cert = null; this.hostkey = null; }
    // The RDP password goes to the client and nowhere else (not into reactive state).
    const rdpPassword = c.password ?? "";
    this.info = { ...c, password: null };
    this.#h.onsession?.(sid);
    this.setGrant(c.control, c.control_expires_in_ms);
    try {
      await this.#h.start(c, rdpPassword);
    } catch (e) {
      if (stale()) return;
      const why = errorText(e);
      console.info(`[charon] desktop: ${this.open.kind} connect failed: ${why}`);
      if ((this.status as DeskStatus) === "closed") return; // a close event already said why
      if (isWrongPassword(e, why)) { this.code = "wrong_password"; this.askCredentials(why, c.user ?? undefined); return; }
      if (this.#attempts > 0) this.lost(why, true); else this.showClosed(why);
    }
  }
  up() { if (this.off) return; this.status = "up"; this.message = ""; this.#attempts = 0; }

  cancelRetry() { clearTimeout(this.#retryTimer); this.#retryTimer = undefined; if (this.retry) this.#report(); this.retry = null; }
  /** The user's Cancel beside the countdown. */
  giveUp() { this.cancelRetry(); this.#attempts = 0; }
  /** The connection was lost (or a retry failed): try again later, or say why and stop. */
  lost(why: string, wasUp: boolean) {
    if (this.off) return;
    this.cancelRetry();
    const next = !this.destroyed && !this.handedOff && worthRetrying({ clean: false, wasUp: wasUp || this.#attempts > 0, why }) ? nextRetry(this.#attempts, Date.now()) : null;
    this.showClosed(why);
    if (!next) { this.#attempts = 0; return; }
    this.retry = next;
    console.info(`[charon] desktop: ${this.open.kind} connection lost (${why}); retry ${next.attempt} in ${next.at - Date.now()} ms`);
    this.#retryTimer = setTimeout(() => { this.retry = null; this.#attempts = next.attempt; this.connect(); }, next.at - Date.now());
  }
  /** The user's Disconnect: the connection ends (an iLO's login too), the tab stays, and
   *  nothing connects it again but the user. `agent`: close_connection. Resolves, once the
   *  logout is through, with what went wrong. */
  async disconnect(agent = false): Promise<string> {
    if (this.off || this.destroyed || this.handedOff) return "";
    const turn = ++this.#turn;
    this.giveUp();
    this.off = true; this.offByAgent = agent; this.offNote = "";
    this.#h.onoff?.(true);
    // Rust may be waiting for an answer to one of these.
    if (this.cert && !this.certAnswered) desktopCertAnswer(this.open.sid, false).catch(() => {});
    if (this.hostkey) sshHostKeyAnswer(this.hostkey.session, false).catch(() => {});
    this.cert = null; this.hostkey = null; this.authPw = "";
    this.status = "closed"; this.message = "Disconnected";
    this.setGrant(false, null);
    // Rust lets go of an iLO's keys on the open socket, so the page goes a moment later.
    const ended = this.#end(agent);
    await Promise.race([ended, new Promise((r) => setTimeout(r, 300))]);
    if (turn === this.#turn) this.#h.stop();
    this.#h.onclosed?.("Disconnected");
    return ended;
  }
  async #end(agent: boolean): Promise<string> {
    const turn = this.#turn;
    const why = await desktopDisconnect(this.open.sid, agent).catch((e) => String(e));
    if (why && this.off && turn === this.#turn) this.offNote = `The iLO did not confirm the logout (${why}). Its session may stay open until the iLO's own time limit.`;
    return why ?? "";
  }

  /** The user's Reconnect (button, tab menu): now, and a fresh retry count. */
  reconnect() { this.giveUp(); this.connect(undefined, undefined, true); }

  showClosed(why: string) {
    if (this.off) return;
    if (this.status === "closed" && this.message === why) return;
    this.status = "closed"; this.message = why;
    this.cert = null; this.hostkey = null;
    this.#h.onclosed?.(why);
  }

  /** Moving to another window: drop the connection, keep the session; the new window reconnects. */
  detach() { this.handedOff = true; this.cancelRetry(); this.#h.stop(); }
  /** The move failed: connect again here. */
  undetach() { this.handedOff = false; if (!this.off) this.connect(); }

  // ---- prompts

  askCredentials(why: string, user?: string) {
    if (this.off) return;
    this.#attempts = 0;
    this.authError = why;
    this.authUser = user ?? this.authUser ?? "";
    this.authPw = "";
    this.status = "auth";
    tick().then(() => this.pwEl?.focus());
  }
  get defaultSaveName() { return `${this.#h.title() || this.open.host || "desktop"} (${this.open.kind})`; }
  get needsUser() { return this.open.kind !== "vnc"; }
  async submitAuth() {
    const user = this.authUser.trim() || undefined;
    if (this.needsUser && !user) { this.authError = "a user name is required"; return; }
    const pw = this.authPw, saveAs = this.saveAs.trim();
    this.authPw = "";
    if (saveAs && this.open.nodeId) {
      try {
        await vaultSet(saveAs, { kind: "password", value: pw });
        await linkCredential(this.open.nodeId, this.open.kind, saveAs, user);
        notifyChanged("vault"); notifyChanged("connections");
        await this.connect(undefined, user);
        return;
      } catch (err) { this.authError = `could not save: ${String(err)}`; }
    }
    await this.connect(pw, user);
  }
  async answerCert(accept: boolean) {
    if (!this.cert || this.certAnswered) return;
    this.certAnswered = true;
    await desktopCertAnswer(this.open.sid, accept).catch(() => {});
    if (!accept) { this.cert = null; this.#h.onabort?.(); }
  }
  async answerHostKey(accept: boolean) {
    if (!this.hostkey) return;
    const k = this.hostkey;
    await sshHostKeyAnswer(k.session, accept).catch(() => {});
    this.hostkey = null;
    if (accept) this.status = "connecting"; else this.#h.onabort?.();
  }

  // ---- agent control

  setGrant(on: boolean, ms: number | null) {
    clearTimeout(this.#grantTimer);
    const ended = this.granted && !on;
    this.granted = on;
    this.grantEnds = on && ms !== null ? Date.now() + ms : null;
    if (ended) this.#h.onrevoked?.();
    if (on && ms !== null) this.#grantTimer = setTimeout(() => this.setGrant(false, null), ms);
  }
  async revoke() { await desktopRevoke(this.open.sid).catch(() => {}); this.setGrant(false, null); }
}

// MCP activity for one session (the activity bar, the tab dot, the status-bar
// log; state in mcplive.svelte.ts), pure + node-tested.
// The backend emits `mcp:call` "start" when a tool call arrives (naming every
// session it targets) and "done" with its log line when it finishes, one per
// session. A done closes the oldest in-flight call of that tool on the session.

export interface McpCallEvent {
  phase: "start" | "done";
  ts: string;
  tool: string;
  /** start: the MCP client's name from its `initialize` (e.g. "claude-code 2.1.0"). */
  client?: string | null;
  /** start: the sessions the call names (may be empty: list_sessions etc.). */
  sessions?: string[];
  /** done: the session the line is for. */
  session?: string | null;
  subject?: string | null;
  tier?: string;
  decision?: string;
  ok?: boolean;
  exit_code?: number | null;
  duration_ms?: number;
  error?: string | null;
}

export interface InFlight { tool: string; subject: string | null; client: string | null; since: number; waiting: boolean }
export interface Done {
  tool: string; subject: string | null; client: string | null; at: number; ok: boolean; decision: string; tier: string | null;
  exit_code: number | null; duration_ms: number; error: string | null;
}
export interface Activity { inflight: InFlight[]; recent: Done[]; tier: string | null; last: number }

/** Calls kept per session (the status-bar log). */
export const RECENT_MAX = 20;
/** How long the bar shows a finished call (fading out) before it goes. */
export const DONE_SHOW_MS = 2000;
export const empty = (): Activity => ({ inflight: [], recent: [], tier: null, last: 0 });

/** Is this event about `session`? */
export function concerns(e: McpCallEvent, session: string): boolean {
  return e.phase === "start" ? (e.sessions ?? []).includes(session) : e.session === session;
}

/** Fold one event into the session's activity (returns a new value). */
export function apply(a: Activity, e: McpCallEvent, session: string, now: number): Activity {
  if (!concerns(e, session)) return a;
  if (e.phase === "start") {
    return { ...a, last: now, inflight: [...a.inflight, { tool: e.tool, subject: e.subject ?? null, client: e.client ?? null, since: now, waiting: false }] };
  }
  const i = a.inflight.findIndex((f) => f.tool === e.tool);
  const inflight = i < 0 ? a.inflight : [...a.inflight.slice(0, i), ...a.inflight.slice(i + 1)];
  const done: Done = {
    tool: e.tool, subject: e.subject ?? (i >= 0 ? a.inflight[i].subject : null), client: i >= 0 ? a.inflight[i].client : null,
    at: now, ok: e.ok !== false, decision: e.decision ?? "", tier: e.tier ?? null, exit_code: e.exit_code ?? null, duration_ms: e.duration_ms ?? 0, error: e.error ?? null,
  };
  return { inflight, recent: [done, ...a.recent].slice(0, RECENT_MAX), tier: e.tier ?? a.tier, last: now };
}

/** The sessions an event is about. */
export function sessionsOf(e: McpCallEvent): string[] {
  return e.phase === "start" ? (e.sessions ?? []) : e.session ? [e.session] : [];
}

export const busy = (a: Activity | undefined): boolean => !!a && a.inflight.length > 0;

export type Bar =
  | { kind: "run"; call: InFlight; more: number; elapsed: number }
  | { kind: "done"; call: Done };

/** What the activity bar shows now: the oldest running call, else the last one for DONE_SHOW_MS after it ended. */
export function barState(a: Activity | undefined, now: number): Bar | null {
  if (!a) return null;
  if (a.inflight.length) return { kind: "run", call: a.inflight[0], more: a.inflight.length - 1, elapsed: now - a.inflight[0].since };
  const d = a.recent[0];
  return d && now - d.at < DONE_SHOW_MS ? { kind: "done", call: d } : null;
}

/** The tier decision in words, for the log. */
export function decisionText(d: Done): string {
  const by: Record<string, string> = { allow: "allowed", deny: "not allowed", approved: "approved by you", denied: "denied by you" };
  return [d.tier, by[d.decision] ?? d.decision].filter(Boolean).join(" · ");
}

/** An approval / grant dialog opened for this session: its oldest running call waits on the user. */
export function waiting(a: Activity): Activity {
  const i = a.inflight.findIndex((f) => !f.waiting);
  if (i < 0) return a;
  return { ...a, inflight: a.inflight.map((f, j) => (j === i ? { ...f, waiting: true } : f)) };
}

/** "850ms", "4.2s", "2m05s". */
export function fmtMs(ms: number): string {
  if (ms < 1000) return `${Math.max(0, Math.round(ms))}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`;
  const s = Math.floor(ms / 1000);
  return `${Math.floor(s / 60)}m${String(s % 60).padStart(2, "0")}s`;
}

/** What a finished call came to, in a few words. */
export function outcome(d: Done): string {
  if (d.decision === "deny") return "not allowed";
  if (d.decision === "denied") return "denied";
  if (!d.ok) return "failed";
  return d.exit_code !== null ? `exit ${d.exit_code}` : "ok";
}

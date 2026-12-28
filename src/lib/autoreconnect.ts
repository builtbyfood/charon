// Desktop tabs reconnect on their own after the connection drops (like mstsc's
// auto-reconnect): only after an unexpected loss (a transport error, not a
// logoff or an admin disconnect, which end the session cleanly), a few tries
// with growing gaps, and the count resets once a connection comes up. Pure +
// node-tested.

export const DELAYS_MS = [1000, 2000, 4000, 8000, 15000];

export interface Retry { attempt: number; at: number }

/** The retry after `attempts` failed tries since the last good connection, or null = give up. */
export function nextRetry(attempts: number, now: number): Retry | null {
  if (attempts >= DELAYS_MS.length) return null;
  return { attempt: attempts + 1, at: now + DELAYS_MS[attempts] };
}

/** Did the connection end in a way worth retrying? `clean` = the session ended by
 *  protocol (logoff, disconnect by an admin or another login); a user's own
 *  disconnect or a refused login never retries. */
export function worthRetrying(o: { clean: boolean; wasUp: boolean; why: string }): boolean {
  if (o.clean || !o.wasUp) return false;
  return !/password|logon fail|authentication|refused the login|certificate/i.test(o.why);
}

/** What to do about a refused `desktop_connect` (OpenError.kind), or an iLO console that
 *  closed with a reason: "ask" for the login
 *  again, "stop" (trying again by itself can't help, and an iLO blocks repeated
 *  failures), or "other" (a network error: the usual retry rules). */
export function refusalKind(kind: string): "ask" | "stop" | "other" {
  if (kind === "need_credential" || kind === "wrong_password") return "ask";
  return ["no_licence", "no_privilege", "console_disabled", "too_many_sessions", "in_use", "type_changed", "session_ended", "ended_unclear"].includes(kind) ? "stop" : "other";
}

/** "reconnecting in 4s (2/5)" */
export function retryText(r: Retry, now: number): string {
  return `reconnecting in ${Math.max(0, Math.ceil((r.at - now) / 1000))}s (${r.attempt}/${DELAYS_MS.length})`;
}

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

/** "reconnecting in 4s (2/5)" */
export function retryText(r: Retry, now: number): string {
  return `reconnecting in ${Math.max(0, Math.ceil((r.at - now) / 1000))}s (${r.attempt}/${DELAYS_MS.length})`;
}

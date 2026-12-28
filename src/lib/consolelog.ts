// The connection list of an iLO tab: what happened to the connection, and when, so
// repeated or missing characters can be compared with it. Times only: never which keys
// or what text, and no host or user name. Pure + node-tested.

export interface LogLine { at: number; text: string }

/** Enough for a day of trouble; the oldest go first. */
const MAX = 300;

/** One more line. The same thing again within a second is not repeated. */
export function addLine(log: LogLine[], text: string, at: number): LogLine[] {
  const last = log[log.length - 1];
  if (last && last.text === text && at - last.at < 1000) return log;
  return [...log, { at, text }].slice(-MAX);
}

export function duration(ms: number): string {
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`;
}

/** A note of the proxy (bridge/web.rs `Note`) in words; null = not known here. */
export function noteText(what: string, ms: number | null): string | null {
  const t = duration(ms ?? 0);
  switch (what) {
    case "stall": return `stall: the connection took no data for ${t}`;
    case "quiet": return `nothing came back for ${t} after a key (normal when the key changes nothing on the screen)`;
    case "late_key_up": return `key-up came ${t} late through the iLO's page`;
    case "lost_key_up": return "key-up lost in the iLO's page";
    case "released": return "keys were still down when the page went away: let go";
    case "held": return `view only: a message of ${Math.round(ms ?? 0)} bytes from the page was held back`;
    case "page_loaded": return "the iLO's page was loaded again";
    default: return null;
  }
}

const two = (n: number) => String(n).padStart(2, "0");
export function clock(at: number): string {
  const d = new Date(at);
  return `${two(d.getHours())}:${two(d.getMinutes())}:${two(d.getSeconds())}`;
}

/** For the clipboard. */
export function logText(log: LogLine[], keys: string): string {
  return [`iLO console connection list (${keys})`, ...log.map((l) => `${clock(l.at)}  ${l.text}`)].join("\n") + "\n";
}

/** How keys are sent, in words. */
export function keysText(steady: boolean, hold: number): string {
  return !steady ? "steady keys off" : hold === 0 ? "steady keys on, together" : `steady keys on, ${hold} ms`;
}

// Output a hidden tab must not sit on. A tab that isn't shown buffers its output
// instead of parsing it (Terminal.svelte `show`), but some output asks the
// terminal a question (vim at start: device attributes, version, cursor
// position, background colour) and the program expects the answer now. Answered
// late, when the tab is next shown, the replies land in whatever the program is
// doing by then: in vim's insert mode they are typed into the file. That is how
// a broadcast to hidden tabs running vim inserted junk. So: a hidden tab parses
// at once when its output holds a query (`HiddenOutput`). Pure, node-tested.
//
// `AltScreen` follows the alternate screen from the raw bytes (hidden tabs
// included), for the broadcast warning "a full-screen program is open in N
// targets".

/** Terminal queries xterm.js 5.5 answers (InputHandler), on the raw output text. */
const QUERY = new RegExp([
  "\\x1b\\[[>=]?0?c",                 // DA1 / DA2 / DA3
  "\\x1b\\[\\??[56]n",                // DSR status / cursor position (CPR, DECXCPR)
  "\\x1b\\[\\??[\\d;]*\\$p",          // DECRQM mode report
  "\\x1b\\[(?:14|16|18)(?:;\\d*)*t",  // window / cell / text-area size
  "\\x1b\\[>0?q",                     // XTVERSION
  "\\x1b\\](?:4;\\d+|1[0-9]);\\?",    // OSC 4 / 10–19 colour queries
  "\\x1bP\\$q",                       // DECRQSS
].join("|"));
/** A query split over two chunks: keep this much of the previous one. */
const CARRY = 24;

export class QueryScanner {
  private carry = "";
  /** Does `chunk` (with the end of the one before) hold a query? */
  scan(chunk: string): boolean {
    const s = this.carry + chunk;
    this.carry = s.slice(-CARRY);
    if (!QUERY.test(s)) return false;
    // Don't report the same query again from the carry.
    this.carry = "";
    return true;
  }
}

/** Alternate screen on/off (`?1049`, `?1047`, `?47`); the last switch in a chunk wins. */
export class AltScreen {
  on = false;
  private carry = "";
  /** Returns true when the state changed. */
  feed(chunk: string): boolean {
    const s = this.carry + chunk;
    this.carry = s.slice(-12);
    let last: string | null = null;
    for (const m of s.matchAll(/\x1b\[\?(?:1049|1047|47)([hl])/g)) last = m[1];
    if (last === null) return false;
    // A switch seen in the carry again must not count twice; the state just settles.
    const on = last === "h";
    if (on === this.on) return false;
    this.on = on;
    return true;
  }
  reset() { this.on = false; this.carry = ""; }
}

/** Bytes as text for the scanners: one char per byte, so ASCII escapes survive any encoding. */
const latin1 = new TextDecoder("latin1");
export const asText = (b: Uint8Array): string => latin1.decode(b);

/**
 * What a hidden tab does with a chunk of output: `buffer` it (shown later), or
 * `parse` now, after everything buffered before it, because it asks the
 * terminal something. `answerQueries: false` is the old behaviour (kept for the
 * test that shows why it was wrong).
 */
export class HiddenOutput {
  private q = new QueryScanner();
  private answerQueries: boolean;
  constructor(answerQueries = true) { this.answerQueries = answerQueries; }
  decide(chunk: string): "buffer" | "parse" {
    return this.answerQueries && this.q.scan(chunk) ? "parse" : "buffer";
  }
}

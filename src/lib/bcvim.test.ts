// Broadcast into editors (tester report: "open a file to edit in broadcast with
// 6 sessions, characters are weird and it auto-inserts weird stuff").
//
// Six headless xterms wired the way Terminal.svelte and App.svelte wire them:
// the source parses its output, the targets are hidden tabs (`HiddenOutput`),
// each terminal's replies go to its own program only, and the source's onData is
// fanned out by `fansOut` with the origin from `userInputTracker`.
//
// 1. A fake vim (always runs): asks the terminal two things at start, waits a
//    while for the answers, then treats whatever arrives as typed text (vim's
//    insert mode). Shows the bug (hidden tabs answered late) and the fix.
// 2. Real vim over a pty (`script`), CHARON_E2E_BROADCAST=1 on Linux (CI): six
//    vims, type 50 chars fast, :wq, the six files must match. 20 runs
//    (CHARON_E2E_BROADCAST_RUNS).
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import headless from "@xterm/headless";
import { fansOut } from "./broadcast.ts";
import { AltScreen, HiddenOutput } from "./termquery.ts";
import { userInputTracker } from "./xtermorigin.ts";

const { Terminal } = headless;
type Term = InstanceType<typeof Terminal>;

/** One tab: a headless terminal, its program's input, and the hidden-tab policy. */
class Tab {
  term: Term;
  held: string[] = [];
  hidden: HiddenOutput;
  alt = new AltScreen();
  active: boolean;
  toProgram: (d: string) => void;
  constructor(active: boolean, answerQueries: boolean, toProgram: (d: string) => void) {
    this.active = active;
    this.toProgram = toProgram;
    this.term = new Terminal({ cols: 80, rows: 24, allowProposedApi: true });
    this.hidden = new HiddenOutput(answerQueries);
  }
  /** Output from the program, as Terminal.svelte `show` handles it. */
  output(s: string) {
    this.alt.feed(s);
    if (!this.active) {
      if (this.hidden.decide(s) === "buffer") { this.held.push(s); return; }
      this.flush();
    }
    this.term.write(s);
  }
  flush() { for (const s of this.held.splice(0)) this.term.write(s); }
  /** The tab is selected: what was buffered is parsed now. */
  show() { this.active = true; this.flush(); }
  settled() { return new Promise<void>((r) => this.term.write("", r)); }
}

/** Wire onData: own program always; the source fans out what `fansOut` allows. */
function wire(tabs: Tab[]) {
  tabs.forEach((t, i) => {
    const origin = userInputTracker(t.term);
    assert.ok(origin, "headless xterm has onUserInput");
    t.term.onData((d) => {
      const user = origin.take();
      t.toProgram(d);
      if (i === 0 && fansOut(d, false, user)) for (const o of tabs.slice(1)) o.toProgram(d);
    });
  });
}

class FakeVim {
  text = "";
  waiting = 0;
  out: (s: string) => void;
  constructor(out: (s: string) => void) { this.out = out; }
  start() { this.waiting = 2; this.out("\x1b[?1049h\x1b[>c\x1b[6n"); }
  /** Vim stops waiting for answers (they never came in time). */
  giveUp() { this.waiting = 0; }
  input(d: string) {
    if (this.waiting && /^\x1b\[[>?]?[\d;]*[cR]$/.test(d)) { this.waiting--; return; }
    this.text += d; // insert mode: it's typed into the file
  }
}

async function fakeRun(answerQueries: boolean): Promise<string[]> {
  const vims: FakeVim[] = [];
  const tabs = Array.from({ length: 6 }, (_, i) => new Tab(i === 0, answerQueries, (d) => vims[i].input(d)));
  tabs.forEach((t) => vims.push(new FakeVim((s) => t.output(s))));
  wire(tabs);
  vims.forEach((v) => v.start());
  await Promise.all(tabs.map((t) => t.settled()));
  vims.forEach((v) => v.giveUp());
  const typed = "the quick brown fox jumps over the lazy dog 012345";
  for (const ch of typed) tabs[0].term.input(ch, true);
  tabs[3].show(); // the user looks at one of the targets
  await Promise.all(tabs.map((t) => t.settled()));
  return vims.map((v) => v.text);
}

test("fake vim: hidden targets answer its startup queries at once, so all six files match", async () => {
  const texts = await fakeRun(true);
  assert.deepEqual(texts, Array(6).fill("the quick brown fox jumps over the lazy dog 012345"));
});

test("fake vim: the old hidden-tab behaviour (answer when shown) types the replies into the file", async () => {
  const texts = await fakeRun(false);
  assert.match(texts[3], /\x1b\[>0;276;0c/);
  assert.notEqual(texts[3], texts[0]);
});

test("the source's own replies never fan out, typed keys do", async () => {
  const got: string[][] = [[], []];
  const tabs = [0, 1].map((i) => new Tab(true, true, (d) => got[i].push(d)));
  wire(tabs);
  tabs[0].output("\x1b[>c\x1b[6n\x1b[c\x1b[?2004$p\x1bP$qm\x1b\\");
  await tabs[0].settled();
  tabs[0].term.input("ab", true);
  assert.equal(got[0].length, 6);       // five replies + the keys, all to its own program
  assert.deepEqual(got[1], ["ab"]);     // the target only got the keys
});

// --- real vim -------------------------------------------------------------

const E2E = process.env.CHARON_E2E_BROADCAST === "1";
const RUNS = Number(process.env.CHARON_E2E_BROADCAST_RUNS ?? 20);
const have = (cmd: string) => spawnSync("sh", ["-c", `command -v ${cmd}`]).status === 0;
const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

async function until(what: string, ok: () => boolean, ms: number) {
  const end = Date.now() + ms;
  while (!ok()) {
    if (Date.now() > end) throw new Error(`timed out waiting for ${what}`);
    await sleep(20);
  }
}

async function realRun(dir: string, run: number): Promise<void> {
  const files = Array.from({ length: 6 }, (_, i) => join(dir, `run${run}-tab${i}.txt`));
  const kids: ChildProcess[] = [];
  const exited: boolean[] = Array(6).fill(false);
  const tabs = files.map((_, i) => new Tab(i === 0, true, (d) => kids[i].stdin!.write(d)));
  files.forEach((f, i) => {
    const k = spawn("script", ["-qfec", `stty rows 24 cols 80; exec vim --clean -n -i NONE ${f}`, "/dev/null"],
      { env: { ...process.env, TERM: "xterm-256color" }, stdio: ["pipe", "pipe", "inherit"] });
    k.stdout!.setEncoding("latin1");
    k.stdout!.on("data", (s: string) => tabs[i].output(s));
    k.on("exit", () => (exited[i] = true));
    kids.push(k);
  });
  wire(tabs);
  try {
    await until("six vims", () => tabs.every((t) => t.alt.on), 10_000);
    await sleep(300);
    const typed = Array.from({ length: 50 }, (_, i) => "abcdefghijklmnopqrstuvwxyz0123456789 "[(i * 7 + run) % 37]).join("");
    const src = tabs[0].term;
    src.input("i", true);
    for (const [n, ch] of [...typed].entries()) {
      src.input(ch, true);
      if (n === 25) tabs[1 + (run % 5)].show(); // look at one target half-way
      await sleep(2);
    }
    src.input("\x1b", true);
    await sleep(200);
    src.input(":wq\r", true);
    await until("vims to exit", () => exited.every(Boolean), 10_000);
    const sums = files.map((f) => createHash("md5").update(readFileSync(f)).digest("hex"));
    const want = createHash("md5").update(typed + "\n").digest("hex");
    assert.deepEqual(sums, Array(6).fill(want), `run ${run}: ${files.map((f) => JSON.stringify(readFileSync(f, "latin1"))).join(" | ")}`);
  } finally {
    kids.forEach((k) => { if (k.exitCode === null) k.kill(); });
  }
}

test(`real vim: broadcast to six, files match (${RUNS} runs)`,
  { skip: !E2E ? "set CHARON_E2E_BROADCAST=1 (Linux, needs vim and script)" : !(have("vim") && have("script")) ? "no vim/script" : false, timeout: 20 * 60_000 },
  async () => {
    const dir = mkdtempSync(join(tmpdir(), "charon-bc-"));
    try { for (let r = 0; r < RUNS; r++) await realRun(dir, r); }
    finally { rmSync(dir, { recursive: true, force: true }); }
  });

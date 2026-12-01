import { test } from "node:test";
import assert from "node:assert/strict";
import { apply, empty, waiting, fmtMs, outcome, barState, busy, decisionText, sessionsOf, RECENT_MAX, DONE_SHOW_MS, type McpCallEvent } from "./mcpactivity.ts";

const start = (tool: string, sessions: string[], subject?: string): McpCallEvent => ({ phase: "start", ts: "1", tool, sessions, subject });
const done = (tool: string, session: string, more: Partial<McpCallEvent> = {}): McpCallEvent =>
  ({ phase: "done", ts: "2", tool, session, tier: "exec-approve", decision: "allow", ok: true, duration_ms: 12, ...more });

test("a start is in flight until its done arrives", () => {
  let a = apply(empty(), start("run_command", ["s1"], "uptime"), "s1", 100);
  assert.equal(a.inflight.length, 1);
  assert.equal(a.inflight[0].subject, "uptime");
  a = apply(a, done("run_command", "s1", { exit_code: 0, subject: "uptime" }), "s1", 200);
  assert.equal(a.inflight.length, 0);
  assert.equal(a.recent[0].exit_code, 0);
  assert.equal(a.tier, "exec-approve");
  assert.equal(outcome(a.recent[0]), "exit 0");
});

test("other sessions' events are ignored, multi-session starts count for each", () => {
  const a0 = empty();
  assert.equal(apply(a0, start("read_scrollback", ["s2"]), "s1", 1), a0);
  assert.equal(apply(a0, done("read_scrollback", "s2"), "s1", 1), a0);
  assert.equal(apply(a0, start("run_command", ["s2", "s1"]), "s1", 1).inflight.length, 1);
});

test("done closes the oldest call of that tool, keeps a bounded history", () => {
  let a = apply(empty(), start("desktop_click", ["s"], "click 1,1"), "s", 1);
  a = apply(a, start("desktop_click", ["s"], "click 2,2"), "s", 2);
  a = apply(a, done("desktop_click", "s", { subject: null }), "s", 3);
  assert.equal(a.inflight[0].subject, "click 2,2");
  assert.equal(a.recent[0].subject, "click 1,1");
  for (let i = 0; i < 30; i++) a = apply(a, done("x", "s"), "s", 10 + i);
  assert.equal(a.recent.length, RECENT_MAX);
});

test("waiting marks the oldest running call; outcomes read plainly", () => {
  let a = apply(empty(), start("run_command", ["s"]), "s", 1);
  a = waiting(a);
  assert.equal(a.inflight[0].waiting, true);
  assert.equal(waiting(a), a);
  const d = (x: Partial<McpCallEvent>) => apply(empty(), done("run_command", "s", x), "s", 1).recent[0];
  assert.equal(outcome(d({ decision: "deny", ok: false })), "not allowed");
  assert.equal(outcome(d({ decision: "denied", ok: false })), "denied");
  assert.equal(outcome(d({ ok: false, error: "boom" })), "failed");
  assert.equal(outcome(d({})), "ok");
});

test("the bar: running call with its client, then the result for 2 s, then nothing", () => {
  let a = apply(empty(), { ...start("run_command", ["s"], "uptime"), client: "claude-code 2.1" }, "s", 1000);
  assert.equal(busy(a), true);
  let b = barState(a, 1500);
  assert.ok(b && b.kind === "run");
  assert.equal(b.call.client, "claude-code 2.1");
  assert.equal(b.elapsed, 500);
  a = apply(a, done("run_command", "s", { exit_code: 0 }), "s", 2000);
  assert.equal(busy(a), false);
  b = barState(a, 2000 + DONE_SHOW_MS - 1);
  assert.ok(b && b.kind === "done");
  assert.equal(b.call.client, "claude-code 2.1");
  assert.equal(outcome(b.call), "exit 0");
  assert.equal(barState(a, 2000 + DONE_SHOW_MS), null);
  assert.equal(barState(undefined, 0), null);
  assert.equal(decisionText(a.recent[0]), "exec-approve · allowed");
});

test("sessionsOf", () => {
  assert.deepEqual(sessionsOf(start("run_command", ["a", "b"])), ["a", "b"]);
  assert.deepEqual(sessionsOf(done("x", "a")), ["a"]);
  assert.deepEqual(sessionsOf({ phase: "done", ts: "", tool: "list_sessions", session: null }), []);
});

test("durations", () => {
  assert.equal(fmtMs(850), "850ms");
  assert.equal(fmtMs(4200), "4.2s");
  assert.equal(fmtMs(125_000), "2m05s");
});

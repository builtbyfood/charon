import { test } from "node:test";
import assert from "node:assert/strict";
import { groupSessions, badgeText, fmtAgo, projectName, wantsUser, ACTIVE_MS } from "./agentlist.ts";
import type { AgentLive, AgentSession } from "./api";

const NOW = 10_000_000;
const disk = (id: string, cwd: string, ago: number, more: Partial<AgentSession> = {}): AgentSession => ({
  id, cwd, title: null, first_prompt: `prompt ${id}`, last_prompt: null, model: null, version: null, git_branch: null,
  started: null, last_active_ms: NOW - ago, cost_usd: null, entrypoint: "cli", size: 1, ...more,
});
const live = (id: string, session: string | null, cwd: string, more: Partial<AgentLive> = {}): AgentLive => ({
  id, kind: "headless", cwd, session_id: session, state: "running", permission_mode: null, activity: null, started_ms: NOW - 1000, ...more,
});

test("sessions group by folder, newest first, live ones merged by session id", () => {
  const g = groupSessions(
    [disk("a", "C:\\work\\one", 60_000), disk("b", "C:\\work\\two", 10 * ACTIVE_MS, { title: "Named" }), disk("c", "C:\\work\\one", 5 * ACTIVE_MS)],
    [live("run1", "c", "C:\\work\\one", { state: "waiting-permission" }), live("run2", null, "C:\\work\\three", { started_ms: NOW - 500 })],
    NOW,
  );
  assert.deepEqual(g.map((x) => x.name), ["three", "one", "two"]);
  const one = g[1];
  assert.deepEqual(one.rows.map((r) => [r.key, r.badge]), [["c", "waiting-permission"], ["a", "active"]]);
  assert.equal(one.rows[0].live?.id, "run1");
  assert.equal(g[2].rows[0].title, "Named");
  assert.equal(g[2].rows[0].badge, "idle-disk");
  assert.equal(g[0].rows[0].title, "(new session)");
});

test("the same folder with a trailing slash or other case is one project; filter narrows", () => {
  const g = groupSessions([disk("a", "C:\\Work\\one\\", 1), disk("b", "c:\\work\\one", 2)], [], NOW);
  assert.equal(g.length, 1);
  assert.equal(g[0].rows.length, 2);
  const f = groupSessions([disk("a", "/p", 1), disk("b", "/q", 2, { title: "deploy fix" })], [], NOW, "DEPLOY");
  assert.deepEqual(f.flatMap((x) => x.rows.map((r) => r.key)), ["b"]);
});

test("labels and helpers", () => {
  assert.equal(badgeText("waiting-permission"), "waiting for permission");
  assert.equal(badgeText("idle-disk"), "");
  assert.ok(wantsUser("waiting-input") && !wantsUser("running"));
  assert.equal(projectName("/home/t/proj/"), "proj");
  assert.equal(projectName("C:\\a\\b"), "b");
  assert.equal(fmtAgo(NOW - 5000, NOW), "just now");
  assert.equal(fmtAgo(NOW - 5 * 60_000, NOW), "5 min ago");
  assert.equal(fmtAgo(NOW - 3 * 3600_000, NOW), "3 h ago");
  assert.equal(fmtAgo(NOW - 72 * 3600_000, NOW), "3 days ago");
});

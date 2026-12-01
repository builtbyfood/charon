import { test } from "node:test";
import assert from "node:assert/strict";
import { addRecord, toolSubject, resultText, fmtCost, fmtDuration, relaxedText, type ChatItem, type ChatCtx } from "./agentchat.ts";

// Shapes recorded from Claude Code 2.1.331 (stream-json) and its transcripts.
const init = { type: "system", subtype: "init", session_id: "s", model: "claude-haiku-5-5", permissionMode: "default" };
const toolUse = { type: "assistant", message: { model: "claude-haiku-5-5", content: [{ type: "tool_use", id: "t1", name: "Write", input: { file_path: "made.txt", content: "ok" } }] } };
const toolResult = { type: "user", message: { role: "user", content: [{ tool_use_id: "t1", type: "tool_result", content: "File created successfully" }] } };
const text = { type: "assistant", message: { content: [{ type: "thinking", thinking: "…" }, { type: "text", text: "Done." }] } };
const result = { type: "result", subtype: "success", is_error: false, total_cost_usd: 0.0033, duration_ms: 3469 };

test("a turn: prompt, tool call with its result, reply, cost", () => {
  const items: ChatItem[] = [];
  const ctx: ChatCtx = {};
  for (const r of [init, { type: "user", message: { role: "user", content: "make a file" } }, toolUse, toolResult, text, result]) addRecord(items, r, ctx);
  assert.deepEqual(items.map((i) => i.kind), ["note", "user", "tool", "assistant", "turn"]);
  const tool = items[2];
  assert.ok(tool.kind === "tool");
  assert.equal(tool.subject, "made.txt");
  assert.equal(tool.result, "File created successfully");
  assert.equal(tool.error, false);
  const turn = items[4];
  assert.ok(turn.kind === "turn" && turn.cost === 0.0033 && turn.ms === 3469 && !turn.error);
  // The next turn's init repeats the same model: no second note.
  addRecord(items, init, ctx);
  assert.equal(items.filter((i) => i.kind === "note").length, 1);
});

test("wrappers and tool results are not shown as user turns", () => {
  const items: ChatItem[] = [];
  addRecord(items, { type: "user", message: { content: "<command-name>/clear</command-name>" } });
  addRecord(items, toolResult); // no matching tool: ignored
  addRecord(items, { type: "user", message: { content: [{ type: "text", text: "typed" }] } });
  assert.deepEqual(items.map((i) => i.kind === "user" && i.text), ["typed"]);
});

test("a failed tool and a failed turn are marked", () => {
  const items: ChatItem[] = [];
  addRecord(items, { type: "assistant", message: { content: [{ type: "tool_use", id: "b", name: "Bash", input: { command: "false" } }] } });
  addRecord(items, { type: "user", message: { content: [{ type: "tool_result", tool_use_id: "b", is_error: true, content: [{ type: "text", text: "exit 1" }] }] } });
  addRecord(items, { type: "result", is_error: true, subtype: "error_max_turns" });
  const [tool, turn] = items;
  assert.ok(tool.kind === "tool" && tool.error && tool.result === "exit 1");
  assert.ok(turn.kind === "turn" && turn.error && turn.text === "error_max_turns");
});

test("subjects and result text", () => {
  assert.equal(toolSubject("Bash", { command: "ls", description: "list" }), "ls");
  assert.equal(toolSubject("Grep", { pattern: "x" }), "pattern: x");
  assert.equal(toolSubject("Task", {}), "Task");
  assert.equal(resultText([{ type: "text", text: "a" }, { type: "image" }]), "a\n[image]");
  assert.equal(resultText(null), "");
});

test("formatting and the relaxed-permission banner", () => {
  assert.equal(fmtCost(0.0033), "$0.0033");
  assert.equal(fmtCost(1.5), "$1.50");
  assert.equal(fmtCost(null), "");
  assert.equal(fmtDuration(900), "900 ms");
  assert.equal(fmtDuration(3469), "3.5 s");
  assert.equal(fmtDuration(125000), "2 min 5 s");
  assert.match(relaxedText("bypassPermissions") ?? "", /BYPASSED/);
  assert.equal(relaxedText("default"), null);
  assert.equal(relaxedText(undefined), null);
});

import { test } from "node:test";
import assert from "node:assert/strict";
import { addLine, duration, keysText, logText, noteText, type LogLine } from "./consolelog.ts";

test("lines are kept in order, without echoes, and not for ever", () => {
  let log: LogLine[] = [];
  log = addLine(log, "a", 1000);
  log = addLine(log, "a", 1500);
  log = addLine(log, "b", 1600);
  log = addLine(log, "a", 1700);
  log = addLine(log, "a", 2700);
  assert.deepEqual(log.map((l) => l.text), ["a", "b", "a", "a"]);
  for (let i = 0; i < 1000; i++) log = addLine(log, `n${i}`, 5000 + i);
  assert.equal(log.length, 300);
  assert.equal(log[299].text, "n999");
});

test("notes in words, unknown ones ignored", () => {
  assert.equal(duration(950), "950 ms");
  assert.equal(duration(2340), "2.3 s");
  assert.match(noteText("stall", 2340)!, /2\.3 s/);
  for (const w of ["quiet", "late_key_up", "lost_key_up", "released", "held"]) assert.ok(noteText(w, 1), w);
  assert.equal(noteText("<b>x</b>", 1), null);
});

test("the copy says how keys are sent", () => {
  const at = new Date(2026, 0, 2, 3, 4, 5).getTime();
  assert.equal(logText([{ at, text: "x" }], keysText(true, 10)), "iLO console connection list (steady keys on, 10 ms)\n03:04:05  x\n");
  assert.equal(keysText(true, 0), "steady keys on, together");
  assert.equal(keysText(false, 0), "steady keys off");
});

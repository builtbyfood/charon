import { test } from "node:test";
import assert from "node:assert/strict";
import headless from "@xterm/headless";
import { offText } from "./termoff.ts";

const make = () => new headless.Terminal({ cols: 40, rows: 6, scrollback: 100, allowProposedApi: true });
const write = (t: InstanceType<typeof headless.Terminal>, s: string) => new Promise<void>((r) => t.write(s, r));
const lines = (t: InstanceType<typeof headless.Terminal>) =>
  Array.from({ length: t.buffer.active.length }, (_, i) => t.buffer.active.getLine(i)!.translateToString(true));

test("everything printed stays, with the line that says it ended below it", async () => {
  const t = make();
  await write(t, Array.from({ length: 20 }, (_, i) => `row ${i}\r\n`).join("") + "$ sleep 9");
  await write(t, offText(false));
  const all = lines(t);
  for (let i = 0; i < 20; i++) assert.ok(all.includes(`row ${i}`), `row ${i}`);
  assert.ok(all.indexOf("[Disconnected]") > all.indexOf("$ sleep 9"));
  // The next session goes on below.
  await write(t, "[reconnecting]\r\n$ ");
  assert.ok(lines(t).indexOf("[reconnecting]") > lines(t).indexOf("[Disconnected]"));
});

test("a full-screen program's screen gives way to the shell's output, its modes are off", async () => {
  const t = make();
  await write(t, "$ vim notes\r\n");
  await write(t, "\x1b[?1049h\x1b[?1h\x1b[?1002h\x1b[?1006h\x1b[?2004h\x1b[2;4r\x1b[31m~ insert");
  assert.equal(t.buffer.active.type, "alternate");
  await write(t, offText(true));
  assert.equal(t.buffer.active.type, "normal");
  assert.ok(lines(t).includes("$ vim notes"));
  assert.equal(t.modes.mouseTrackingMode, "none");
  assert.equal(t.modes.bracketedPasteMode, false);
  assert.equal(t.modes.applicationCursorKeysMode, false);
  // No scroll region left over: output scrolls into the scrollback again.
  await write(t, "a\r\nb\r\nc\r\nd\r\ne\r\nf\r\ng\r\n");
  assert.ok(lines(t).includes("$ vim notes"));
});

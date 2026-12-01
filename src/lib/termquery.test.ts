import { test } from "node:test";
import assert from "node:assert/strict";
import { AltScreen, HiddenOutput, QueryScanner, asText } from "./termquery.ts";

test("queries vim sends at start are seen; ordinary output isn't", () => {
  for (const q of ["\x1b[c", "\x1b[0c", "\x1b[>c", "\x1b[>0c", "\x1b[=c", "\x1b[6n", "\x1b[?6n", "\x1b[5n",
    "\x1b[?2004$p", "\x1b[14t", "\x1b[18t", "\x1b[>q", "\x1b]11;?\x07", "\x1b]4;1;?\x1b\\", "\x1bP$qm\x1b\\"]) {
    assert.equal(new QueryScanner().scan(`text${q}more`), true, JSON.stringify(q));
  }
  for (const o of ["hello\r\n", "\x1b[1;31mred\x1b[0m", "\x1b[2J\x1b[H", "\x1b[?1049h", "\x1b[?25l", "\x1b]0;title\x07", "\x1b[3;4H", "\x1b[8;24;80t"]) {
    assert.equal(new QueryScanner().scan(o), false, JSON.stringify(o));
  }
});

test("a query split across chunks is still seen, and only once", () => {
  const s = new QueryScanner();
  assert.equal(s.scan("abc\x1b["), false);
  assert.equal(s.scan(">c def"), true);
  assert.equal(s.scan("ghi"), false);
});

test("alternate screen on/off from raw output, across chunks", () => {
  const a = new AltScreen();
  assert.equal(a.feed("$ vim x\r\n\x1b[?1049h\x1b[22;0;0t"), true);
  assert.equal(a.on, true);
  assert.equal(a.feed("typing"), false);
  assert.equal(a.feed("\x1b[?10"), false);
  assert.equal(a.feed("49l$ "), true);
  assert.equal(a.on, false);
  assert.equal(a.feed("\x1b[?47h\x1b[?47l"), false); // on and off in one chunk: no change
  a.feed("\x1b[?1047h");
  assert.equal(a.on, true);
  a.reset();
  assert.equal(a.on, false);
});

test("a hidden tab buffers output but parses a query now", () => {
  const h = new HiddenOutput();
  assert.equal(h.decide("ls output\r\n"), "buffer");
  assert.equal(h.decide("\x1b[?1049h\x1b[>c"), "parse");
  assert.equal(h.decide("more"), "buffer");
  assert.equal(new HiddenOutput(false).decide("\x1b[>c"), "buffer");
});

test("bytes as text keep escapes whatever the encoding", () => {
  assert.equal(asText(new Uint8Array([0x1b, 0x5b, 0x3e, 0x63, 0xc3, 0xa9])), "\x1b[>cÃ©");
});

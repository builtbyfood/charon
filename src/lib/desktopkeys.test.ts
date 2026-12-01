import { test } from "node:test";
import assert from "node:assert/strict";
import { SCANCODES, codeFor, comboPlan, desktopPoint, hashPixels, keysymFor, keysymForChar, rdpSize, rdpTextPlan } from "./desktopkeys.ts";

test("every key name the backend accepts has a scancode and a keysym", () => {
  const names = ["ctrl", "alt", "shift", "win", "enter", "esc", "tab", "space", "backspace", "del", "insert", "home", "end", "pageup", "pagedown",
    "up", "down", "left", "right", "printscreen", "menu", "capslock", "numlock", "scrolllock", "pause", "power", "sleep", "f1", "f12", "f24", "a", "z", "0", "9",
    "-", "=", "[", "]", "\\", ";", "'", ",", ".", "/", "`", "+"];
  for (const n of names) {
    const code = codeFor(n);
    assert.ok(code && SCANCODES[code] !== undefined, `scancode for ${n} (${code})`);
    assert.ok(keysymFor(n) !== null, `keysym for ${n}`);
  }
  assert.equal(codeFor("é"), null, "no physical key; typed as unicode instead");
});

test("scancodes: extended keys carry 0xE0", () => {
  assert.equal(SCANCODES[codeFor("del")!], 0xe053);
  assert.equal(SCANCODES[codeFor("win")!], 0xe05b);
  assert.equal(SCANCODES[codeFor("ctrl")!], 0x1d);
  assert.equal(SCANCODES.KeyR, 0x13);
});

test("keysyms", () => {
  assert.equal(keysymFor("enter"), 0xff0d);
  assert.equal(keysymFor("f1"), 0xffbe);
  assert.equal(keysymFor("f12"), 0xffc9);
  assert.equal(keysymForChar("a"), 0x61);
  assert.equal(keysymForChar("é"), 0xe9);
  assert.equal(keysymForChar("€"), 0x010020ac);
  assert.equal(keysymForChar("\n"), 0xff0d);
});

test("combos press in order and release in reverse", () => {
  assert.deepEqual(comboPlan(["ctrl", "alt", "del"]).map((s) => `${s.name}${s.down ? "↓" : "↑"}`),
    ["ctrl↓", "alt↓", "del↓", "del↑", "alt↑", "ctrl↑"]);
});

test("RDP text: unicode per character, newlines as Enter", () => {
  assert.deepEqual(rdpTextPlan("hi\r\n\tö"), [{ unicode: "h" }, { unicode: "i" }, { code: "Enter" }, { code: "Tab" }, { unicode: "ö" }]);
  assert.deepEqual(rdpTextPlan("😀"), [{ unicode: "😀" }], "astral characters stay whole");
});

test("pointer → desktop pixel through CSS scaling", () => {
  const rect = { left: 10, top: 20, width: 640, height: 400 };
  assert.deepEqual(desktopPoint(10, 20, rect, { width: 1280, height: 800 }), { x: 0, y: 0 });
  assert.deepEqual(desktopPoint(330, 220, rect, { width: 1280, height: 800 }), { x: 640, y: 400 });
  assert.deepEqual(desktopPoint(9999, -5, rect, { width: 1280, height: 800 }), { x: 1279, y: 0 }, "clamped");
});

test("RDP desktop size: physical pixels, even width, within limits", () => {
  assert.deepEqual(rdpSize(1001, 700, 1), { width: 1000, height: 700, scale: 100 });
  assert.deepEqual(rdpSize(800, 600, 1.5), { width: 1200, height: 900, scale: 150 });
  assert.deepEqual(rdpSize(50, 50, 1), { width: 200, height: 200, scale: 100 });
  assert.equal(rdpSize(9000, 100, 1).width, 8192);
});

test("pixel hash changes with content", () => {
  const a = new Uint8ClampedArray(16), b = new Uint8ClampedArray(16);
  assert.equal(hashPixels(a), hashPixels(b));
  b[5] = 1;
  assert.notEqual(hashPixels(a), hashPixels(b));
});

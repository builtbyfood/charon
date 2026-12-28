import { test } from "node:test";
import assert from "node:assert/strict";
import { Asks, fromPage, pageIdle, pageShot, pageState } from "./consolemsg.ts";

const frame = {}, origin = "http://abc.localhost:5000";

test("only the tab's own frame on its own origin is heard", () => {
  const data = { charon: "ready" };
  assert.deepEqual(fromPage({ source: frame, origin, data }, frame, origin), { kind: "ready" });
  assert.equal(fromPage({ source: {}, origin, data }, frame, origin), null, "another window");
  assert.equal(fromPage({ source: frame, origin: "http://evil.example", data }, frame, origin), null, "navigated away");
  assert.equal(fromPage({ source: null, origin, data }, null, origin), null, "no frame yet");
  assert.equal(fromPage({ source: frame, origin: "", data }, frame, ""), null);
  for (const bad of [null, 1, "x", {}, { charon: 1 }, { charon: "run", cmd: "x" }, { charon: "reply" }]) {
    assert.equal(fromPage({ source: frame, origin, data: bad }, frame, origin), null, JSON.stringify(bad));
  }
});

test("page data is checked", () => {
  const s = pageState({ width: 1024, height: 1e99, rect: { x: -5, y: 2, w: NaN, h: 10 }, dpr: "2", frame_age_ms: 5, page_visible: 1 });
  assert.deepEqual(s, { width: 1024, height: 16384, rect: { x: -5, y: 2, w: 0, h: 10 }, found: false, dpr: 1, frame_age_ms: 5, frames_total: 0, page_visible: false });
  assert.equal(pageShot({ png_b64: "iVBORw0KGgoAAAA=", scale: 0.5 }).scale, 0.5);
  for (const png of [undefined, "", "aGVsbG8=", 'iVBORw0KGgo"><script>']) assert.throws(() => pageShot({ png_b64: png }));
  assert.equal(pageIdle({ idle: "yes" }).idle, false);
});

test("answers find their question; the rest is ignored", async () => {
  const sent: Record<string, unknown>[] = [];
  const a = new Asks((m) => sent.push(m));
  const one = a.ask("info"), two = a.ask("shot", { scale: 1, id: "mine" }), three = a.ask("idle");
  assert.deepEqual(sent.map((m) => m.charon), ["info", "shot", "idle"]);
  assert.notEqual(sent[1].id, "mine");
  a.answer({ kind: "reply", id: "nope", ok: true, error: "", data: {} });
  a.answer({ kind: "reply", id: String(sent[1].id), ok: false, error: "nothing on screen yet", data: {} });
  a.answer({ kind: "reply", id: String(sent[0].id), ok: true, error: "", data: { width: 3 } });
  assert.deepEqual(await one, { width: 3 });
  await assert.rejects(two, /nothing on screen/);
  a.drop("closed");
  await assert.rejects(three, /closed/);
  await assert.rejects(a.ask("info", {}, 10), /did not answer/);
});

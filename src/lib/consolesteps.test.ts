import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { missing, modelText, putStep, stepLines, stepsText, type StepEvent, type Steps } from "./consolesteps.ts";

const seven = { name: "iLO 7", firmware: "1.12", viewOnly: true };
const run = (...e: StepEvent[]): Steps => e.reduce(putStep, {} as Steps);
const ok = (step: string, http?: number): StepEvent => ({ step, ok: true, http });

test("ok, failed, skipped, and a sign-out after a failure", () => {
  const s = run(ok("tls"), ok("certificate"), ok("generation", 200), ok("sign_in", 201), { step: "page", ok: false, why: "page_not_found", http: 404 }, ok("sign_out", 200));
  const lines = stepLines(s, seven);
  assert.deepEqual(lines.map((l) => l.state), ["ok", "ok", "ok", "ok", "failed", "skipped", "skipped", "skipped", "skipped", "ok"]);
  assert.equal(lines[2].note, "iLO 7, firmware 1.12, HTTP 200");
  assert.equal(lines[4].note, "page not found, HTTP 404");
  const text = stepsText(s, seven);
  assert.match(text, /^failed   Console page: page not found, HTTP 404$/m);
  assert.match(text, /^skipped  First picture$/m);
});

test("an unknown generation is told, and nothing is skipped for it", () => {
  const s = run(ok("tls"), { step: "generation", ok: false, why: "generation_unknown", http: 404 });
  const lines = stepLines(s, null);
  assert.match(lines[2].note, /^unknown generation, firmware unknown, the start page/);
  assert.ok(!lines.some((l) => l.state === "skipped"));
  assert.equal(modelText({ name: null, firmware: "1.2", viewOnly: true }), "unknown generation, firmware 1.2");
});

test("an unknown message: length and direction only; unknown steps and reasons stay out", () => {
  const s = run({ step: "first_message", ok: false, why: "other_format", bytes: 71, from: "page" }, { step: "10.0.0.1", ok: true });
  assert.equal(stepLines(s, seven)[7].note, "first message has another format, 71 bytes from the page");
  const t = stepsText(run({ step: "page", ok: false, why: "https://secret-host/" }, { step: "10.0.0.1", ok: true }), seven);
  assert.ok(!/secret-host|10\.0/.test(t), t);
});

test("what a page that hangs is waiting for", () => {
  assert.deepEqual(missing({}), { step: "page", why: "no_connection" });
  assert.deepEqual(missing(run(ok("page"))), { step: "scripts", why: "decoder_not_found" });
  assert.deepEqual(missing(run(ok("page"), ok("scripts"))), { step: "socket", why: "no_socket" });
  assert.equal(missing(run(ok("page"), { step: "scripts", ok: false, why: "decoder_other_name" })), null, "already told");
});

test("every step and reason of the proxy has words here", () => {
  const read = (p: string) => readFileSync(new URL(p, import.meta.url), "utf8");
  const words = read("./consolesteps.ts");
  const codes = [...read("../../src-tauri/src/bridge/web/steps.rs").matchAll(/=> "([a-z_]+)"/g), ...read("../../src-tauri/src/bridge/web.rs").matchAll(/Self::\w+ => "([a-z_]+)",/g)].map((m) => m[1]);
  assert.ok(codes.length > 30);
  for (const c of codes) assert.ok(words.includes(`"${c}"`) || words.includes(`  ${c}: "`), c);
});

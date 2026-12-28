import { test } from "node:test";
import assert from "node:assert/strict";
import { DELAYS_MS, nextRetry, refusalKind, retryText, worthRetrying } from "./autoreconnect.ts";

test("retries back off, then give up", () => {
  assert.deepEqual(nextRetry(0, 100), { attempt: 1, at: 1100 });
  assert.deepEqual(nextRetry(2, 0), { attempt: 3, at: 4000 });
  assert.equal(nextRetry(DELAYS_MS.length, 0), null);
});

test("only unexpected losses of a live connection retry", () => {
  assert.equal(worthRetrying({ clean: false, wasUp: true, why: "websocket closed" }), true);
  assert.equal(worthRetrying({ clean: true, wasUp: true, why: "user logged off" }), false);
  assert.equal(worthRetrying({ clean: false, wasUp: false, why: "target unreachable" }), false);
  assert.equal(worthRetrying({ clean: false, wasUp: true, why: "Logon failure" }), false);
});

test("countdown text", () => {
  assert.equal(retryText({ attempt: 2, at: 4000 }, 1200), "reconnecting in 3s (2/5)");
});

test("a refused login asks once and never retries by itself; other refusals stop", () => {
  for (const k of ["need_credential", "wrong_password"]) assert.equal(refusalKind(k), "ask");
  for (const k of ["no_licence", "no_privilege", "console_disabled", "too_many_sessions", "in_use", "session_ended", "ended_unclear"]) assert.equal(refusalKind(k), "stop");
  assert.equal(refusalKind("error"), "other");
});

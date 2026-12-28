import { test } from "node:test";
import assert from "node:assert/strict";
import { busyText, parsePort, tokenLasts } from "./mcpport.ts";

test("a port is a number from 1024 to 65535", () => {
  assert.deepEqual(parsePort(" 24001 "), { port: 24001 });
  assert.deepEqual([parsePort("1024"), parsePort("65535")], [{ port: 1024 }, { port: 65535 }]);
  for (const bad of ["", "0", "80", "1023", "65536", "99999", "2e4", "-2000", "0x5000", "24001.5", "abc"]) assert.ok("error" in parsePort(bad), bad);
});

test("a taken port is named, and Charon only when it is one", () => {
  const b = { port: 24001, reserved: false, program: null, charon: false, same_data: false };
  const say = (x: object) => busyText({ port: 50123, busy: { ...b, ...x } })!;
  assert.equal(busyText({ port: 24001, busy: null }), null);
  assert.match(say({}), /^Port 24001 is in use by another program\. .* temporary port 50123\.$/);
  assert.match(say({ program: "node" }), /in use by node/);
  assert.match(say({ program: "charon", charon: true }), /another Charon is using it/);
  assert.match(say({ program: "charon", charon: true, same_data: true }), /already running, with the same data/);
  assert.match(say({ reserved: true }), /reserved by the system/);
});

test("how long the token lasts", () => {
  assert.match(tokenLasts({ token_kept: { kind: "saved" } }).config, /valid until you regenerate it/);
  assert.match(tokenLasts({ token_kept: { kind: "each-start" } }).config, /next start/);
  assert.match(tokenLasts({ token_kept: { kind: "not-saved", why: "icacls failed" } }).why!, /only you can read.*icacls failed/);
});

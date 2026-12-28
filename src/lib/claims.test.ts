import { test } from "node:test";
import assert from "node:assert/strict";
import { broadcastSplit, byClient, claimText, inputAction, isHeld, pasteRefused, sinceText, tabPrefix } from "./claims.ts";
import type { ClaimView } from "./api.ts";

const claim = (session: string, more: Partial<ClaimView> = {}): ClaimView =>
  ({ session, client: "Claude Code", client_id: "c1", label: null, since: new Date(2026, 11, 12, 14, 2).getTime(), auto: false, own_tab: false, ...more });

test("typing into a claimed tab: blocked with the prompt, then dropped after Watch only; warn and allow send", () => {
  const c = claim("s1");
  assert.equal(inputAction("block", c, false), "prompt");
  assert.equal(inputAction("block", c, true), "drop");
  assert.equal(inputAction("warn", c, false), "warn");
  assert.equal(inputAction("allow", c, false), "send");
  assert.equal(inputAction("block", null, false), "send");
  // A command running there right now (auto claim) blocks too.
  assert.equal(inputAction("block", claim("s1", { auto: true }), false), "prompt");
  // Claude Code's own tab: the user types its prompts.
  assert.equal(inputAction("block", claim("s1", { own_tab: true }), false), "send");
});

test("pastes are refused on any claimed tab but Claude Code's own", () => {
  assert.equal(pasteRefused(claim("s1")), true);
  assert.equal(pasteRefused(claim("s1", { auto: true })), true);
  assert.equal(pasteRefused(claim("s1", { own_tab: true })), false);
  assert.equal(pasteRefused(undefined), false);
});

test("a claimed tab is skipped by broadcast", () => {
  const claims = new Map([["s2", claim("s2")]]);
  const r = broadcastSplit([{ id: "a", session: "s1" }, { id: "b", session: "s2" }, { id: "c", session: null }], (s) => claims.get(s));
  assert.deepEqual(r.send.map((t) => t.id), ["a", "c"]);
  assert.deepEqual(r.skipped.map((t) => t.id), ["b"]);
});

test("how a claim reads", () => {
  const now = new Date(2026, 11, 12, 15, 0).getTime();
  assert.equal(tabPrefix(claim("s1")), "⚙ Claude");
  assert.equal(claimText(claim("s1", { label: "deploy" }), now), "In use by Claude Code · deploy · since 14:02");
  assert.equal(claimText(claim("s1"), now), "In use by Claude Code · since 14:02");
  assert.equal(sinceText(new Date(2026, 11, 11, 9, 5).getTime(), now), "Dec 11 09:05");
  assert.equal(isHeld(claim("s1", { auto: true })), false);
});

test("the Agents panel groups held claims by client", () => {
  const g = byClient([
    claim("s3", { client: "Cursor", since: 3 }),
    claim("s1", { since: 1 }),
    claim("s2", { since: 2 }),
    claim("s4", { auto: true, since: 0 }),
  ]);
  assert.deepEqual(g.map((x) => [x.client, x.claims.map((c) => c.session)]), [["Claude Code", ["s1", "s2"]], ["Cursor", ["s3"]]]);
});

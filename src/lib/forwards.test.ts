// Run with `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { forwardBadge, forwardsFromRows, inheritedForwards, isAnyBind, isLoopback, label, mergeForwards, rowFrom, type FwdRow } from "./forwards.ts";
import type { Forward, Node } from "./api.ts";

const row = (o: Partial<FwdRow>): FwdRow => ({ id: "x", kind: "local", bind: "127.0.0.1", port: "", host: "", hostPort: "", auto: true, ...o });
const F = (id: string, port: number, o: Partial<Forward> = {}): Forward => ({ id, kind: "local", bind: "127.0.0.1", port, host: "h", host_port: 80, auto: true, ...o });

test("rows become forwards, with the first problem named", () => {
  assert.deepEqual(forwardsFromRows([row({ port: "8443", host: "morpheus", hostPort: "443" })]),
    [{ id: "x", kind: "local", bind: "127.0.0.1", port: 8443, host: "morpheus", host_port: 443, auto: true }]);
  assert.deepEqual(forwardsFromRows([row({ kind: "dynamic", port: "1080", host: "ignored", bind: "" })]),
    [{ id: "x", kind: "dynamic", bind: "127.0.0.1", port: 1080, host: "", host_port: 0, auto: true }]);
  assert.deepEqual(forwardsFromRows([row({})]), [], "an empty row is dropped");
  assert.match(forwardsFromRows([row({ port: "8443" })]) as string, /target host/);
  assert.match(forwardsFromRows([row({ port: "70000", host: "h", hostPort: "1" })]) as string, /1–65535/);
  assert.match(forwardsFromRows([row({ port: "1", host: "h", hostPort: "x" })]) as string, /target port/);
  assert.match(forwardsFromRows([row({ port: "1", host: "a b", hostPort: "2" })]) as string, /spaces/);
  assert.match(forwardsFromRows([row({ id: "a", port: "8080", host: "h", hostPort: "1" }), row({ id: "b", port: "8080", host: "g", hostPort: "2" })]) as string, /two forwards/);
  // A remote and a local forward may share a port number (different machines).
  assert.equal((forwardsFromRows([row({ id: "a", port: "2222", host: "h", hostPort: "1" }), row({ id: "b", kind: "remote", port: "2222", host: "h", hostPort: "22" })]) as Forward[]).length, 2);
  assert.deepEqual(rowFrom(F("a", 8443)), { id: "a", kind: "local", bind: "127.0.0.1", port: "8443", host: "h", hostPort: "80", auto: true });
});

test("labels match the backend's", () => {
  assert.equal(label(F("a", 8443, { host: "morpheus", host_port: 443 })), "127.0.0.1:8443 → morpheus:443");
  assert.equal(label(F("d", 1080, { kind: "dynamic" })), "127.0.0.1:1080 (SOCKS5)");
  assert.equal(label(F("r", 2222, { kind: "remote", host: "127.0.0.1", host_port: 22 })), "server 127.0.0.1:2222 → 127.0.0.1:22");
  assert.equal(label(F("6", 8080, { bind: "::1" })), "[::1]:8080 → h:80");
  assert.ok(isAnyBind("0.0.0.0") && isAnyBind("*") && !isAnyBind("127.0.0.1"));
  assert.ok(isLoopback("127.0.0.1") && isLoopback("[::1]") && !isLoopback("10.0.0.1"));
});

test("folder forwards are inherited by id, switched off per node", () => {
  const a = F("a", 8443), b = F("b", 1080, { kind: "dynamic" });
  assert.deepEqual(mergeForwards([a, b], [F("a", 9443), F("c", 1)]), [F("a", 9443), b, F("c", 1)]);
  assert.deepEqual(mergeForwards(undefined, [a]), [a]);
  const nodes: Node[] = [
    { id: "root", parent_id: null, kind: "folder", name: "prod", sort: 0, settings: { forwards: [a, b] } },
    { id: "eu", parent_id: "root", kind: "folder", name: "eu", sort: 0, settings: { forwards_off: ["b"] } },
    { id: "web", parent_id: "eu", kind: "ssh", name: "web", sort: 0, settings: {} },
    { id: "db", parent_id: "eu", kind: "ssh", name: "db", sort: 0, settings: { forwards_off: ["a"] } },
    { id: "own", parent_id: null, kind: "ssh", name: "own", sort: 0, settings: { forwards: [F("o", 5432)] } },
    { id: "plain", parent_id: null, kind: "ssh", name: "plain", sort: 0, settings: {} },
  ];
  const inh = inheritedForwards(nodes, "eu");
  assert.deepEqual(inh.forwards.map((f) => f.id), ["a", "b"]);
  assert.deepEqual(inh.off, ["b"]);
  assert.equal(forwardBadge(nodes, nodes[0]), "own");
  assert.equal(forwardBadge(nodes, nodes[2]), "inherited");
  assert.equal(forwardBadge(nodes, nodes[3]), null, "both inherited ones are off");
  assert.equal(forwardBadge(nodes, nodes[4]), "own");
  assert.equal(forwardBadge(nodes, nodes[5]), null);
});

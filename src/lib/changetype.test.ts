import { test } from "node:test";
import assert from "node:assert/strict";
import { TYPES, aType, credentialFits, dropped, jumpBlock, jumpUsers, portFor, switchNotes, switchType, tierFor, type Memory, type SwitchContext } from "./changetype.ts";
import { formFromSettings, settingsFromForm, type NodeForm } from "./nodeform.ts";
import { defaultPort, isDesktopKind, type Kind } from "./kinds.ts";
import type { Node, Settings } from "./api";

const ALL = TYPES.map((t) => t.kind);
const node = (kind: Kind, settings: Settings = {}, more: Partial<Node> = {}): Node => ({ id: "n", parent_id: null, kind, name: "web", sort: 0, settings, ...more });
const cx = (o: Partial<SwitchContext> = {}): SwitchContext => ({ secretKind: (n) => ({ key1: "key", pw: "password" })[n], defaultTier: () => "read", ...o });
/** Everything a connection can have. */
const FULL: Settings = {
  host: "h", port: 2222, user: "u", credential: "pw", jump_host: "bastion", color: "#abcdef", tags: ["a"], startup: ["ls"],
  shell_integration: false, mcp_tier: "read", shell: "bash", cwd: "/x", remote_shell: "zsh", font: "Hack", font_size: 15,
  serial: { port: "COM3", baud: 115200, data_bits: 8, parity: "none", stop_bits: 1 },
  desktop: { domain: "CORP", resize: "fit", view_only: true, steady_keys: false, key_hold_ms: 0, drives: [{ name: "D", path: "/d" }] },
  forwards: [{ id: "f1", kind: "dynamic", bind: "127.0.0.1", port: 1080, host: "", host_port: 0, auto: true }],
};
const saved = (kind: Kind): Settings => {
  const r = settingsFromForm(formFromSettings(FULL), kind);
  assert.ok(r.ok);
  return JSON.parse(JSON.stringify(r.settings));
};
const save = (f: NodeForm, kind: Kind): Settings => {
  const r = settingsFromForm(f, kind);
  assert.ok(r.ok, r.ok ? "" : r.error);
  return JSON.parse(JSON.stringify(r.settings));
};

test("each pair of types: what both use goes along, switching back restores all, nothing foreign is saved", () => {
  for (const from of ALL) for (const to of ALL) {
    if (from === to) continue;
    const s = saved(from), f = formFromSettings(s), before = JSON.stringify(f);
    let m: Memory = switchType(f, from, to, {}, cx());
    f.serialPort ||= "COM9";
    const next = save(f, to), pair = `${from} to ${to}`;
    assert.deepEqual([next.color, next.tags, next.mcp_tier], ["#abcdef", ["a"], "read"], pair);
    const net = (k: Kind) => k === "ssh" || isDesktopKind(k);
    if (net(from) && net(to)) assert.deepEqual([next.host, next.user, next.credential, next.jump_host, next.port], ["h", "u", "pw", "bastion", 2222], pair);
    if (!net(to)) assert.deepEqual([next.host, next.user, next.jump_host, next.port], [undefined, undefined, undefined, undefined], pair);
    if (to !== "ssh") assert.equal(next.forwards ?? next.remote_shell, undefined, pair);
    if (to !== "serial") assert.equal(next.serial, undefined, pair);
    if (to !== "local") assert.equal(next.shell ?? next.cwd, undefined, pair);
    if (!isDesktopKind(to)) assert.equal(next.desktop, undefined, pair);
    if (isDesktopKind(to)) assert.equal(next.startup ?? next.font ?? next.shell_integration, undefined, pair);
    // The new settings are what the form of that type gives again.
    assert.deepEqual(save(formFromSettings(next), to), next, pair);
    if (from !== "serial") f.serialPort = "";
    m = switchType(f, to, from, m, cx());
    assert.equal(JSON.stringify(f), before, `${pair} and back`);
    assert.deepEqual(save(f, from), s, pair);
  }
});

test("port: the old default or empty gives the new default, another one stays", () => {
  const net = ALL.filter((k) => k !== "local" && k !== "serial");
  for (const a of net) for (const b of net) {
    if (a === b) continue;
    assert.equal(portFor("", a, b), "", "empty = the default");
    assert.equal(portFor(String(defaultPort(a)), a, b), "", `${a} to ${b}`);
    assert.equal(portFor("2222", a, b), "2222");
    // The folder's port must not take the place of the default.
    assert.equal(portFor("", a, b, 2022), String(defaultPort(b)));
    assert.equal(portFor("", a, b, defaultPort(b)), "");
  }
  assert.equal(portFor("443", "ssh", "ilo"), "443");
  // Through a type without a port, and through two: still what the user typed for SSH.
  const f = formFromSettings({ host: "h", port: 22 });
  let m = switchType(f, "ssh", "serial", {}, cx());
  m = switchType(f, "serial", "rdp", m, cx());
  assert.equal(f.port, "");
  m = switchType(f, "rdp", "ssh", m, cx());
  assert.equal(f.port, "22");
  // Typed for the new type: that is what counts from then on.
  m = switchType(f, "ssh", "rdp", m, cx());
  f.port = "3390";
  m = switchType(f, "rdp", "ssh", m, cx());
  assert.equal(f.port, "3390");
});

test("a kept port is shown with the default beside it", () => {
  const n = node("ssh", { host: "h", port: 2222 }), f = formFromSettings(n.settings);
  const m = switchType(f, "ssh", "rdp", {}, cx());
  assert.match(switchNotes(n, false, f, "rdp", m, cx())[0], /^Port 2222 is kept.*3389/);
  f.port = "";
  assert.doesNotMatch(switchNotes(n, false, f, "rdp", m, cx()).join(), /2222/);
});

test("an SSH key is taken out for the other types, comes back, and the form says so", () => {
  assert.ok(credentialFits("key", "ssh") && credentialFits("password", "rdp") && credentialFits(undefined, "rdp"));
  for (const to of ["rdp", "vnc", "ilo", "local"] as const) {
    const n = node("ssh", { host: "h", credential: "key1" }), f = formFromSettings(n.settings);
    let m = switchType(f, "ssh", to, {}, cx());
    assert.equal(f.credential, "");
    assert.match(switchNotes(n, false, f, to, m, cx()).join("\n"), /"key1" is an SSH key.*stays in the vault/);
    m = switchType(f, to, "ssh", m, cx());
    assert.equal(f.credential, "key1");
    // A password, or a name that isn't in the vault, stays.
    for (const c of ["pw", "gone"]) {
      const g = formFromSettings({ host: "h", credential: c });
      switchType(g, "ssh", to, {}, cx());
      assert.equal(g.credential, c);
    }
  }
});

test("the tier goes back to the default with every change, and never up", () => {
  for (const from of ALL) for (const to of ALL) {
    if (from === to) continue;
    const n = node(from, { host: "h", mcp_tier: "trusted", mcp_sudo: true }), f = formFromSettings(n.settings);
    let m = switchType(f, from, to, {}, cx());
    assert.deepEqual([f.mcp, f.mcpSudo], ["", false], `${from} to ${to}`);
    const said = switchNotes(n, false, f, to, m, cx()).join("\n");
    assert.match(said, /MCP tier was trusted.*default \(read\)/);
    assert.match(said, /sudo password is off/);
    // Chosen again for the new type on purpose: that holds, and the note goes.
    const g = { ...f, mcp: "trusted" };
    assert.doesNotMatch(switchNotes(n, false, g, to, m, cx()).join("\n"), /MCP tier was/);
    m = switchType(f, to, from, m, cx());
    assert.deepEqual([f.mcp, f.mcpSudo], ["trusted", true]);
  }
  assert.equal(tierFor("exec-approve", "read"), "");
  assert.equal(tierFor("exec-approve", "exec-approve"), "");
  assert.equal(tierFor("exec-approve", "trusted"), "exec-approve", "the default would be wider");
  assert.equal(tierFor("read", "trusted"), "read");
  assert.equal(tierFor("", "trusted"), "");
});

test("what Save drops: only what is set, and only what the new type has no use for", () => {
  const says = (from: Kind, s: Settings, to: Kind) => dropped(node(from, s), formFromSettings(s), to);
  assert.deepEqual(says("ssh", { host: "h", user: "u", port: 22 }, "rdp"), []);
  assert.deepEqual(says("ssh", { host: "h", port: 22 }, "local"), ["host"]);
  assert.deepEqual(says("ssh", saved("ssh"), "rdp"), ["startup commands", "shell integration", "shell", "terminal font", "terminal font size", "port forwards"]);
  assert.deepEqual(says("ssh", saved("ssh"), "serial"), ["host", "user", "port", "credential", "jump host", "shell", "port forwards"]);
  assert.deepEqual(says("rdp", saved("rdp"), "vnc"), ["domain", "shared folders"]);
  assert.deepEqual(says("rdp", saved("rdp"), "ilo"), ["domain", "desktop size", "shared folders"]);
  assert.deepEqual(says("ilo", saved("ilo"), "ssh"), ["steady keys", "key hold"]);
  assert.deepEqual(says("serial", saved("serial"), "ssh"), ["serial port and line settings"]);
  assert.deepEqual(says("ssh", saved("ssh"), "ssh"), []);
  // The form isn't complete for the new type yet: no false alarm.
  const s: Settings = { host: "h", user: "u" };
  assert.deepEqual(dropped(node("ssh", s), { ...formFromSettings(s), port: "99999" }, "rdp"), []);
});

test("a jump host can't become another type while others go through it", () => {
  const b = node("ssh", { host: "10.0.0.9" }, { id: "b", name: "bastion" });
  const nodes = [
    b,
    node("ssh", { host: "10.0.0.9" }, { id: "b2", name: "second" }),
    node("rdp", { jump_host: " bastion " }, { id: "1", name: "win11" }),
    node("folder", { jump_host: "10.0.0.9" }, { id: "2", name: "Site B" }),
    node("ssh", { jump_host: "ops@bastion" }, { id: "3", name: "by address" }),
    node("serial", { jump_host: "bastion" }, { id: "4", name: "console" }),
    node("ssh", { jump_host: "second" }, { id: "5", name: "other" }),
  ];
  assert.deepEqual(jumpUsers(nodes, b).map((n) => n.id), ["1", "2"]);
  for (const to of ALL) {
    const why = jumpBlock(nodes, b, to);
    if (to === "ssh") { assert.equal(why, null); continue; }
    assert.ok(why?.includes("win11, folder Site B") && why.includes(aType(to)), String(why));
  }
  assert.equal(jumpBlock(nodes, nodes[2], "ssh"), null);
  assert.equal(jumpBlock([b], b, "rdp"), null);
});

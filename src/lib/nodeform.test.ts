// Run with `npm test` (node:test, TypeScript stripped natively by Node ≥ 22.18).
import { test } from "node:test";
import assert from "node:assert/strict";
import { formFromSettings, settingsFromForm } from "./nodeform.ts";
import { defaultPort } from "./kinds.ts";
import type { Settings } from "./api.ts";

/** What the store hands the UI for a folder with nothing set: every key present, every value null. */
const STORED_EMPTY = JSON.parse(
  '{"host":null,"port":null,"user":null,"credential":null,"jump_host":null,"color":null,"tags":null,"startup":null,' +
  '"shell_integration":null,"mcp_tier":null,"shell":null,"cwd":null,"serial":null}',
) as Settings;

test("editing a folder without touching anything keeps every field on inherit", () => {
  const r = settingsFromForm(formFromSettings(STORED_EMPTY), "folder");
  assert.ok(r.ok);
  for (const [k, v] of Object.entries(r.settings)) assert.equal(v, undefined, `${k} flipped from inherit to ${JSON.stringify(v)}`);
  // JSON.stringify drops undefined, so nothing reaches the backend as an explicit value.
  assert.equal(JSON.stringify(r.settings), "{}");
});

test("null tri-states are not stringified into the select values", () => {
  const f = formFromSettings(STORED_EMPTY);
  assert.equal(f.shellInt, "");
  assert.equal(f.mcp, "");
  assert.equal(f.port, "");
  assert.equal(f.color, "");
  assert.equal(f.startup, "");
});

test("explicit values survive a round trip", () => {
  const s: Settings = {
    host: "h", port: 2222, user: "u", credential: "c", jump_host: "j", color: "#abcdef",
    tags: ["a", "b"], startup: ["uptime", "ls"], shell_integration: false, mcp_tier: "trusted", font: "Hack", font_size: 15,
  };
  const r = settingsFromForm(formFromSettings(s), "ssh");
  assert.ok(r.ok);
  assert.deepEqual(r.settings, { ...s, shell: undefined, cwd: undefined, serial: undefined, mcp_sudo: undefined, remote_shell: undefined, desktop: undefined });
  const on = settingsFromForm(formFromSettings({ shell_integration: true }), "folder");
  assert.ok(on.ok); assert.equal(on.settings.shell_integration, true);
});

test("mcp_sudo round-trips and defaults off", () => {
  // Unset → false in the form → undefined back out (inherit).
  assert.equal(formFromSettings({}).mcpSudo, false);
  const off = settingsFromForm(formFromSettings({}), "ssh");
  assert.ok(off.ok); assert.equal(off.settings.mcp_sudo, undefined);
  // Explicit true survives.
  assert.equal(formFromSettings({ mcp_sudo: true }).mcpSudo, true);
  const on = settingsFromForm(formFromSettings({ mcp_tier: "trusted", mcp_sudo: true }), "ssh");
  assert.ok(on.ok); assert.equal(on.settings.mcp_sudo, true);
});

test("remote shell: SSH hosts and folders keep it, other kinds drop it", () => {
  const f = { ...formFromSettings({}), remoteShell: " /usr/bin/zsh " };
  const ssh = settingsFromForm(f, "ssh");
  assert.ok(ssh.ok); assert.equal(ssh.settings.remote_shell, "/usr/bin/zsh");
  const dir = settingsFromForm(f, "folder");
  assert.ok(dir.ok); assert.equal(dir.settings.remote_shell, "/usr/bin/zsh");
  const loc = settingsFromForm(f, "local");
  assert.ok(loc.ok); assert.equal(loc.settings.remote_shell, undefined);
  assert.equal(formFromSettings(JSON.parse('{"remote_shell":null}')).remoteShell, "");
});

test("validation", () => {
  const f = formFromSettings({});
  assert.deepEqual(settingsFromForm({ ...f, port: "70000" }, "ssh"), { ok: false, error: "port must be 1–65535" });
  assert.deepEqual(settingsFromForm(f, "serial"), { ok: false, error: "serial port is required" });
  const ser = settingsFromForm({ ...f, serialPort: "COM3", baud: "115200" }, "serial");
  assert.ok(ser.ok);
  assert.deepEqual(ser.settings.serial, { port: "COM3", baud: 115200, data_bits: 8, parity: "none", stop_bits: 1 });
});

test("terminal font: inherits when blank, round-trips when set", () => {
  const blank = settingsFromForm(formFromSettings(JSON.parse('{"font":null,"font_size":null}')), "ssh");
  assert.ok(blank.ok); assert.equal(blank.settings.font, undefined); assert.equal(blank.settings.font_size, undefined);
  const set = settingsFromForm({ ...formFromSettings({}), font: " Hack ", fontSize: 15 }, "folder");
  assert.ok(set.ok); assert.equal(set.settings.font, "Hack"); assert.equal(set.settings.font_size, 15);
  assert.equal(formFromSettings({ font: "Hack", font_size: 15 }).fontSize, 15);
  const bad = settingsFromForm({ ...formFromSettings({}), fontSize: 99 }, "ssh");
  assert.ok(bad.ok); assert.equal(bad.settings.font_size, undefined);
});

test("desktop nodes: host, domain, resize; shell-only fields dropped", () => {
  const f = { ...formFromSettings({}), host: "win11", domain: "CORP", resize: "dynamic" as const, startup: "ls", shellInt: "true" as const, font: "Hack" };
  const r = settingsFromForm(f, "rdp");
  assert.ok(r.ok);
  if (!r.ok) return;
  assert.equal(r.settings.host, "win11");
  assert.deepEqual(r.settings.desktop, { domain: "CORP", resize: "dynamic", width: undefined, height: undefined, view_only: undefined, drives: undefined });
  assert.equal(r.settings.startup, undefined);
  assert.equal(r.settings.shell_integration, undefined);
  assert.equal(r.settings.font, undefined);
});

test("desktop size is checked; fixed needs both; VNC view-only round-trips; no desktop block when blank", () => {
  const base = formFromSettings({});
  const bad = settingsFromForm({ ...base, host: "h", width: "99" }, "rdp");
  assert.equal(bad.ok, false);
  const fixed = settingsFromForm({ ...base, host: "h", resize: "fixed", width: "1280" }, "rdp");
  assert.equal(fixed.ok, false);
  const vnc = settingsFromForm({ ...base, host: "h", viewOnly: "true", domain: "ignored" }, "vnc");
  assert.ok(vnc.ok);
  if (vnc.ok) {
    assert.deepEqual(vnc.settings.desktop, { domain: undefined, resize: undefined, width: undefined, height: undefined, view_only: true, drives: undefined });
    assert.equal(formFromSettings(vnc.settings).viewOnly, "true");
  }
  const blank = settingsFromForm({ ...base, host: "h" }, "rdp");
  assert.ok(blank.ok && blank.settings.desktop === undefined);
  const ssh = settingsFromForm({ ...base, host: "h", domain: "CORP" }, "ssh");
  assert.ok(ssh.ok && ssh.settings.desktop === undefined, "ssh hosts carry no desktop block");
});

test("iLO consoles: a host and login, no desktop size, domain, drives or shell fields", () => {
  const f = { ...formFromSettings({}), host: "ilo-web1", user: "admin", credential: "ilo", jump: "bastion", domain: "CORP", resize: "fixed" as const, startup: "ls", font: "Hack" };
  const r = settingsFromForm(f, "ilo");
  assert.ok(r.ok);
  if (!r.ok) return;
  assert.deepEqual([r.settings.host, r.settings.user, r.settings.credential, r.settings.jump_host], ["ilo-web1", "admin", "ilo", "bastion"]);
  assert.equal(r.settings.desktop, undefined);
  assert.equal(r.settings.startup, undefined);
  assert.equal(r.settings.font, undefined);
  assert.equal(defaultPort("ilo"), 443);

  const keys = { steady_keys: false, key_hold_ms: 0, key_delay_ms: 40, key_layout: "uk" as const };
  const g = { ...formFromSettings({ desktop: keys }), host: "x" };
  for (const kind of ["ilo", "folder"] as const) {
    const k = settingsFromForm(g, kind);
    assert.ok(k.ok);
    for (const [name, v] of Object.entries(keys)) assert.equal((k.settings.desktop as Record<string, unknown>)[name], v, `${kind} ${name}`);
  }
  const rdp = settingsFromForm(g, "rdp");
  assert.ok(rdp.ok && rdp.settings.desktop === undefined, "not on RDP");
  for (const bad of [{ keyHold: "101" }, { keyDelay: "-1" }, { keyDelay: "fast" }]) assert.equal(settingsFromForm({ ...g, ...bad }, "ilo").ok, false);
});

test("RDP shared folders: inherit, set, none, checked", () => {
  const inh = formFromSettings(STORED_EMPTY);
  assert.equal(inh.drives, null);
  const r0 = settingsFromForm(inh, "rdp");
  assert.ok(r0.ok && r0.settings.desktop === undefined);

  const f = formFromSettings({ desktop: { drives: [{ name: "Docs", path: "/home/me/docs" }] } } as Settings);
  assert.deepEqual(f.drives, [{ name: "Docs", path: "/home/me/docs", read_only: false }]);
  f.drives!.push({ name: " Builds ", path: "/srv/builds", read_only: true }, { name: "", path: "", read_only: false });
  const r = settingsFromForm(f, "rdp");
  assert.ok(r.ok);
  assert.deepEqual(r.settings.desktop?.drives, [{ name: "Docs", path: "/home/me/docs" }, { name: "Builds", path: "/srv/builds", read_only: true }]);

  // An empty list overrides a folder's shares; VNC never carries them.
  const none = formFromSettings(STORED_EMPTY); none.drives = [];
  const rn = settingsFromForm(none, "rdp");
  assert.ok(rn.ok); assert.deepEqual(rn.settings.desktop?.drives, []);
  const rv = settingsFromForm(f, "vnc");
  assert.ok(rv.ok); assert.equal(rv.settings.desktop?.drives, undefined);

  for (const bad of [[{ name: "a:b", path: "/x" }], [{ name: "x", path: "" }], [{ name: "", path: "/x" }], [{ name: "D", path: "/a" }, { name: "d", path: "/b" }]]) {
    const b = formFromSettings(STORED_EMPTY); b.drives = bad.map((d) => ({ ...d, read_only: false }));
    assert.equal(settingsFromForm(b, "rdp").ok, false, JSON.stringify(bad));
  }
});

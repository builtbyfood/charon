// Changing the type of a connection in the editor: what goes along to the new type,
// what is put back when the user switches back, and what stands in the way. Pure.
import { defaultPort, isDesktopKind, type Kind } from "./kinds.ts";
import { settingsFromForm, type NodeForm } from "./nodeform.ts";
import type { DesktopSettings, Node, Settings } from "./api";

/** The types a user can make by hand, as the Type list shows them. */
export const TYPES: { kind: Exclude<Kind, "folder">; label: string }[] = [
  { kind: "ssh", label: "SSH host" },
  { kind: "local", label: "Local terminal" },
  { kind: "serial", label: "Serial console" },
  { kind: "rdp", label: "RDP desktop (Windows)" },
  { kind: "vnc", label: "VNC desktop" },
  { kind: "ilo", label: "iLO console (HPE)" },
];
const NAMES: Record<Kind, string> = {
  folder: "a folder", ssh: "an SSH host", local: "a local terminal", serial: "a serial console",
  rdp: "an RDP desktop", vnc: "a VNC desktop", ilo: "an iLO console",
};
/** "an RDP desktop" */
export const aType = (k: Kind): string => NAMES[k];

/** Reached over the network: has a host, a port and a jump host. */
const hasPort = (k: Kind) => k === "ssh" || isDesktopKind(k);

/** The port field after a type change. "" = the field is empty (the folder's port, else
 *  the default). A port the user chose stays. */
export function portFor(port: string, from: Kind, to: Kind, folderPort?: number | null): string {
  if (from === to || !hasPort(to)) return port;
  const p = port.trim();
  if (p && p !== String(defaultPort(from))) return port;
  return folderPort && folderPort !== defaultPort(to) ? String(defaultPort(to)) : "";
}

/** Does a credential of this kind work for the type? Only SSH takes keys. Unknown = yes. */
export const credentialFits = (secret: string | undefined, to: Kind): boolean => secret !== "key" || to === "ssh" || to === "serial";

const RANK: Record<string, number> = { read: 0, "exec-approve": 1, trusted: 2 };
/** The connection's own agent tier after a type change: back to the default, except that
 *  "read" and any tier narrower than the default stay, so a change never gives agents more. */
export function tierFor(own: string, theDefault: string): string {
  return own === "read" || (own && (RANK[own] ?? 0) < (RANK[theDefault] ?? 2)) ? own : "";
}

/** What the user last put in a field, for which type, and what the switch made of it. */
interface Kept<T> { kind: Kind; value: T; made: T }
export interface Memory { port?: Kept<string>; credential?: Kept<string>; mcp?: Kept<string>; mcpSudo?: Kept<boolean> }
export interface SwitchContext {
  folderPort?: number | null;
  /** The kind of a stored credential, if it is in the vault. */
  secretKind: (name: string) => string | undefined;
  /** The tier a connection of this type has when it sets none. */
  defaultTier: (k: Kind) => string;
}

/** Switch the form from one type to another, in place. A field the user left as the last
 *  switch made it is worked out again from what they had typed, so switching back restores
 *  it. All other fields stay in the form; `settingsFromForm` takes those the type uses. */
export function switchType(f: NodeForm, from: Kind, to: Kind, memory: Memory, cx: SwitchContext): Memory {
  if (from === to) return memory;
  function carry<T>(kept: Kept<T> | undefined, now: T, rule: (v: T, k: Kind) => T): Kept<T> {
    const src = kept && kept.made === now ? kept : { kind: from, value: now };
    return { kind: src.kind, value: src.value, made: src.kind === to ? src.value : rule(src.value, src.kind) };
  }
  const m = {
    port: carry(memory.port, f.port, (v, k) => portFor(v, k, to, cx.folderPort)),
    credential: carry(memory.credential, f.credential, (v) => (credentialFits(cx.secretKind(v), to) ? v : "")),
    mcp: carry(memory.mcp, f.mcp, (v) => tierFor(v, cx.defaultTier(to))),
    mcpSudo: carry(memory.mcpSudo, f.mcpSudo, () => false),
  };
  f.port = m.port.made; f.credential = m.credential.made; f.mcp = m.mcp.made; f.mcpSudo = m.mcpSudo.made;
  return m;
}

const LABELS: Partial<Record<keyof Settings, string>> = {
  host: "host", user: "user", port: "port", credential: "credential", jump_host: "jump host",
  startup: "startup commands", shell_integration: "shell integration", shell: "program", cwd: "start directory",
  remote_shell: "shell", serial: "serial port and line settings", font: "terminal font", font_size: "terminal font size",
  forwards: "port forwards", forwards_off: "the folder's port forwards switched off here",
};
const DESKTOP_LABELS: Partial<Record<keyof DesktopSettings, string>> = {
  domain: "domain", resize: "desktop size", width: "desktop size", height: "desktop size", view_only: "view only", drives: "shared folders",
  steady_keys: "steady keys", key_hold_ms: "key hold", key_delay_ms: "Send text delay", key_layout: "Send text layout",
};
const isSet = (v: unknown) => v !== undefined && v !== null && !(Array.isArray(v) && !v.length);

/** The settings that saving as `to` drops, in words; only ones that are set. The credential
 *  that doesn't fit and the tier are told on their own (`switchNotes`). */
export function dropped(node: Node, f: NodeForm, to: Kind): string[] {
  if (node.kind === to) return [];
  // As the form has it now, also what was typed since; else as saved.
  const r = settingsFromForm(f, node.kind);
  const was = r.ok ? r.settings : node.settings;
  const s = settingsFromForm({ ...f, serialPort: f.serialPort.trim() || "x" }, to);
  const next: Settings = s.ok ? s.settings : {};
  const out: string[] = [];
  const add = (l: string | undefined) => { if (l && !out.includes(l)) out.push(l); };
  for (const k of Object.keys(LABELS) as (keyof Settings)[]) {
    if (!isSet(was[k]) || isSet(next[k])) continue;
    if (k === "port" && (hasPort(to) || was.port === defaultPort(node.kind))) continue;
    if (!s.ok && usedBy(k, to)) continue; // something else in the form is still wrong
    add(LABELS[k]);
  }
  for (const k of Object.keys(DESKTOP_LABELS) as (keyof DesktopSettings)[]) {
    const v = was.desktop?.[k], n = next.desktop?.[k];
    // "off" and "no shared folders" are choices here: they override the folder's.
    if (v === undefined || v === null || (n !== undefined && n !== null)) continue;
    if (!s.ok && isDesktopKind(to)) continue;
    add(DESKTOP_LABELS[k]);
  }
  return out;
}
function usedBy(k: keyof Settings, to: Kind): boolean {
  switch (k) {
    case "host": case "user": case "port": case "jump_host": return hasPort(to);
    case "credential": return to !== "serial";
    case "forwards": case "forwards_off": case "remote_shell": return to === "ssh";
    case "shell": case "cwd": return to === "local";
    case "serial": return to === "serial";
    default: return !isDesktopKind(to);
  }
}

/** What the form says about the change under the type, one line each. What Save drops
 *  (`dropped`) stands beside Save. */
export function switchNotes(node: Node, isNew: boolean, f: NodeForm, to: Kind, m: Memory, cx: SwitchContext): string[] {
  const out: string[] = [];
  if (m.port && hasPort(to) && f.port.trim() && f.port === m.port.made && m.port.kind !== to && f.port.trim() !== String(defaultPort(to))) {
    out.push(`Port ${f.port.trim()} is kept from the other type. The default for ${aType(to)} is ${defaultPort(to)}: check that it is right.`);
  }
  if (m.credential?.value && !m.credential.made && !f.credential) {
    out.push(`Credential "${m.credential.value}" is an SSH key, which ${aType(to)} can't use. It is taken out here and stays in the vault. ` +
      (to === "local" ? "It was for sudo: pick a password if you need one." : "A login is needed: pick a password, or type it when you connect."));
  }
  const tier = m.mcp && m.mcp.kind !== to && m.mcp.made !== m.mcp.value && f.mcp === m.mcp.made;
  const sudo = m.mcpSudo && m.mcpSudo.kind !== to && m.mcpSudo.value && !f.mcpSudo;
  if (tier) out.push(`The MCP tier was ${m.mcp!.value} for the other type. It is back to the default (${cx.defaultTier(to)}).`);
  if (sudo) out.push("The MCP sudo password is off again.");
  if (!isNew && node.kind !== to) {
    out.push(`A tab that is open stays ${aType(node.kind)} until you press Reconnect in it or open the connection again.`);
  }
  return out;
}

/** The connections and folders that go through `node` as their jump host. They name it by
 *  its name or host, and the first SSH host that fits is taken (`resolve_jumps`). */
export function jumpUsers(nodes: Node[], node: Node): Node[] {
  return nodes.filter((n) => {
    const j = n.settings.jump_host?.trim();
    if (!j || n.id === node.id || n.kind === "local" || n.kind === "serial") return false;
    return nodes.find((x) => x.kind === "ssh" && (x.name === j || x.settings.host === j))?.id === node.id;
  });
}
/** Why the connection can't become `to`, or null. */
export function jumpBlock(nodes: Node[], node: Node, to: Kind): string | null {
  if (node.kind !== "ssh" || to === "ssh") return null;
  const users = jumpUsers(nodes, node);
  if (!users.length) return null;
  const names = users.map((n) => (n.kind === "folder" ? `folder ${n.name}` : n.name)).join(", ");
  return `Not saved: this connection is the jump host of ${names}, and ${aType(to)} can't be one. Change the jump host there first.`;
}

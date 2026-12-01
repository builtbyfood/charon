// Port forwards in the UI (Round 6): the node editor's rows, folder
// inheritance (mirror of forwards::merge; the backend is authoritative), labels.
import type { Forward, ForwardKind, Node, Settings } from "./api";

/** One editable row in the node editor; numbers as strings ("" = unset). */
export interface FwdRow {
  id: string; kind: ForwardKind; bind: string; port: string; host: string; hostPort: string; auto: boolean;
}

export const newId = () => crypto.randomUUID().slice(0, 8);

export const emptyRow = (): FwdRow => ({ id: newId(), kind: "local", bind: "127.0.0.1", port: "", host: "", hostPort: "", auto: true });

export function rowFrom(f: Forward): FwdRow {
  return {
    id: f.id, kind: f.kind, bind: f.bind ?? "127.0.0.1", port: f.port ? String(f.port) : "",
    host: f.host ?? "", hostPort: f.host_port ? String(f.host_port) : "", auto: f.auto === true,
  };
}

/** Every interface: shown with a warning. */
export function isAnyBind(bind: string): boolean {
  return ["", "*", "0.0.0.0", "::", "[::]"].includes(bind.trim());
}
export function isLoopback(bind: string): boolean {
  const b = bind.trim().replace(/^\[|\]$/g, "");
  return b === "localhost" || b === "::1" || /^127\./.test(b);
}

function portOf(s: string, what: string): number | string {
  const t = s.trim();
  const n = Number(t);
  if (!t || !Number.isInteger(n) || n < 1 || n > 65535) return `${what} must be 1–65535${t ? ` (got "${t}")` : ""}`;
  return n;
}

/** Rows → forwards for the backend, or the first thing wrong. Empty rows are dropped. */
export function forwardsFromRows(rows: FwdRow[]): Forward[] | string {
  const out: Forward[] = [];
  for (const r of rows) {
    if (!r.port.trim() && !r.host.trim() && !r.hostPort.trim()) continue;
    const port = portOf(r.port, "the listen port");
    if (typeof port === "string") return port;
    const bind = r.bind.trim() || "127.0.0.1";
    if (/\s/.test(bind) || /\s/.test(r.host.trim())) return "no spaces in an address";
    if (r.kind === "dynamic") {
      out.push({ id: r.id, kind: r.kind, bind, port, host: "", host_port: 0, auto: r.auto });
      continue;
    }
    if (!r.host.trim()) return `forward ${port}: a target host is needed`;
    const hp = portOf(r.hostPort, "the target port");
    if (typeof hp === "string") return `forward ${port}: ${hp}`;
    out.push({ id: r.id, kind: r.kind, bind, port, host: r.host.trim(), host_port: hp, auto: r.auto });
  }
  const seen = new Set<string>();
  for (const f of out) {
    const k = `${f.kind === "remote" ? "r" : "l"}:${f.bind}:${f.port}`;
    if (seen.has(k)) return `two forwards listen on ${f.bind}:${f.port}`;
    seen.add(k);
  }
  return out;
}

const at = (h: string, p: number) => `${h.includes(":") && !h.startsWith("[") ? `[${h}]` : h || "*"}:${p}`;

/** Same text as forwards::label. */
export function label(f: Forward): string {
  if (f.kind === "dynamic") return `${at(f.bind, f.port)} (SOCKS5)`;
  if (f.kind === "remote") return `server ${at(f.bind, f.port)} → ${at(f.host, f.host_port)}`;
  return `${at(f.bind, f.port)} → ${at(f.host, f.host_port)}`;
}

/** -L / -R / -D, for the table and chip. */
export const flag = (k: ForwardKind) => (k === "local" ? "-L" : k === "remote" ? "-R" : "-D");

/** Folder inheritance by id (a child's forward replaces the folder's with the same id). */
export function mergeForwards(base?: Forward[] | null, over?: Forward[] | null): Forward[] | undefined {
  if (!base?.length) return over ?? base ?? undefined;
  if (!over?.length) return base;
  const out = base.map((f) => over.find((o) => o.id === f.id) ?? f);
  for (const o of over) if (!base.some((f) => f.id === o.id)) out.push(o);
  return out;
}

/** The forwards a node gets from its folders (before its own `forwards_off`). */
export function inheritedForwards(nodes: Node[], parentId: string | null): { forwards: Forward[]; off: string[] } {
  const chain: Node[] = [];
  let cur = parentId ? nodes.find((n) => n.id === parentId) : undefined;
  while (cur) {
    chain.push(cur);
    const pid = cur.parent_id;
    cur = pid ? nodes.find((n) => n.id === pid) : undefined;
  }
  let forwards: Forward[] = [];
  const off: string[] = [];
  for (const n of chain.reverse()) {
    forwards = mergeForwards(forwards, n.settings.forwards) ?? [];
    for (const id of n.settings.forwards_off ?? []) if (!off.includes(id)) off.push(id);
  }
  return { forwards, off };
}

/** Sidebar badge: "own" = the node sets forwards, "inherited" = only from folders. */
export function forwardBadge(nodes: Node[], n: Node): "own" | "inherited" | null {
  if (n.settings.forwards?.length) return "own";
  if (n.kind !== "ssh" && n.kind !== "folder") return null;
  const inh = inheritedForwards(nodes, n.parent_id);
  const off = new Set([...inh.off, ...(n.settings.forwards_off ?? [])]);
  return inh.forwards.some((f) => !off.has(f.id)) ? "inherited" : null;
}

/** `forwards` and `forwards_off` for a saved node. */
export function forwardSettings(rows: FwdRow[], off: string[]): Pick<Settings, "forwards" | "forwards_off"> | string {
  const f = forwardsFromRows(rows);
  if (typeof f === "string") return f;
  return { ...(f.length ? { forwards: f } : {}), ...(off.length ? { forwards_off: off } : {}) };
}

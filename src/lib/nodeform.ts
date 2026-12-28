// NodeEditor's form model ⇄ Settings. Pure so it can be unit-tested: every
// field the store returns as null must come back as "inherit" ("" in the form)
// and go out as undefined, never as a stringified "null" or a flipped boolean.
import { isDesktopKind } from "./kinds.ts";
import type { DesktopSettings, DriveShare, KeyLayout, Kind, ResizeMode, Settings, SerialSettings } from "./api";
import { forwardSettings, rowFrom, type FwdRow } from "./forwards.ts";

/** Strings for text inputs and selects; "" = inherit / unset. */
export interface NodeForm {
  host: string; port: string; user: string; credential: string; jump: string;
  color: string; tags: string; startup: string;
  shellInt: "" | "true" | "false"; mcp: string; mcpSudo: boolean;
  shell: string; cwd: string; remoteShell: string;
  serialPort: string; baud: string; dataBits: string; parity: string; stopBits: string;
  /** Terminal font for this connection; "" / undefined = inherit (folder, then profile). */
  font: string; fontSize: number | undefined;
  /** RDP/VNC: "" = inherit. */
  domain: string; resize: "" | ResizeMode; width: string; height: string; viewOnly: "" | "true" | "false";
  /** iLO: "" = inherit. */
  steady: "" | "true" | "false"; keyHold: string; keyDelay: string; keyLayout: "" | KeyLayout;
  /** RDP shared folders; null = inherit, [] = none here. */
  drives: DriveShare[] | null;
  /** SSH / folder: this node's own port forwards, and inherited ones switched off. */
  forwards: FwdRow[];
  forwardsOff: string[];
}

export function formFromSettings(s: Settings): NodeForm {
  return {
    host: s.host ?? "",
    port: s.port ? String(s.port) : "",
    user: s.user ?? "",
    credential: s.credential ?? "",
    jump: s.jump_host ?? "",
    color: s.color ?? "",
    tags: (s.tags ?? []).join(", "),
    startup: (s.startup ?? []).join("\n"),
    // == null: the store serialises unset as null, not undefined.
    shellInt: s.shell_integration == null ? "" : s.shell_integration ? "true" : "false",
    mcp: s.mcp_tier ?? "",
    mcpSudo: s.mcp_sudo === true,
    shell: s.shell ?? "",
    cwd: s.cwd ?? "",
    remoteShell: s.remote_shell ?? "",
    serialPort: s.serial?.port ?? "",
    baud: String(s.serial?.baud ?? 9600),
    dataBits: String(s.serial?.data_bits ?? 8),
    parity: s.serial?.parity ?? "none",
    stopBits: String(s.serial?.stop_bits ?? 1),
    font: s.font ?? "",
    fontSize: s.font_size ?? undefined,
    domain: s.desktop?.domain ?? "",
    resize: s.desktop?.resize ?? "",
    width: s.desktop?.width ? String(s.desktop.width) : "",
    height: s.desktop?.height ? String(s.desktop.height) : "",
    viewOnly: s.desktop?.view_only == null ? "" : s.desktop.view_only ? "true" : "false",
    steady: s.desktop?.steady_keys == null ? "" : s.desktop.steady_keys ? "true" : "false",
    keyHold: s.desktop?.key_hold_ms == null ? "" : String(s.desktop.key_hold_ms),
    keyDelay: s.desktop?.key_delay_ms == null ? "" : String(s.desktop.key_delay_ms),
    keyLayout: s.desktop?.key_layout ?? "",
    drives: s.desktop?.drives == null ? null : s.desktop.drives.map((d) => ({ name: d.name, path: d.path, read_only: d.read_only === true })),
    forwards: (s.forwards ?? []).map(rowFrom),
    forwardsOff: [...(s.forwards_off ?? [])],
  };
}

/** Shared folders as the backend wants them, or what is wrong. */
export function checkDrives(list: DriveShare[]): DriveShare[] | string {
  const out: DriveShare[] = [];
  const seen = new Set<string>();
  for (const d of list) {
    const name = d.name.trim(), path = d.path.trim();
    if (!name && !path) continue; // an empty row
    if (!path) return `shared folder "${name}" needs a folder`;
    if (!name) return `the shared folder ${path} needs a name`;
    if (name.length > 32 || /[<>:"/\\|?*]/.test(name)) return `drive name "${name}": up to 32 characters, none of < > : " / \\ | ? *`;
    if (seen.has(name.toLowerCase())) return `two shared folders are both called "${name}"`;
    seen.add(name.toLowerCase());
    out.push({ name, path, ...(d.read_only ? { read_only: true } : {}) });
  }
  if (out.length > 8) return "at most 8 shared folders";
  return out;
}

export type FormResult = { ok: true; settings: Settings } | { ok: false; error: string };

/** Validate and convert; fields the node kind does not use are dropped. */
export function settingsFromForm(f: NodeForm, kind: Kind): FormResult {
  const isFolder = kind === "folder", isLocal = kind === "local", isSerial = kind === "serial";
  const isDesktop = isDesktopKind(kind);
  const isSsh = !isFolder && !isLocal && !isSerial && !isDesktop;
  const isTerminal = !isDesktop;

  let serial: SerialSettings | undefined;
  if (isSerial) {
    if (!f.serialPort.trim()) return { ok: false, error: "serial port is required" };
    const b = Number(f.baud);
    if (!Number.isInteger(b) || b <= 0) return { ok: false, error: "baud must be a positive integer" };
    serial = {
      port: f.serialPort.trim(), baud: b,
      data_bits: Number(f.dataBits) as SerialSettings["data_bits"],
      parity: f.parity as SerialSettings["parity"],
      stop_bits: Number(f.stopBits) as SerialSettings["stop_bits"],
    };
  }
  const p = f.port.trim() === "" ? undefined : Number(f.port);
  if (p !== undefined && !isLocal && !isSerial && (!Number.isInteger(p) || p < 1 || p > 65535)) return { ok: false, error: "port must be 1–65535" };
  const tagList = f.tags.split(",").map((t) => t.trim()).filter(Boolean);
  let desktop: DesktopSettings | undefined;
  if (kind === "ilo" || isFolder) {
    // A folder keeps what it has; the editor shows these on iLO connections only.
    const ms = (v: string, what: string, max: number): number | undefined | string => {
      if (!v.trim()) return undefined;
      const n = Number(v);
      return Number.isInteger(n) && n >= 0 && n <= max ? n : `${what} must be 0–${max} ms`;
    };
    const hold = ms(f.keyHold, "key hold", 100), delay = ms(f.keyDelay, "key delay", 1000);
    if (typeof hold === "string") return { ok: false, error: hold };
    if (typeof delay === "string") return { ok: false, error: delay };
    const d: DesktopSettings = { steady_keys: f.steady === "" ? undefined : f.steady === "true", key_hold_ms: hold, key_delay_ms: delay, key_layout: f.keyLayout || undefined };
    if (Object.values(d).some((v) => v !== undefined)) desktop = d;
  }
  // An iLO console has none of these: its picture is what the server shows.
  if ((isDesktop && kind !== "ilo") || isFolder) {
    const dim = (v: string, what: string): number | undefined | string => {
      if (!v.trim()) return undefined;
      const n = Number(v);
      return Number.isInteger(n) && n >= 200 && n <= 8192 ? n : `${what} must be 200–8192`;
    };
    const w = dim(f.width, "width"), h = dim(f.height, "height");
    if (typeof w === "string") return { ok: false, error: w };
    if (typeof h === "string") return { ok: false, error: h };
    if (isDesktop && f.resize === "fixed" && (w === undefined || h === undefined)) return { ok: false, error: "a fixed size needs width and height" };
    let drives: DriveShare[] | undefined;
    if (kind !== "vnc" && f.drives !== null) {
      const c = checkDrives(f.drives);
      if (typeof c === "string") return { ok: false, error: c };
      drives = c;
    }
    const d: DesktopSettings = {
      domain: kind !== "vnc" ? f.domain.trim() || undefined : undefined,
      resize: f.resize || undefined,
      width: w, height: h,
      view_only: kind !== "rdp" && f.viewOnly !== "" ? f.viewOnly === "true" : undefined,
      drives,
    };
    if (Object.values(d).some((v) => v !== undefined)) desktop = { ...desktop, ...d };
  }
  const startupList = f.startup.split("\n").map((l) => l.trimEnd()).filter(Boolean);
  let fwd: Pick<Settings, "forwards" | "forwards_off"> = {};
  if (isSsh || isFolder) {
    const r = forwardSettings(f.forwards ?? [], f.forwardsOff ?? []);
    if (typeof r === "string") return { ok: false, error: r };
    fwd = r;
  }

  const settings: Settings = {
    host: isSsh || isDesktop ? f.host.trim() || undefined : undefined,
    shell: isLocal ? f.shell.trim() || undefined : undefined,
    cwd: isLocal ? f.cwd.trim() || undefined : undefined,
    remote_shell: isSsh || isFolder ? f.remoteShell.trim() || undefined : undefined,
    serial,
    port: isLocal || isSerial ? undefined : p,
    user: isLocal || isSerial ? undefined : f.user.trim() || undefined,
    credential: isSerial ? undefined : f.credential || undefined,
    jump_host: isLocal || isSerial ? undefined : f.jump.trim() || undefined,
    color: f.color || undefined,
    tags: tagList.length ? tagList : undefined,
    startup: isTerminal && startupList.length ? startupList : undefined,
    shell_integration: !isTerminal || f.shellInt === "" ? undefined : f.shellInt === "true",
    mcp_tier: (f.mcp || undefined) as Settings["mcp_tier"],
    // Only meaningful at the trusted tier; store true, else inherit/unset.
    mcp_sudo: f.mcpSudo ? true : undefined,
    font: isTerminal ? f.font.trim() || undefined : undefined,
    font_size: isTerminal && f.fontSize && f.fontSize >= 6 && f.fontSize <= 40 ? Math.round(f.fontSize) : undefined,
    desktop,
    ...fwd,
  };
  return { ok: true, settings };
}

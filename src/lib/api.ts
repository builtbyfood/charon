// Typed wrappers around Tauri commands so the rest of the UI never spells command names.
import type { StepEvent } from "./consolesteps";
import { invoke, Channel } from "@tauri-apps/api/core";
import { listen, emit, emitTo, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { OrderedWriter } from "./writeq";
import type { McpCallEvent } from "./mcpactivity";
import { b64utf8, type LocalEntry } from "./rdpfiles";

import type { Kind } from "./kinds";
export { isDesktopKind, type Kind } from "./kinds";

export interface Settings {
  host?: string; port?: number; user?: string; credential?: string;
  jump_host?: string; color?: string; tags?: string[]; startup?: string[];
  shell_integration?: boolean; mcp_tier?: "read" | "exec-approve" | "trusted";
  /** Trusted tier: allow MCP run_command to auto-answer the login user's sudo prompt. */
  mcp_sudo?: boolean;
  /** Local sessions only. */
  shell?: string; cwd?: string;
  /** SSH: shell to start instead of the login shell ("zsh", "/usr/bin/fish", "pwsh"). */
  remote_shell?: string;
  /** Serial sessions only. */
  serial?: SerialSettings;
  /** Terminal font for this connection (inherits through folders; unset = the profile's). */
  font?: string; font_size?: number;
  /** RDP/VNC/iLO nodes (inherits per field). */
  desktop?: DesktopSettings;
  /** SSH port forwards (Round 6); merged with the folder's by id. */
  forwards?: Forward[];
  /** Ids of inherited forwards switched off here. */
  forwards_off?: string[];
}

/** A port forward: -L local, -R remote, -D dynamic (SOCKS5). */
export type ForwardKind = "local" | "remote" | "dynamic";
export interface Forward {
  id: string; kind: ForwardKind;
  /** Listen address (this machine for local/dynamic, the server for remote); 127.0.0.1 by default. */
  bind: string; port: number;
  /** Where connections go (not dynamic). */
  host: string; host_port: number;
  /** Starts with the session, and again after a reconnect. */
  auto: boolean;
}
/** A running session's forward (the tab's ⇄ popover). */
export interface ForwardStatus extends Forward {
  adhoc: boolean;
  state: "stopped" | "starting" | "up" | "error";
  error: string | null; note: string | null; last_error: string | null;
  connections: number; bytes_in: number; bytes_out: number;
  bound_port: number | null; label: string; url: string | null; exposes: boolean;
}
export const forwardsList = (session: string) => invoke<ForwardStatus[]>("forwards_list", { session });
export const forwardStart = (session: string, id: string) => invoke<ForwardStatus>("forward_start", { session, id });
export const forwardStop = (session: string, id: string) => invoke<ForwardStatus>("forward_stop", { session, id });
export const forwardAddAdhoc = (session: string, forward: Forward) => invoke<ForwardStatus>("forward_add_adhoc", { session, forward });
export const forwardRemove = (session: string, id: string) => invoke<void>("forward_remove", { session, id });
/** `8443:morpheus:443` (local/remote) or `1080` (dynamic), as ssh takes it. */
export const forwardParse = (kind: ForwardKind, spec: string) => invoke<Forward>("forward_parse", { kind, spec });
/** Quick-connect `user@host -L … -R … -D …`. */
export const forwardsParseQuick = (line: string) => invoke<{ target: string; forwards: Forward[] }>("forwards_parse_quick", { line });

/** "dynamic" = the desktop follows the pane, "fit" = scaled to the pane, "fixed" = width×height, scrolls. */
export type ResizeMode = "dynamic" | "fit" | "fixed";
/** RDP: a local folder the remote sees as a drive ("<name> on <this computer>"). */
export interface DriveShare { name: string; path: string; read_only?: boolean }
export interface DesktopSettings {
  domain?: string; resize?: ResizeMode; width?: number; height?: number; view_only?: boolean;
  /** RDP shared folders; a whole list, inherited as one (an empty list = none). */
  drives?: DriveShare[];
  /** iLO: send typed keys as short taps, so a late key-up can't repeat them (unset = on). */
  steady_keys?: boolean;
  /** iLO: how long a tap holds its key, ms (unset = 10). */
  key_hold_ms?: number;
  /** iLO, Send text: the pause after each key, ms (unset = 15), and the server's keyboard layout (unset = us). */
  key_delay_ms?: number;
  key_layout?: KeyLayout;
}
export type KeyLayout = "us" | "uk";

export interface SerialSettings {
  port?: string; baud?: number; data_bits?: 5 | 6 | 7 | 8; parity?: "none" | "odd" | "even"; stop_bits?: 1 | 2;
}
export interface PortInfo { name: string; description: string }
export const serialListPorts = () => invoke<PortInfo[]>("serial_list_ports");
export interface OpenSerial { id?: string; node_id?: string; serial?: SerialSettings; cols: number; rows: number }
export const openSerial = (req: OpenSerial) => invoke<SessionInfo>("session_open_serial", { req });

export interface Node {
  id: string; parent_id: string | null; kind: Kind; name: string; sort: number; settings: Settings;
}

export interface SessionInfo { id: string; title: string; kind: string; shell_integration: boolean; shell: string | null; cwd: string | null; remote_shell?: string | null }
export const sessionSetShell = (id: string, shell: string | null) => invoke<void>("session_set_shell", { id, shell });
export const sessionSetCwd = (id: string, cwd: string | null) => invoke<void>("session_set_cwd", { id, cwd });
export interface AppInfo { version: string; portable: boolean; data_dir: string; os: "windows" | "macos" | "linux" | string; user: string; debug_ticker?: boolean }

export const appInfo = () => invoke<AppInfo>("app_info");

// Profile (data/profiles/default.toml). Unknown sections/keys are carried in
// the object as-is and written back unchanged.
export interface Profile {
  name: string;
  appearance: { font: string; font_size: number; theme: string; scrollback: number; renderer: "webgl" | "canvas" | "dom" | string; [k: string]: unknown };
  terminal: { timestamps?: boolean; trace_output?: boolean; copy_on_select: boolean; ctrl_c_copies_when_selected: boolean; middle_click_paste: boolean; right_click?: "moba" | "menu" | string; bracketed_paste: boolean; paste_guard_lines: number; paste_run?: "auto" | "wait" | string; linux_repaint?: LinuxRepaint; [k: string]: unknown };
  files?: { auto_open?: boolean; parallel_transfers?: number; pane_width?: number; hidden_columns?: string[]; column_widths?: Record<string, number>; [k: string]: unknown };
  sudo?: { auto_send?: boolean; [k: string]: unknown };
  broadcast?: { idle_off_minutes?: number; confirm?: boolean; confirm_prefixes?: string[]; [k: string]: unknown };
  local?: { credential?: string; mcp_tier?: "read" | "exec-approve" | "trusted" | string; [k: string]: unknown };
  clipboard: { strip_zero_width: boolean; nbsp_to_space: boolean; smart_quotes_to_ascii: boolean; trim_trailing_whitespace: boolean; crlf_to_lf: boolean; [k: string]: unknown };
  commands: { mark_gutter: boolean; tint_failed_commands: boolean; jump_keys: string[]; [k: string]: unknown };
  ssh: { keepalive_seconds: number; [k: string]: unknown };
  /** `enabled`, `port`, `new_token_at_start`: only the MCP commands change them (save_profile keeps them). */
  mcp: { enabled: boolean; port: number; default_tier: "read" | "exec-approve" | "trusted" | string; overlay?: boolean; [k: string]: unknown };
  agents?: { enabled?: boolean; claude_path?: string; claimed_input?: "block" | "warn" | "allow" | string; [k: string]: unknown };
  flags?: { enabled?: boolean; [k: string]: unknown };
  ui: { sidebar_width: number; restore_tabs?: boolean; [k: string]: unknown };
  [k: string]: unknown;
}
export const getProfile = () => invoke<Profile>("get_profile");
export const saveProfile = (profile: Profile) => invoke<void>("save_profile", { profile });
/** Tell the other windows the profile changed (they reload it); `from` = this window's label. */
export const announceProfile = (from: string) => emit("profile:saved", from);
export function onProfileSaved(cb: (from: string) => void): Promise<UnlistenFn> {
  return listen<string>("profile:saved", (e) => cb(e.payload));
}
export const listConnections = () => invoke<Node[]>("list_connections");
export const saveConnection = (node: Node) => invoke<void>("save_connection", { node });
export const deleteConnection = (id: string) => invoke<void>("delete_connection", { id });

/** Point a saved connection at a vault credential; `user`, when given, is stored
 *  with it (the name typed at the login prompt, which the credential goes with).
 *  `kind` = the asking tab's type: nothing is saved if the connection has another by now. */
export async function linkCredential(nodeId: string, kind: Kind, credential: string | undefined, user?: string): Promise<void> {
  const n = (await listConnections()).find((x) => x.id === nodeId);
  if (n?.kind !== kind) return;
  await saveConnection({ ...n, settings: { ...n.settings, credential, ...(user ? { user } : {}) } });
}

// Importers. `path` overrides the source's default location.
export type ImportKind = "ssh_config" | "putty" | "mobaxterm" | "rdm";
export interface ImportReport { added: number; skipped: number; updated: number; warnings: string[] }
/** What to do with parsed hosts that match an existing node (same name, or same host+user). */
export type DupPolicy = "skip" | "overwrite" | "copy";
export interface ImportPreview {
  new: string[];
  duplicates: { name: string; host: string; existing: string; reason: string }[];
  warnings: string[];
}
export const importPreview = (kind: ImportKind, path?: string) =>
  invoke<ImportPreview>("import_preview", { kind, path });
export const importConnections = (kind: ImportKind, path: string | undefined, policy: DupPolicy) =>
  invoke<ImportReport>("import_connections", { kind, path, policy });

// Vault: the UI only ever sees names and kinds, never values.
export type SecretKind = "password" | "key";
export interface Secret { kind: SecretKind; value: string; key_passphrase?: string }
export interface SecretMeta { name: string; kind: SecretKind }
export interface VaultStatus { backend: "keyring" | "file"; initialised: boolean; locked: boolean }

export const vaultStatus = () => invoke<VaultStatus>("vault_status");
export const vaultUnlock = (master: string) => invoke<VaultStatus>("vault_unlock", { master });
export const vaultList = () => invoke<SecretMeta[]>("vault_list");
export const vaultSet = (name: string, secret: Secret) => invoke<void>("vault_set", { name, secret });
export const vaultDelete = (name: string) => invoke<void>("vault_delete", { name });
/** Change a stored credential without reading it back: omitted fields keep their
 *  stored value. `to` renames it too (connections follow); resolves to how many changed. */
export interface SecretEdit { kind?: SecretKind; value?: string; key_passphrase?: string; clear_passphrase?: boolean }
/** Installed monospace font families the OS can list (Linux fontconfig); [] elsewhere. */
export const fontFamilies = () => invoke<string[]>("font_families");
export const vaultEdit = (name: string, to: string, edit: SecretEdit) => invoke<number>("vault_edit", { name, to, edit });
/** Rename a credential; connections using it follow. Resolves to how many changed. */
export const vaultRename = (from: string, to: string) => invoke<number>("vault_rename", { from, to });
/** Save the shell a saved connection starts (null = its login shell). */
export const connectionSetRemoteShell = (id: string, shell: string | null) =>
  invoke<void>("connection_set_remote_shell", { id, shell });
/** Shells the host of an SSH session offers (/etc/shells, or `where` on Windows). */
export interface HostShells { os: "unix" | "windows"; shells: string[] }
export const sessionShells = (id: string) => invoke<HostShells>("session_shells", { id });

// Cross-component nudges (sidebar refresh after a terminal saves a credential).
export const CHANGED = { connections: "charon:connections", vault: "charon:vault" } as const;
export const notifyChanged = (what: keyof typeof CHANGED) => window.dispatchEvent(new Event(CHANGED[what]));

export interface OpenSsh {
  /** Chosen by the caller so it can listen for `ssh:hostkey:{id}` before connecting. */
  id?: string;
  node_id?: string; host?: string; port?: number; user?: string;
  password?: string; key_path?: string; credential?: string; cols: number; rows: number;
  /** Start this shell instead of the node's remote_shell / the login shell. */
  remote_shell?: string;
  /** Quick-connect -L/-R/-D forwards, started with the node's auto ones. */
  forwards?: Forward[];
}
/** `session_open_ssh` rejects with this shape; `need_credential` means "ask the user". */
export interface HostKeyChanged {
  host: string; port: number; key_type: string; fingerprint: string;
  file: string; line: number;
  /** true: the stale line is in Charon's own known_hosts and `hostkeyForget` can drop it. */
  own: boolean;
}
/** The RefusalCodes: why an iLO refused (src-tauri/src/bridge/web.rs, ErrorKind). */
export interface OpenError {
  /** type_changed: the saved connection is of another type now than this tab. */
  kind: "need_credential" | "hostkey_changed" | "type_changed" | "error" | RefusalCode;
  message: string; hostkey?: HostKeyChanged; user?: string;
}
export type RefusalCode = "wrong_password" | "no_licence" | "no_privilege" | "console_disabled" | "in_use" | "too_many_sessions" | "page_failed" | "other_format" | "session_ended" | "ended_unclear";
export const hostkeyForget = (host: string, port: number) => invoke<number>("hostkey_forget", { host, port });
/** The OpenSSH command that removes a host from ~/.ssh/known_hosts. */
export const sshKeygenRemove = (host: string, port: number) =>
  port === 22 ? `ssh-keygen -R ${host}` : `ssh-keygen -R "[${host}]:${port}"`;
export const isOpenError = (e: unknown): e is OpenError =>
  typeof e === "object" && e !== null && "kind" in e && "message" in e;
export const openSsh = (req: OpenSsh) => invoke<SessionInfo>("session_open_ssh", { req });

const enc = new TextEncoder();
// Chunked so a large paste can't blow the call stack: `String.fromCharCode(...bytes)`
// spreads every byte as an argument and overflows past ~100k bytes.
const b64 = (bytes: Uint8Array): string => {
  let bin = "";
  const CH = 0x8000; // 32 KiB per fromCharCode call
  for (let i = 0; i < bytes.length; i += CH) bin += String.fromCharCode(...bytes.subarray(i, i + CH));
  return btoa(bin);
};
const unb64 = (s: string) => Uint8Array.from(atob(s), (c) => c.charCodeAt(0));

// One write per session at a time, in order (see writeq.ts): keystrokes and
// broadcast fan-out must reach the shell exactly as typed.
const writer = new OrderedWriter((id, text) => invoke<void>("session_write", { id, dataB64: b64(enc.encode(text)) }));
export const sessionWrite = (id: string, text: string) => writer.send(id, text);
export const sessionResize = (id: string, cols: number, rows: number) =>
  invoke<void>("session_resize", { id, cols, rows });
export const sessionClose = (id: string) => invoke<void>("session_close", { id });
/** The user disconnected a terminal tab that stays open. Also ends a connect under way (`id` = the one given to open*). */
export const sessionDisconnect = (id: string) => invoke<void>("session_disconnect", { id });

export interface OpenLocal { id?: string; node_id?: string; shell?: string; cwd?: string; admin?: boolean; cols: number; rows: number }
export const openLocal = (req: OpenLocal) => invoke<SessionInfo>("session_open_local", { req });

// Host key trust-on-first-use: backend asks, UI answers, connect resumes.
export interface HostKeyPrompt { session: string; host: string; port: number; key_type: string; fingerprint: string; known_hosts: string }
export function onHostKeyPrompt(id: string, cb: (p: HostKeyPrompt) => void): Promise<UnlistenFn> {
  return listen<HostKeyPrompt>(`ssh:hostkey:${id}`, (e) => cb(e.payload));
}
export const sshHostKeyAnswer = (id: string, accept: boolean) =>
  invoke<void>("ssh_hostkey_answer", { id, accept });

// A session's output arrives on its own channel (session.rs `OutMsg`). Attaching
// again (a tab moved windows) takes the stream over; the returned fn mutes this one.
export interface OutData { kind: "data"; seq: number; t: number; b64: string }
type OutMsg = OutData | { kind: "closed"; reason: string };
export async function attachSession(
  id: string,
  on: { data: (bytes: Uint8Array, m: OutData) => void; closed: (reason: string) => void },
): Promise<UnlistenFn> {
  let live = true;
  const channel = new Channel<OutMsg>();
  channel.onmessage = (m) => {
    if (!live) return;
    if (m.kind === "data") on.data(unb64(m.b64), m); else on.closed(m.reason);
  };
  await invoke<void>("session_attach", { id, channel });
  return () => { live = false; };
}
/** Output timing trace: pass true/false to switch it, null to just read it. */
export const traceOutput = (on: boolean | null) => invoke<boolean>("trace_output", { on });
/** Linux repaint workaround (src-tauri/src/repaint.rs). */
export type LinuxRepaint = "off" | "draw" | "resize" | "nudge";
/** The debug ticker changed the page; returns the repaint mode in effect. */
export const repaintPoke = () => invoke<string>("repaint_poke");
export const logFrontend = (level: string, msg: string) => invoke<void>("log_frontend", { level, msg });

// Moving a tab between windows (src-tauri/src/tabmove.rs). The source holds the
// session's output, stashes the serialised tab and hands the token to a new or
// existing window, which takes it, restores the screen and releases the hold.
export const sessionHold = (id: string) => invoke<void>("session_hold", { id });
export const sessionRelease = (id: string) => invoke<void>("session_release", { id });
export const tabStash = (json: string) => invoke<string>("tab_stash", { json });
export const tabTake = (token: string) => invoke<string>("tab_take", { token });
/** Where a dragged tab was let go: another Charon window under the cursor, or none (physical px). */
export interface DropTarget { window: string | null; x: number; y: number }
export const tabDropTarget = (from: string) => invoke<DropTarget>("tab_drop_target", { from });
export const tabWindowOpen = (token: string, x: number, y: number, width: number, height: number) =>
  invoke<string>("tab_window_open", { token, x, y, width, height });
export const tabSend = (label: string, token: string, x: number, y: number) => invoke<void>("tab_send", { label, token, x, y });
export const windowCloseSelf = () => invoke<void>("window_close_self");
// Tabs reopened at the next start (src-tauri/src/opentabs.rs, src/lib/opentabs.ts).
export const tabsSaved = () => invoke<Record<string, unknown>>("tabs_saved");
/** This window's tabs as they are now (a `SavedWindow`). */
export const tabsSave = (tabs: unknown) => invoke<void>("tabs_save", { tabs });
// Clipboard text goes through the backend: GTK on Linux (works on Wayland), the
// clipboard plugin elsewhere — see clipboard.rs.
export const readText = () => invoke<string>("clipboard_read");
export const writeText = (text: string) => invoke<void>("clipboard_write", { text });
/** A tab arrives in this window: `x`,`y` = drop point (physical px), for its place in the tab bar. */
export interface TabAdopt { token: string; x: number; y: number }
export function onTabAdopt(cb: (p: TabAdopt) => void): Promise<UnlistenFn> {
  return getCurrentWebviewWindow().listen<TabAdopt>("tab:adopt", (e) => cb(e.payload));
}
/** A detached window's file pane opens a file: the editor lives in the main window. */
export interface EditorOpenReq { path: string; fs: string | null; origin: string | null; via: FsVia }
export const editorOpenInMain = (r: EditorOpenReq) => emitTo("main", "editor:open", r);
export function onEditorOpenReq(cb: (r: EditorOpenReq) => void): Promise<UnlistenFn> {
  return getCurrentWebviewWindow().listen<EditorOpenReq>("editor:open", (e) => cb(e.payload));
}

// MultiExec across windows. Every window keeps a copy of the broadcast state and
// publishes its changes (newest `rev` wins); the source's input goes out on
// `bc:input` and each window repeats it on its own ticked tabs.
export interface BcState { on: boolean; selected: string[]; source: string | null; rev: number; from: string }
export type BcInput = { from: string; window: string } & ({ kind: "data"; data: string } | { kind: "paste"; text: string } | { kind: "sudo" });
export const bcPublish = (s: BcState) => emit("bc:state", s);
export const onBcState = (cb: (s: BcState) => void) => listen<BcState>("bc:state", (e) => cb(e.payload));
/** A new window asks for the current state; the main window answers with `bc:state`. */
export const bcHello = () => emit("bc:hello", {});
export const onBcHello = (cb: () => void) => listen("bc:hello", () => cb());
export const bcInput = (e: BcInput) => emit("bc:input", e);
/** A tab (in any window) opened or left a full-screen program (alternate screen), for the broadcast warning. */
export interface BcAlt { tab: string; on: boolean }
export const bcAlt = (e: BcAlt) => emit("bc:alt", e);
export const onBcAlt = (cb: (e: BcAlt) => void) => listen<BcAlt>("bc:alt", (e) => cb(e.payload));
/** This window's broadcast role per session (MCP list_sessions shows it). */
export const broadcastRoles = (roles: Record<string, "source" | "target">) => invoke<void>("broadcast_roles", { roles });
export const onBcInput = (cb: (e: BcInput) => void) => listen<BcInput>("bc:input", (e) => cb(e.payload));
/** Bring another Charon window (by label) to the front. */
export async function focusWindow(label: string): Promise<void> {
  const { WebviewWindow } = await import("@tauri-apps/api/webviewWindow");
  const w = await WebviewWindow.getByLabel(label);
  await w?.setFocus();
}

// Files: the SFTP pane and the editor. `session` undefined/null = the local disk;
// a local PTY session also means the local disk, an SSH session its SFTP subsystem.
export type FileKind = "file" | "dir" | "symlink" | "other";
export interface FsEntry {
  name: string; path: string; kind: FileKind; target_kind: FileKind | null;
  size: number; mtime: number; mode: number; user: string | null; group: string | null;
}
export interface FsListing { path: string; parent: string | null; entries: FsEntry[] }
export interface TransferProgress { id: string; done: number; total: number; state: "running" | "done" | "error" | "cancelled"; error: string | null }
/** Which backend serves a session's files: its own (SFTP / local disk) or the interactive shell (after sudo -i). */
export type FsVia = "sftp" | "shell" | "sudo";
type S = string | null | undefined;
export const sftpHome = (session: S, via?: FsVia) => invoke<string>("sftp_home", { session, via });
export const sftpList = (session: S, path: string, via?: FsVia) => invoke<FsListing>("sftp_list", { session, path, via });
export const sftpStat = (session: S, path: string, via?: FsVia) => invoke<FsEntry>("sftp_stat", { session, path, via });
export const sftpMkdir = (session: S, path: string, via?: FsVia) => invoke<void>("sftp_mkdir", { session, path, via });
export const sftpRename = (session: S, from: string, to: string, via?: FsVia) => invoke<void>("sftp_rename", { session, from, to, via });
export const sftpDelete = (session: S, path: string, isDir: boolean, via?: FsVia) => invoke<void>("sftp_delete", { session, path, isDir, via });
export const sftpChmod = (session: S, path: string, mode: number, via?: FsVia) => invoke<void>("sftp_chmod", { session, path, mode, via });
/** Resolves when the transfer ends; progress arrives on `sftp:progress` keyed by `transfer`. */
export const sftpGet = (session: S, transfer: string, remote: string, local: string, via?: FsVia) =>
  invoke<void>("sftp_get", { session, transfer, remote, local, via });
export const sftpPut = (session: S, transfer: string, local: string, remote: string, via?: FsVia) =>
  invoke<void>("sftp_put", { session, transfer, local, remote, via });
export const sftpCancel = (transfer: string) => invoke<boolean>("sftp_cancel", { transfer });
export function onTransferProgress(cb: (p: TransferProgress) => void): Promise<UnlistenFn> {
  return listen<TransferProgress>("sftp:progress", (e) => cb(e.payload));
}

// Recursive / multi-item transfers. What to do when the top-level item already
// exists at the destination.
export type Conflict = "overwrite" | "skip" | "rename";
export interface TreeOpts { follow_symlinks: boolean; preserve_mode: boolean; preserve_mtime: boolean; conflict: Conflict }
export interface PlanFile { rel: string; size: number }
/** One progress event for a tree transfer, tagged with its `transfer` id (event `sftp:tree`). */
export type TreeEvent =
  | { transfer: string; event: "plan"; files: PlanFile[]; bytes_total: number; dest: string }
  | { transfer: string; event: "file"; rel: string; done: number; total: number; state: "running" | "done" | "failed" | "skipped"; error: string | null }
  | { transfer: string; event: "warn"; message: string }
  | { transfer: string; event: "done"; files_done: number; files_total: number; bytes_done: number; bytes_total: number; failed: string[]; cancelled: boolean };
/** Recursively download `remote` (file or dir) into local dir `destDir`. `only` retries just those rels. */
export const sftpGetTree = (session: S, transfer: string, remote: string, destDir: string, opts: TreeOpts, via?: FsVia, only?: string[]) =>
  invoke<void>("sftp_get_tree", { session, transfer, remote, destDir, opts, via, only });
/** Recursively upload local file/dir `local` into remote dir `destDir`. */
export const sftpPutTree = (session: S, transfer: string, local: string, destDir: string, opts: TreeOpts, via?: FsVia, only?: string[]) =>
  invoke<void>("sftp_put_tree", { session, transfer, local, destDir, opts, via, only });
/** Copy `src` (file or dir) into `destDir` on the same filesystem; progress on `sftp:tree`. */
export const sftpCopyTree = (session: S, transfer: string, src: string, destDir: string, opts: TreeOpts, via?: FsVia, only?: string[]) =>
  invoke<void>("sftp_copy_tree", { session, transfer, src, destDir, opts, via, only });
/** `to` null = skipped (conflict "skip") or failed (`error`). */
export interface Moved { from: string; to: string | null; error: string | null }
export const sftpMove = (session: S, paths: string[], destDir: string, conflict: Conflict, via?: FsVia) =>
  invoke<Moved[]>("sftp_move", { session, paths, destDir, conflict, via });
/** Delete a file, symlink or whole folder tree. */
export const sftpDeleteTree = (session: S, path: string, via?: FsVia) => invoke<void>("sftp_delete_tree", { session, path, via });
export function onTreeEvent(cb: (e: TreeEvent) => void): Promise<UnlistenFn> {
  return listen<TreeEvent>("sftp:tree", (e) => cb(e.payload));
}

// Editor: whole-file text with detected encoding/EOL; writes are atomic.
export type Encoding = "utf-8" | "utf-8-bom" | "latin-1";
export type Eol = "lf" | "crlf";
export interface TextFile { text: string; encoding: Encoding; eol: Eol; size: number }
export const fileRead = (session: S, path: string, via?: FsVia) => invoke<TextFile>("file_read", { session, path, via });
export const fileWrite = (session: S, path: string, text: string, encoding: Encoding, eol: Eol, via?: FsVia) =>
  invoke<number>("file_write", { session, path, text, encoding, eol, via });
/** Backend said the session's own file access may not read this (sudo territory). */
export { isPermissionError } from "./sudoedit";

// P6: root files over sudo-sftp (opened as an exec channel running `sudo -S sftp-server`).
export interface SudoOutcome { ok: boolean; probe: string | null; sudo: "ok" | "refused" | "timeout" | "skipped" | "error"; reason: string }
export const sftpSudoOpen = (session: string, password?: string) => invoke<SudoOutcome>("sftp_sudo_open", { session, password });
export const sftpSudoHasPassword = (session: string) => invoke<boolean>("sftp_sudo_has_password", { session });
export const sftpSudoClear = (session: string) => invoke<void>("sftp_sudo_clear", { session });
/** True if the session has a stored password to answer a sudo/su prompt with. */
export const sudoHasPassword = (session: string) => invoke<boolean>("sftp_sudo_has_password", { session });
/** Send the stored password to a sudo/su prompt (backend writes it, never returns it). */
export const sudoSendPassword = (session: string) => invoke<boolean>("sudo_send_password", { session });

// P5: `<cmd> --help` over the session, cached per host in data/help-cache.
export const helpFetch = (session: string, cmd: string) => invoke<string>("help_fetch", { session, cmd });
export const manFetch = (session: string, cmd: string) => invoke<string>("man_fetch", { session, cmd });
export const tldrUpdate = () => invoke<number>("tldr_update");
export const tldrBundle = () => invoke<string>("tldr_bundle");

// MCP server (R2-4).
export interface McpStatus {
  enabled: boolean; running: boolean;
  /** Where the server listens now; `saved_port` is the one in the settings (0 = none chosen yet). */
  port: number | null; saved_port: number;
  /** The saved port is taken, `port` is a temporary one. `charon`: by its program name; `same_data`: on this data folder. */
  busy: { port: number; reserved: boolean; program: string | null; charon: boolean; same_data: boolean } | null;
  token: string;
  token_kept: { kind: "saved" } | { kind: "each-start" } | { kind: "not-saved"; why: string } | null;
  new_token_at_start: boolean;
  /** The chosen port could not be written to the settings: why. */
  port_unsaved: string | null;
  default_tier: string;
}
export const mcpStatus = () => invoke<McpStatus>("mcp_status");
export const mcpSetEnabled = (enabled: boolean) => invoke<McpStatus>("mcp_set_enabled", { enabled });
export const mcpRegenToken = () => invoke<McpStatus>("mcp_regen_token");
/** Null = a new free one. A taken port's replacement comes with a new token. */
export const mcpSetPort = (port: number | null) => invoke<McpStatus>("mcp_set_port", { port });
export const mcpRetryPort = () => invoke<McpStatus>("mcp_retry_port");
export const mcpNewTokenAtStart = (on: boolean) => invoke<McpStatus>("mcp_new_token_at_start", { on });
export const mcpConfig = (kind: "http" | "stdio") => invoke<string>("mcp_config", { kind });
export const mcpAnswer = (reqId: string, value: unknown) => invoke<void>("mcp_answer", { reqId, value });
/** Open an http(s) URL in the default browser (shell plugin, `shell:allow-open`). */
export const openUrl = (url: string) => invoke<void>("plugin:shell|open", { path: url });
/** The MCP tier an agent gets on this session. */
export const mcpSessionTier = (session: string) => invoke<string>("mcp_session_tier", { session });
/** A session an MCP client holds (mcp/claims.rs). `auto`: for the command running now only. */
export interface ClaimView { session: string; client: string; client_id: string; label: string | null; since: number; auto: boolean; own_tab: boolean }
export const mcpClaims = () => invoke<ClaimView[]>("mcp_claims");
/** The user takes a session back (Take over / Release); no session = all. */
export const mcpClaimRelease = (session?: string) => invoke<void>("mcp_claim_release", { session: session ?? null });
export const onMcpClaims = (cb: (c: ClaimView[]) => void) => listen<ClaimView[]>("mcp:claims", (e) => cb(e.payload));
/** acquire_local: open a local tab for an agent and answer with its session. */
export interface McpOpenLocal { req_id: string; shell: string | null; cwd: string | null; title: string }
export const onMcpOpenLocal = (cb: (p: McpOpenLocal) => void) => listen<McpOpenLocal>("mcp:open_local", (e) => cb(e.payload));
/** The terminal tab of an interactive Claude Code session connected (its hooks then claim it). */
export const agentTerminalTab = (agentId: string, session: string) => invoke<void>("agent_terminal_tab", { agentId, session });
/** Live tool-call activity (`mcp:call`), for the per-tab overlay. */
export const onMcpCall = (cb: (e: McpCallEvent) => void) => listen<McpCallEvent>("mcp:call", (e) => cb(e.payload));
/** The MCP server started / stopped. `busy`: on a temporary port, the saved one is taken. */
export const onMcpRunning = (cb: (e: { running: boolean; port: number | null; busy: boolean }) => void) =>
  listen<{ running: boolean; port: number | null; busy: boolean }>("mcp:running", (e) => cb(e.payload));
export const mcpLog = (lines?: number) => invoke<McpLogLine[]>("mcp_log", { lines });
export interface McpLogLine { ts: string; tool: string; session: string | null; tier: string; decision: string; ok: boolean; exit_code?: number; duration_ms: number; subject?: string; error?: string }
/** One session of a multi-session run_command, as its own tier gates it ("approve" = this dialog decides). */
export interface McpTarget { session: string; title: string | null; host: string | null; tier: string; decision: "approve" | "allow" | "deny" }
/** `once`: a desktop key combo that always asks; no "always for this session". */
export interface McpApprove { req_id: string; tool: string; session: string; command: string; targets?: McpTarget[]; once?: boolean }
/** An agent asks to drive a desktop session; answer with mcpAnswer(req_id, { decision: "10m" | "1h" | "session" | "deny" }). */
export interface McpDesktopGrant { req_id: string; session: string; title: string | null; host: string | null }
export const onMcpDesktopGrant = (cb: (p: McpDesktopGrant) => void) => listen<McpDesktopGrant>("mcp:desktop_grant", (e) => cb(e.payload));
/** An MCP desktop_* call for the tab that owns `session`; answer with mcpAnswer(req_id, { ok, … }). */
export interface McpDesktopReq {
  req_id: string; session: string;
  /** `disconnect` / `reconnect`: close_connection / open_connection on a tab an agent opened. */
  op: "screenshot" | "info" | "click" | "move" | "scroll" | "type" | "key" | "wait_idle" | "disconnect" | "reconnect";
  scale?: number; x?: number; y?: number; dy?: number; button?: "left" | "right" | "middle"; double?: boolean;
  text?: string; keys?: string[]; timeout_s?: number;
}
/** What a pane does itself; the rest is DeskLink's. */
export type McpPaneReq = McpDesktopReq & { op: Exclude<McpDesktopReq["op"], "disconnect" | "reconnect"> };
export const onMcpDesktop = (cb: (p: McpDesktopReq) => void) => listen<McpDesktopReq>("mcp:desktop", (e) => cb(e.payload));
export interface McpScrollback { req_id: string; session: string; last_n_commands: number | null; last_n_lines: number | null }
export interface McpOpenEditor { req_id: string; path: string | null; session: string | null; remote_path: string | null; as_root?: boolean }
export const onMcpApprove = (cb: (p: McpApprove) => void) => listen<McpApprove>("mcp:approve", (e) => cb(e.payload));
export const onMcpScrollback = (cb: (p: McpScrollback) => void) => listen<McpScrollback>("mcp:scrollback", (e) => cb(e.payload));
export const onMcpOpenEditor = (cb: (p: McpOpenEditor) => void) => listen<McpOpenEditor>("mcp:open_editor", (e) => cb(e.payload));

// RDP / VNC tabs (Round 4): the desktop client in the tab talks to Charon's local
// bridge (src-tauri/src/bridge.rs) over the single-use `url`. iLO tabs (Round 8) show
// the iLO's own page through a proxy (bridge/web.rs).
export interface DesktopConnect { id: string; kind: "rdp" | "vnc" | "ilo"; node_id?: string; host?: string; port?: number; user?: string; password?: string }
export interface DesktopConnected {
  /** RDP/VNC: the bridge route. iLO: the console page, on this tab's own loopback proxy. */
  url: string; host: string; port: number; user: string | null;
  /** RDP only: the web client does NLA itself. VNC and iLO logins happen in Rust. */
  password: string | null;
  settings: DesktopSettings; via: string | null;
  /** An agent has control of this desktop (MCP grant); expiry null = until revoked. */
  control: boolean; control_expires_in_ms: number | null;
  /** RDP: why the shared folders are not shared this time (the desktop connects without them). */
  drives_error?: string | null;
}
/** Rejects with an OpenError ("need_credential" = ask the user). */
export const desktopConnect = (req: DesktopConnect) => invoke<DesktopConnected>("desktop_connect", { req });
export interface CertInfo { subject: string; issuer: string; not_before: number | null; not_after: number | null; fingerprint: string; self_signed: boolean }
/** The server's certificate is new (or `changed` from the one accepted before). */
export interface CertPrompt { host: string; port: number; cert: CertInfo; changed: string | null }
export function onDesktopCert(id: string, cb: (p: CertPrompt) => void): Promise<UnlistenFn> {
  return listen<CertPrompt>(`desktop:cert:${id}`, (e) => cb(e.payload));
}
export const desktopCertAnswer = (id: string, accept: boolean) => invoke<void>("desktop_cert_answer", { id, accept });
/** iLO: why the console was refused or ended. */
export interface ConsoleReason { code: RefusalCode | "error"; message: string }
export type DesktopEvent = { kind: "connected"; addr: string } | { kind: "closed"; error: string | null; reason?: ConsoleReason | null }
  | { kind: "refused"; reason: ConsoleReason }
  /** iLO: a text being typed; `sent` null = it ended. */
  /** iLO: a line for the connection list (consolelog.ts). */
  | { kind: "note"; what: string; ms: number | null }
  /** iLO: what it says it is, and how a step of the connection went (consolesteps.ts). */
  | { kind: "model"; name: string | null; firmware: string | null; view_only: boolean }
  | ({ kind: "step" } & StepEvent)
  | { kind: "typing"; sent: number | null; total: number } | { kind: "drives"; ok: boolean; message: string };
export function onDesktopEvent(id: string, cb: (e: DesktopEvent) => void): Promise<UnlistenFn> {
  return listen<DesktopEvent>(`desktop:event:${id}`, (e) => cb(e.payload));
}
/** An agent's control of a desktop session started or ended (`expires_in_ms` null = until revoked / tab closed). */
export interface DesktopGrant { session: string; granted: boolean; expires_in_ms: number | null }
export const onDesktopGrant = (cb: (g: DesktopGrant) => void) => listen<DesktopGrant>("desktop:grant", (e) => cb(e.payload));
/** A desktop tab that stays open is disconnected, by the user or (`agent`) by close_connection. Resolves with why the iLO session may still be open, if so. */
export const desktopDisconnect = (id: string, agent = false) => invoke<string | null>("desktop_disconnect", { id, agent });
/** How a desktop tab is, for the MCP tools that open and close connections. `code`: why, never the text. */
export const desktopTabState = (s: { id: string; kind: string; nodeId?: string; status: string; retrying: boolean; code?: string; off: boolean }) => invoke<void>("desktop_tab_state", s);
/** open_connection: a new tab for a saved connection, without the keyboard; answer with mcpAnswer(req_id, { ok }). */
export interface McpOpenDesktop { req_id: string; session: string; node_id: string }
export const onMcpOpenDesktop = (cb: (p: McpOpenDesktop) => void) => listen<McpOpenDesktop>("mcp:open_desktop", (e) => cb(e.payload));
/** iLO: the user chose to take the console from whoever has it (the page's next connection). */
export const desktopTakeOver = (id: string) => invoke<void>("desktop_take_over", { id });
/** iLO of a generation Charon doesn't know: the user allowed typing, for this connection. */
export const desktopAllowTyping = (id: string) => invoke<void>("desktop_allow_typing", { id });
/** iLO: its page failed; end the login now, the tab stays as it is. */
export const desktopSignOut = (id: string) => invoke<void>("desktop_sign_out", { id });
/** iLO: the *steady keys* switch and how long a key is held (0 = down and up together), from now on in this tab. */
export const desktopSteadyKeys = (id: string, on: boolean, holdMs: number) => invoke<void>("desktop_steady_keys", { id, on, holdMs });
/** iLO Send text: `keys` presses, `newlines` of them Enter; `unsupported` = no key in this layout. */
export interface TextCheck { keys: number; newlines: number; unsupported: string[]; too_long: boolean }
export const desktopTypeCheck = (text: string, layout: KeyLayout) => invoke<TextCheck>("desktop_type_check", { text, layout });
/** Type a text, or a vault credential's password (read in Rust, never sent here). Resolves when done. */
export const desktopType = (req: { id: string; text?: string; credential?: string; layout?: KeyLayout; delay_ms?: number }) =>
  invoke<{ sent: number; total: number; cancelled: boolean }>("desktop_type", { req });
export const desktopTypeStop = (id: string) => invoke<void>("desktop_type_stop", { id });
/** iLO: one key or combo, by the MCP key names. */
export const desktopPress = (id: string, keys: string[], layout?: KeyLayout) => invoke<void>("desktop_press", { id, keys, layout });
/** iLO pointer: `buttons` 1 left, 2 right, 4 middle. */
export const desktopMouse = (id: string, m: { x: number; y: number; width: number; height: number; buttons: number; wheel: number }) =>
  invoke<void>("desktop_mouse", { id, ...m });
export const desktopRevoke = (id: string) => invoke<boolean>("desktop_revoke", { id });
/** RDP clipboard files: walk the local files/folders a user sends. */
export const desktopFilesList = (paths: string[]) => invoke<LocalEntry[]>("desktop_files_list", { paths });
/** One local file's bytes (binary reply). */
export const desktopFileRead = (path: string) => invoke<ArrayBuffer>("desktop_file_read", { path });
/** Where a remote file / folder lands under `dir` (checked, numbered if taken, created); the path to write to. */
export const desktopSaveTarget = (dir: string, rel: string | null, name: string, isDir: boolean) =>
  invoke<string>("desktop_save_target", { dir, rel, name, isDir });
/** Write one chunk of a file copied from the remote (binary body). */
export const desktopFileWrite = (path: string, offset: number, data: Uint8Array) =>
  invoke<void>("desktop_file_write", data, { headers: { "x-path": b64utf8(path), "x-offset": String(offset) } });

// Claude Code sessions (Round 5, src-tauri/src/agents/). Built from the CLI, the
// transcripts under ~/.claude/projects and hooks; behind profile `agents.enabled`.
export type AgentState = "starting" | "running" | "waiting-permission" | "waiting-input" | "idle" | "stopped";
/** One transcript on disk. */
export interface AgentSession {
  id: string; cwd: string | null; title: string | null; first_prompt: string | null; last_prompt: string | null;
  model: string | null; version: string | null; git_branch: string | null; started: string | null;
  last_active_ms: number; cost_usd: number | null; entrypoint: string | null; size: number;
}
/** A session Charon is running now (headless in an Agent tab, or in a terminal tab). */
export interface AgentLive {
  id: string; kind: "headless" | "terminal"; cwd: string; session_id: string | null; state: AgentState;
  permission_mode: string | null; activity: string | null; started_ms: number;
}
export interface AgentsListing { claude: string | null; claude_dir: string | null; host: string; sessions: AgentSession[]; live: AgentLive[] }
export type PermissionMode = "default" | "acceptEdits" | "plan" | "bypassPermissions" | "dontAsk";
export interface AgentStartOpts { cwd: string; resume?: string; model?: string; permission_mode?: PermissionMode; allowed_tools?: string[]; prompt?: string }
export const agentsList = () => invoke<AgentsListing>("agents_list");
export const agentsVersion = () => invoke<string>("agents_version");
/** Who headless sessions bill: `claude auth status`, cut down to the source ("Claude subscription (Max)", "API key …1234"). */
export interface AgentAuth { logged_in: boolean; kind: string; label: string }
export const agentsAuth = () => invoke<AgentAuth>("agents_auth");
/** Start or resume a headless run for Agent tab `id`. */
export const agentStart = (id: string, opts: AgentStartOpts) => invoke<{ id: string; session_id: string | null }>("agent_start", { id, opts });
export const agentPrompt = (id: string, text: string) => invoke<void>("agent_prompt", { id, text });
export const agentInterrupt = (id: string) => invoke<void>("agent_interrupt", { id });
export const agentStop = (id: string) => invoke<void>("agent_stop", { id });
/** Take back a session allow (its pattern, `Bash(git:*)`). */
export const agentRevoke = (id: string, pattern: string) => invoke<void>("agent_revoke", { id, pattern });
/** A session's conversation from byte `offset` of its transcript (whole lines; `more` = call again). */
export const agentTranscript = (sessionId: string, offset: number) =>
  invoke<{ records: unknown[]; offset: number; more: boolean }>("agent_transcript", { sessionId, offset });
/** An interactive session for a terminal tab: the shell to open and the line to type into it. */
export interface AgentTerminal { agent_id: string; session_id: string; shell: string; command: string }
export const agentTerminal = (opts: AgentStartOpts) => invoke<AgentTerminal>("agent_terminal", { opts });
export const agentTerminalClosed = (agentId: string) => invoke<void>("agent_terminal_closed", { agentId });
/** A headless run's output: `msg` = a stream-json line, `exit` = its output ended, `ended` = the process exited. */
export type AgentEvent = { kind: "msg"; msg: Record<string, unknown> } | { kind: "text"; text: string } | { kind: "exit" }
  | { kind: "allows"; allows: string[] }
  | { kind: "ended"; code: number | null; stderr: string };
export function onAgentEvent(id: string, cb: (e: AgentEvent) => void): Promise<UnlistenFn> {
  return listen<AgentEvent>(`agent:event:${id}`, (e) => cb(e.payload));
}
export interface AgentStateEvent { id: string; state: AgentState; session_id?: string | null; activity?: string | null }
export const onAgentState = (cb: (e: AgentStateEvent) => void) => listen<AgentStateEvent>("agent:state", (e) => cb(e.payload));
/** A headless run asks to use a tool; answer with mcpAnswer(req_id, { decision: "approve" | "session" | "deny" }).
 *  `offer`: what "Allow … for this session" grants (`Bash(git:*)`); null = not offered, `no_offer` says why. */
export interface AgentApprove { req_id: string; agent: string; cwd: string | null; tool: string; subject: string; description: string | null;
  offer?: { label: string; patterns: string[] } | null; no_offer?: string | null }
export const onAgentApprove = (cb: (p: AgentApprove) => void) => listen<AgentApprove>("agent:approve", (e) => cb(e.payload));
export const onAgentApproveDone = (cb: (reqId: string) => void) => listen<{ req_id: string }>("agent:approve_done", (e) => cb(e.payload.req_id));

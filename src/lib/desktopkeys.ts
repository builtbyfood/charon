// Keyboard for the RDP and VNC tabs, pure so it can be node-tested.
// - RDP takes PS/2 set-1 scancodes (0xE0xx = extended), keyed here by
//   KeyboardEvent.code; the table is IronRDP's web component's (MIT/Apache-2.0)
//   plus the Windows keys it leaves out.
// - VNC takes X keysyms.
// - MCP `desktop_key` sends key names that the backend already normalised
//   (`desktop::parse_combo`: ctrl alt shift win, enter, f5, a, … ); `comboPlan`
//   turns them into presses and releases.

/** KeyboardEvent.code → scancode. */
export const SCANCODES: Record<string, number> = {
  Escape: 0x0001, Digit1: 0x0002, Digit2: 0x0003, Digit3: 0x0004, Digit4: 0x0005, Digit5: 0x0006, Digit6: 0x0007, Digit7: 0x0008, Digit8: 0x0009, Digit9: 0x000A,
  Digit0: 0x000B, Minus: 0x000C, Equal: 0x000D, Backspace: 0x000E, Tab: 0x000F, KeyQ: 0x0010, KeyW: 0x0011, KeyE: 0x0012, KeyR: 0x0013, KeyT: 0x0014, KeyY: 0x0015,
  KeyU: 0x0016, KeyI: 0x0017, KeyO: 0x0018, KeyP: 0x0019, BracketLeft: 0x001A, BracketRight: 0x001B, Enter: 0x001C, ControlLeft: 0x001D, KeyA: 0x001E,
  KeyS: 0x001F, KeyD: 0x0020, KeyF: 0x0021, KeyG: 0x0022, KeyH: 0x0023, KeyJ: 0x0024, KeyK: 0x0025, KeyL: 0x0026, Semicolon: 0x0027, Quote: 0x0028, Backquote: 0x0029,
  ShiftLeft: 0x002A, Backslash: 0x002B, KeyZ: 0x002C, KeyX: 0x002D, KeyC: 0x002E, KeyV: 0x002F, KeyB: 0x0030, KeyN: 0x0031, KeyM: 0x0032, Comma: 0x0033,
  Period: 0x0034, Slash: 0x0035, ShiftRight: 0x0036, NumpadMultiply: 0x0037, AltLeft: 0x0038, Space: 0x0039, CapsLock: 0x003A, F1: 0x003B, F2: 0x003C, F3: 0x003D,
  F4: 0x003E, F5: 0x003F, F6: 0x0040, F7: 0x0041, F8: 0x0042, F9: 0x0043, F10: 0x0044, Pause: 0x0045, ScrollLock: 0x0046, Numpad7: 0x0047, Numpad8: 0x0048,
  Numpad9: 0x0049, NumpadSubtract: 0x004A, Numpad4: 0x004B, Numpad5: 0x004C, Numpad6: 0x004D, NumpadAdd: 0x004E, Numpad1: 0x004F, Numpad2: 0x0050,
  Numpad3: 0x0051, Numpad0: 0x0052, NumpadDecimal: 0x0053, IntlBackslash: 0x0056, F11: 0x0057, F12: 0x0058, NumpadEqual: 0x0059, F13: 0x0064, F14: 0x0065, F15: 0x0066,
  F16: 0x0067, F17: 0x0068, F18: 0x0069, F19: 0x006A, F20: 0x006B, F21: 0x006C, F22: 0x006D, F23: 0x006E, KanaMode: 0x0070, Lang2: 0x0071, Lang1: 0x0072,
  IntlRo: 0x0073, F24: 0x0076, Convert: 0x0079, NonConvert: 0x007B, IntlYen: 0x007D, NumpadComma: 0x007E, MediaTrackPrevious: 0xE010, MediaTrackNext: 0xE019,
  NumpadEnter: 0xE01C, ControlRight: 0xE01D, LaunchApp2: 0xE021, MediaPlayPause: 0xE022, MediaStop: 0xE024, BrowserHome: 0xE032, NumpadDivide: 0xE035,
  PrintScreen: 0xE037, AltRight: 0xE038, NumLock: 0xE045, Home: 0xE047, ArrowUp: 0xE048, PageUp: 0xE049, ArrowLeft: 0xE04B, ArrowRight: 0xE04D, End: 0xE04F,
  ArrowDown: 0xE050, PageDown: 0xE051, Insert: 0xE052, Delete: 0xE053, MetaLeft: 0xE05B, MetaRight: 0xE05C, ContextMenu: 0xE05D, Power: 0xE05E, Sleep: 0xE05F,
  BrowserSearch: 0xE065, BrowserFavorites: 0xE066, BrowserRefresh: 0xE067, BrowserStop: 0xE068, BrowserForward: 0xE069, BrowserBack: 0xE06A,
  LaunchApp1: 0xE06B, LaunchMail: 0xE06C, MediaSelect: 0xE06D,
};

/** Normalised key name (backend `parse_combo`) → KeyboardEvent.code. */
const NAMED_CODES: Record<string, string> = {
  ctrl: "ControlLeft", alt: "AltLeft", shift: "ShiftLeft", win: "MetaLeft",
  enter: "Enter", esc: "Escape", tab: "Tab", space: "Space", backspace: "Backspace", del: "Delete", insert: "Insert",
  home: "Home", end: "End", pageup: "PageUp", pagedown: "PageDown", up: "ArrowUp", down: "ArrowDown", left: "ArrowLeft", right: "ArrowRight",
  printscreen: "PrintScreen", menu: "ContextMenu", capslock: "CapsLock", numlock: "NumLock", scrolllock: "ScrollLock", pause: "Pause",
  power: "Power", sleep: "Sleep",
  "-": "Minus", "=": "Equal", "[": "BracketLeft", "]": "BracketRight", "\\": "Backslash", ";": "Semicolon", "'": "Quote",
  ",": "Comma", ".": "Period", "/": "Slash", "`": "Backquote", "+": "NumpadAdd", "*": "NumpadMultiply",
};

/** A key name → KeyboardEvent.code, or null if it has no key of its own. */
export function codeFor(name: string): string | null {
  if (NAMED_CODES[name]) return NAMED_CODES[name];
  if (/^f([1-9]|1[0-9]|2[0-4])$/.test(name)) return name.toUpperCase();
  if (/^[a-z]$/.test(name)) return `Key${name.toUpperCase()}`;
  if (/^[0-9]$/.test(name)) return `Digit${name}`;
  return null;
}

const NAMED_KEYSYMS: Record<string, number> = {
  ctrl: 0xffe3, alt: 0xffe9, shift: 0xffe1, win: 0xffeb,
  enter: 0xff0d, esc: 0xff1b, tab: 0xff09, space: 0x0020, backspace: 0xff08, del: 0xffff, insert: 0xff63,
  home: 0xff50, end: 0xff57, pageup: 0xff55, pagedown: 0xff56, left: 0xff51, up: 0xff52, right: 0xff53, down: 0xff54,
  printscreen: 0xff61, menu: 0xff67, capslock: 0xffe5, numlock: 0xff7f, scrolllock: 0xff14, pause: 0xff13,
  power: 0x1008ff2a, sleep: 0x1008ff2f,
};

/** X keysym for one character: Latin-1 as is, everything else 0x01000000 + code point. */
export function keysymForChar(ch: string): number {
  if (ch === "\n" || ch === "\r") return 0xff0d;
  if (ch === "\t") return 0xff09;
  if (ch === "\b") return 0xff08;
  const cp = ch.codePointAt(0) ?? 0;
  if ((cp >= 0x20 && cp <= 0x7e) || (cp >= 0xa0 && cp <= 0xff)) return cp;
  return 0x01000000 + cp;
}

/** A key name → keysym (VNC). */
export function keysymFor(name: string): number | null {
  if (NAMED_KEYSYMS[name] !== undefined) return NAMED_KEYSYMS[name];
  const f = /^f([1-9]|1[0-9]|2[0-4])$/.exec(name);
  if (f) return 0xffbe + Number(f[1]) - 1;
  if ([...name].length === 1) return keysymForChar(name);
  return null;
}

export type KeyStep = { name: string; down: boolean };

/** Press every key in order, release in reverse ("ctrl+alt+del" → ctrl↓ alt↓ del↓ del↑ alt↑ ctrl↑). */
export function comboPlan(keys: string[]): KeyStep[] {
  return [...keys.map((name) => ({ name, down: true })), ...[...keys].reverse().map((name) => ({ name, down: false }))];
}

/** RDP: text as unicode key events; newlines and tabs as their keys. */
export type RdpTextStep = { unicode: string } | { code: string };
export function rdpTextPlan(text: string): RdpTextStep[] {
  const out: RdpTextStep[] = [];
  for (const ch of text.replace(/\r\n/g, "\n")) {
    if (ch === "\n" || ch === "\r") out.push({ code: "Enter" });
    else if (ch === "\t") out.push({ code: "Tab" });
    else out.push({ unicode: ch });
  }
  return out;
}

/** Desktop pixel under a pointer event on a canvas drawn at any CSS size. */
export function desktopPoint(clientX: number, clientY: number, rect: { left: number; top: number; width: number; height: number },
  canvas: { width: number; height: number }): { x: number; y: number } {
  const sx = rect.width > 0 ? canvas.width / rect.width : 1;
  const sy = rect.height > 0 ? canvas.height / rect.height : 1;
  const clamp = (v: number, max: number) => Math.max(0, Math.min(max - 1, Math.round(v)));
  return { x: clamp((clientX - rect.left) * sx, canvas.width), y: clamp((clientY - rect.top) * sy, canvas.height) };
}

/** The RDP desktop size for a pane: physical pixels, even width, 200–8192 (MS-RDPEDISP). */
export function rdpSize(cssW: number, cssH: number, dpr: number): { width: number; height: number; scale: number } {
  const clamp = (v: number) => Math.max(200, Math.min(8192, v));
  const width = clamp(Math.floor((cssW * dpr) / 2) * 2);
  const height = clamp(Math.floor(cssH * dpr));
  const scale = Math.max(100, Math.min(500, Math.round(dpr * 100)));
  return { width, height, scale };
}

/** One sample of a canvas for desktop_wait_idle: a cheap hash of a downscaled copy. */
export function hashPixels(data: Uint8ClampedArray): number {
  let h = 2166136261;
  for (let i = 0; i < data.length; i += 4) {
    h ^= data[i] | (data[i + 1] << 8) | (data[i + 2] << 16);
    h = Math.imul(h, 16777619);
  }
  return h >>> 0;
}

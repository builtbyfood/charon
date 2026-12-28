// Talking to a console page in a frame (iLO tab). The page is the server's, on its
// own loopback origin, with a small script of Charon's (bridge/web/shim.js) that
// answers here. A message counts only if it comes from that frame AND that origin,
// and its fields are checked: the page is not trusted. Pure + node-tested.

export interface PageState {
  width: number; height: number;
  /** Where the picture is in the frame, CSS pixels. */
  rect: { x: number; y: number; w: number; h: number } | null;
  /** The page has the element the picture is drawn on. */
  found: boolean;
  dpr: number; frame_age_ms: number | null; frames_total: number; page_visible: boolean;
}
export interface PageShot extends PageState { png_b64: string; scale: number; image_width: number; image_height: number }
export interface PageIdle extends PageState { idle: boolean; waited_ms: number; frames_seen: number }

export type PageMessage =
  | { kind: "ready" | "focus" | "blur" | "sendtext" }
  /** The page's own login form is on screen, or gone again. */
  | { kind: "login"; shown: boolean }
  | { kind: "reply"; id: string; ok: boolean; error: string; data: Record<string, unknown> };

/** A message event as far as it is looked at (a MessageEvent, or a test's stand-in). */
export interface Incoming { source: unknown; origin: string; data: unknown }

export function fromPage(e: Incoming, frame: unknown, origin: string): PageMessage | null {
  if (!frame || !origin || e.source !== frame || e.origin !== origin) return null;
  const d = e.data as Record<string, unknown> | null;
  if (!d || typeof d !== "object" || typeof d.charon !== "string") return null;
  switch (d.charon) {
    case "ready": case "focus": case "blur": case "sendtext": return { kind: d.charon };
    case "login": return { kind: "login", shown: d.shown === true };
    case "reply":
      return typeof d.id === "string" ? { kind: "reply", id: d.id, ok: d.ok === true, error: typeof d.error === "string" ? d.error.slice(0, 300) : "", data: d } : null;
    default: return null;
  }
}

const num = (v: unknown, max = 1e9): number => (typeof v === "number" && Number.isFinite(v) ? Math.max(0, Math.min(max, v)) : 0);

export function pageState(d: Record<string, unknown>): PageState {
  const r = d.rect as Record<string, unknown> | null;
  return {
    width: Math.round(num(d.width, 16384)), height: Math.round(num(d.height, 16384)),
    rect: r && typeof r === "object" ? { x: typeof r.x === "number" && Number.isFinite(r.x) ? r.x : 0, y: typeof r.y === "number" && Number.isFinite(r.y) ? r.y : 0, w: num(r.w), h: num(r.h) } : null,
    found: d.found === true,
    dpr: num(d.dpr, 16) || 1,
    frame_age_ms: typeof d.frame_age_ms === "number" ? num(d.frame_age_ms) : null,
    frames_total: num(d.frames_total), page_visible: d.page_visible === true,
  };
}
export function pageShot(d: Record<string, unknown>): PageShot {
  const png = typeof d.png_b64 === "string" ? d.png_b64 : "";
  // A PNG in base64 and nothing else: it goes to an agent as an image.
  if (!png.startsWith("iVBORw0KGgo") || png.length > 40e6 || !/^[A-Za-z0-9+/]+={0,2}$/.test(png)) throw new Error("the console page sent no picture");
  return { ...pageState(d), png_b64: png, scale: num(d.scale, 1), image_width: Math.round(num(d.image_width, 16384)), image_height: Math.round(num(d.image_height, 16384)) };
}
export function pageIdle(d: Record<string, unknown>): PageIdle {
  return { ...pageState(d), idle: d.idle === true, waited_ms: num(d.waited_ms), frames_seen: num(d.frames_seen) };
}

/** Questions to the page and their answers. */
export class Asks {
  #waiting = new Map<string, { ok: (d: Record<string, unknown>) => void; fail: (e: Error) => void; timer: ReturnType<typeof setTimeout> }>();
  #n = 0;
  #post: (msg: Record<string, unknown>) => void;
  constructor(post: (msg: Record<string, unknown>) => void) { this.#post = post; }
  ask(what: "info" | "shot" | "idle", more: Record<string, unknown> = {}, timeoutMs = 10_000): Promise<Record<string, unknown>> {
    const id = `q${++this.#n}`;
    return new Promise((ok, fail) => {
      const timer = setTimeout(() => { this.#waiting.delete(id); fail(new Error("the console page did not answer")); }, timeoutMs);
      this.#waiting.set(id, { ok, fail, timer });
      this.#post({ ...more, charon: what, id });
    });
  }
  answer(m: Extract<PageMessage, { kind: "reply" }>) {
    const w = this.#waiting.get(m.id);
    if (!w) return;
    this.#waiting.delete(m.id); clearTimeout(w.timer);
    if (m.ok) w.ok(m.data); else w.fail(new Error(m.error || "the console page could not do it"));
  }
  /** The page is gone. */
  drop(why: string) {
    for (const w of this.#waiting.values()) { clearTimeout(w.timer); w.fail(new Error(why)); }
    this.#waiting.clear();
  }
}

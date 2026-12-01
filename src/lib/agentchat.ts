// The Agent tab's conversation, built from Claude Code records: the stream-json
// lines of a headless run and the user/assistant records of a transcript have
// the same `{type, message}` shape, so both go through `addRecord`. Pure so it
// can be node-tested.

export type ChatItem =
  | { kind: "user"; key: string; text: string }
  | { kind: "assistant"; key: string; text: string }
  | { kind: "tool"; key: string; id: string; name: string; subject: string; input: unknown; result: string | null; error: boolean }
  | { kind: "turn"; key: string; cost: number | null; ms: number | null; error: boolean; text: string | null }
  | { kind: "note"; key: string; text: string; error: boolean };

type Rec = Record<string, unknown>;
const obj = (v: unknown): Rec => (v && typeof v === "object" && !Array.isArray(v) ? (v as Rec) : {});
const str = (v: unknown): string | null => (typeof v === "string" ? v : null);

let seq = 0;
const key = () => `c${++seq}`;

/** What a tool call is about, in a line: the command, the file, the URL… (as the Rust side's permission_subject). */
export function toolSubject(name: string, input: unknown): string {
  const i = obj(input);
  for (const k of ["command", "file_path", "notebook_path", "url", "path", "pattern", "query", "description"]) {
    const v = str(i[k]);
    if (v) return k === "pattern" || k === "query" ? `${k}: ${v}` : v;
  }
  const j = JSON.stringify(input ?? {});
  return j === "{}" ? name : j.length > 200 ? `${j.slice(0, 200)}…` : j;
}

/** A tool result's text: a string, or its text blocks (images are named, not shown). */
export function resultText(content: unknown): string {
  if (typeof content === "string") return content;
  if (Array.isArray(content)) {
    return content.map((b) => {
      const o = obj(b);
      if (o.type === "text") return str(o.text) ?? "";
      if (o.type === "image") return "[image]";
      return "";
    }).filter(Boolean).join("\n");
  }
  return content == null ? "" : JSON.stringify(content);
}

/** Text a user typed (string content or text blocks), or null for wrappers Claude Code records around commands. */
function typed(content: unknown): string | null {
  const t = typeof content === "string" ? content
    : Array.isArray(content) ? content.filter((b) => obj(b).type === "text").map((b) => str(obj(b).text) ?? "").join("\n") : "";
  const s = t.trim();
  return s && !s.startsWith("<") ? s : null;
}

/** State `addRecord` keeps between records (which init it last showed). */
export interface ChatCtx { lastInit?: string }

/** Add one record to `items` (in place, so a Svelte $state array updates). */
export function addRecord(items: ChatItem[], rec: unknown, ctx: ChatCtx = {}): void {
  const r = obj(rec);
  const msg = obj(r.message);
  switch (r.type) {
    case "user": {
      const content = msg.content;
      if (Array.isArray(content)) {
        for (const b of content) {
          const o = obj(b);
          if (o.type !== "tool_result") continue;
          const id = str(o.tool_use_id);
          const tool = [...items].reverse().find((x) => x.kind === "tool" && x.id === id);
          if (tool && tool.kind === "tool") { tool.result = resultText(o.content); tool.error = o.is_error === true; }
        }
      }
      const t = typed(content);
      if (t) items.push({ kind: "user", key: key(), text: t });
      break;
    }
    case "assistant": {
      const content = Array.isArray(msg.content) ? msg.content : [];
      for (const b of content) {
        const o = obj(b);
        if (o.type === "text") {
          const t = (str(o.text) ?? "").trim();
          if (t) items.push({ kind: "assistant", key: key(), text: t });
        } else if (o.type === "tool_use") {
          const name = str(o.name) ?? "tool";
          items.push({ kind: "tool", key: key(), id: str(o.id) ?? "", name, subject: toolSubject(name, o.input), input: o.input, result: null, error: false });
        }
      }
      break;
    }
    case "result": {
      const error = r.is_error === true;
      items.push({ kind: "turn", key: key(), cost: typeof r.total_cost_usd === "number" ? r.total_cost_usd : null,
        ms: typeof r.duration_ms === "number" ? r.duration_ms : null, error, text: error ? str(r.result) ?? str(r.subtype) : null });
      break;
    }
    case "system": {
      if (r.subtype !== "init") break;
      const line = [str(r.model), r.permissionMode && r.permissionMode !== "default" ? `permission mode ${r.permissionMode}` : null].filter(Boolean).join(" · ");
      if (line && line !== ctx.lastInit) items.push({ kind: "note", key: key(), text: line, error: false });
      ctx.lastInit = line;
      break;
    }
  }
}

export function fmtCost(usd: number | null | undefined): string {
  if (usd == null) return "";
  return usd < 0.01 ? `$${usd.toFixed(4)}` : `$${usd.toFixed(2)}`;
}

export function fmtDuration(ms: number | null | undefined): string {
  if (ms == null) return "";
  if (ms < 1000) return `${ms} ms`;
  const s = ms / 1000;
  return s < 60 ? `${s.toFixed(1)} s` : `${Math.floor(s / 60)} min ${Math.round(s % 60)} s`;
}

/** Permission modes that let the session act without asking (the red banner). */
export const RELAXED_MODES = ["acceptEdits", "bypassPermissions", "dontAsk"];
export function relaxedText(mode: string | null | undefined): string | null {
  if (mode === "bypassPermissions") return "PERMISSIONS BYPASSED: this session runs every tool without asking";
  if (mode === "acceptEdits") return "ACCEPT EDITS: this session changes files without asking";
  if (mode === "dontAsk") return "DON'T ASK: tools that would ask are refused instead";
  return null;
}

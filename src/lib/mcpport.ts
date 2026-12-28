// What the MCP panel says about the server's port and token (mcp/steady.rs).
import type { McpStatus } from "./api";

/** The port typed into the panel, or why it won't do. */
export function parsePort(text: string): { port: number } | { error: string } {
  const t = text.trim();
  const n = /^\d{1,5}$/.test(t) ? Number(t) : NaN;
  return n >= 1024 && n <= 65535 ? { port: n } : { error: "Use a number from 1024 to 65535." };
}

/** The saved port is taken: what happened. Null = all is well. */
export function busyText(s: Pick<McpStatus, "busy" | "port">): string | null {
  const b = s.busy;
  if (!b) return null;
  const who = b.reserved ? "is reserved by the system"
    : b.same_data ? "is in use: this Charon is already running, with the same data"
    : b.charon ? "is in use: another Charon is using it"
    : b.program ? `is in use by ${b.program}`
    : "is in use by another program";
  return `Port ${b.port} ${who}. Until that changes, the server runs on temporary port ${s.port}.`;
}

/** How long the token lasts, for the label and the line under the HTTP config. */
export function tokenLasts(s: Pick<McpStatus, "token_kept">): { label: string; config: string; why?: string } {
  const k = s.token_kept;
  if (k?.kind === "each-start") return { label: "new at every start", config: "The HTTP config holds the token: it stops working at the next start of Charon." };
  if (k?.kind === "not-saved") return {
    label: "for this run only",
    config: "The HTTP config holds the token: it stops working at the next start of Charon.",
    why: `The token could not be saved in a file that only you can read, so it changes at the next start (${k.why}).`,
  };
  return { label: "kept until you regenerate it", config: "The HTTP config holds the token: it stays valid until you regenerate it." };
}

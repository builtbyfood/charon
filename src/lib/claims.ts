// Session claims in the UI (mcp/claims.rs): what a claimed tab does with the
// user's keys, pastes and broadcast, and how a claim reads. Pure, node-tested.
// The live list is in claims.svelte.ts.
import type { ClaimView } from "./api";

/** Profile agents.claimed_input. */
export type ClaimedInput = "block" | "warn" | "allow";

/** A held claim (not the one-command auto claim of an unclaimed run_command). */
export const isHeld = (c: ClaimView | null | undefined): c is ClaimView => !!c && !c.auto;

/**
 * What one piece of the user's input (keys, IME, mouse) does on a tab:
 * - "send": as usual;
 * - "prompt": not sent; show "Claude is using this session — Take over / Watch only";
 * - "drop": not sent, nothing shown (the user chose Watch only);
 * - "warn": sent, and say once that an agent is using the tab.
 * Any claim counts (an auto claim too: a command is running there now), except a
 * Claude Code session's own tab: the user types its prompts there.
 */
export function inputAction(mode: ClaimedInput, claim: ClaimView | null | undefined, watchOnly: boolean): "send" | "prompt" | "drop" | "warn" {
  if (!claim || claim.own_tab || mode === "allow") return "send";
  if (mode === "warn") return "warn";
  return watchOnly ? "drop" : "prompt";
}

/** Pastes into a claimed tab are refused whatever agents.claimed_input says (not on Claude Code's own tab). */
export const pasteRefused = (claim: ClaimView | null | undefined): boolean => !!claim && !claim.own_tab;

/** Broadcast targets minus claimed tabs (a claimed tab never receives broadcast input). */
export function broadcastSplit<T extends { session: string | null }>(targets: T[], claimOf: (s: string) => ClaimView | undefined): { send: T[]; skipped: T[] } {
  const send: T[] = [], skipped: T[] = [];
  for (const t of targets) (t.session && claimOf(t.session) ? skipped : send).push(t);
  return { send, skipped };
}

/** The tab title's prefix: "⚙ Claude" for "Claude Code". */
export const tabPrefix = (c: ClaimView): string => `⚙ ${c.client.split(/\s+/)[0] || "agent"}`;

/** "14:02" (today) or "Dec 11 14:02". */
export function sinceText(ms: number, now = Date.now()): string {
  const d = new Date(ms), n = new Date(now);
  const hm = `${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
  if (d.toDateString() === n.toDateString()) return hm;
  return `${d.toLocaleString("en", { month: "short" })} ${d.getDate()} ${hm}`;
}

/** "In use by Claude Code · deploy · since 14:02". */
export function claimText(c: ClaimView, now = Date.now()): string {
  return [`In use by ${c.client}`, c.label, `since ${sinceText(c.since, now)}`].filter(Boolean).join(" · ");
}

/** Held claims grouped by client (the Agents panel), oldest first. */
export function byClient(list: ClaimView[]): { client: string; claims: ClaimView[] }[] {
  const out: { client: string; claims: ClaimView[] }[] = [];
  for (const c of list.filter(isHeld).sort((a, b) => a.since - b.since)) {
    const name = c.client;
    let g = out.find((x) => x.client === name);
    if (!g) out.push((g = { client: name, claims: [] }));
    g.claims.push(c);
  }
  return out;
}

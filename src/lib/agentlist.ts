// The Agents panel's tree: transcripts on disk and the sessions Charon is
// running, merged by session id and grouped by project folder. Pure, node-tested.
import type { AgentLive, AgentSession, AgentState } from "./api";

/** A badge: a live session's state, or for one Charon is not running, what its file time says. */
export type Badge = AgentState | "active" | "idle-disk";

export interface AgentRow {
  /** Stable key: the session id, else the live run's id. */
  key: string;
  sessionId: string | null;
  title: string;
  badge: Badge;
  live: AgentLive | null;
  disk: AgentSession | null;
  lastMs: number;
}
export interface ProjectGroup { cwd: string; name: string; rows: AgentRow[]; lastMs: number }

/** A transcript written to this recently, by a session Charon is not running, shows "active". */
/** The cheapest model (Claude Code's alias for the latest Haiku): new sessions start on it. */
export const CHEAPEST_MODEL = "haiku";

export const ACTIVE_MS = 2 * 60 * 1000;

export function projectName(cwd: string): string {
  return cwd.split(/[\\/]/).filter(Boolean).pop() ?? cwd;
}

/** Group by cwd (projects newest first, sessions newest first). `filter` matches title, prompt, folder or id. */
export function groupSessions(sessions: AgentSession[], live: AgentLive[], now: number, filter = ""): ProjectGroup[] {
  const bySession = new Map<string, AgentLive>();
  for (const l of live) if (l.session_id) bySession.set(l.session_id, l);
  const rows: { cwd: string; row: AgentRow }[] = [];
  const seen = new Set<string>();
  for (const s of sessions) {
    const l = bySession.get(s.id) ?? null;
    if (l) seen.add(l.id);
    rows.push({ cwd: s.cwd ?? l?.cwd ?? "(unknown folder)", row: {
      key: s.id, sessionId: s.id, title: s.title ?? s.first_prompt ?? "(no prompt yet)",
      badge: l ? l.state : now - s.last_active_ms < ACTIVE_MS ? "active" : "idle-disk",
      live: l, disk: s, lastMs: Math.max(s.last_active_ms, l?.started_ms ?? 0),
    } });
  }
  // Live sessions with nothing on disk yet (just started).
  for (const l of live) {
    if (seen.has(l.id)) continue;
    rows.push({ cwd: l.cwd, row: { key: l.session_id ?? l.id, sessionId: l.session_id, title: "(new session)", badge: l.state, live: l, disk: null, lastMs: l.started_ms } });
  }
  const f = filter.trim().toLowerCase();
  const groups = new Map<string, ProjectGroup>();
  for (const { cwd, row } of rows) {
    if (f && ![row.title, row.disk?.first_prompt, row.disk?.last_prompt, cwd, row.sessionId].some((x) => x?.toLowerCase().includes(f))) continue;
    const id = cwd.toLowerCase().replace(/[\\/]+$/, "");
    let g = groups.get(id);
    if (!g) { g = { cwd, name: projectName(cwd), rows: [], lastMs: 0 }; groups.set(id, g); }
    g.rows.push(row);
    g.lastMs = Math.max(g.lastMs, row.lastMs);
  }
  const out = [...groups.values()];
  for (const g of out) g.rows.sort((a, b) => b.lastMs - a.lastMs);
  return out.sort((a, b) => b.lastMs - a.lastMs);
}

export function badgeText(b: Badge): string {
  switch (b) {
    case "starting": return "starting";
    case "running": return "running";
    case "waiting-permission": return "waiting for permission";
    case "waiting-input": return "waiting for input";
    case "idle": return "idle";
    case "stopped": return "stopped";
    case "active": return "active";
    case "idle-disk": return "";
  }
}

/** Badges that want the user: counted on the Agents tab. */
export const wantsUser = (b: Badge) => b === "waiting-permission" || b === "waiting-input";

export function fmtAgo(ms: number, now: number): string {
  const s = Math.max(0, Math.round((now - ms) / 1000));
  if (s < 60) return "just now";
  const m = Math.round(s / 60);
  if (m < 60) return `${m} min ago`;
  const h = Math.round(m / 60);
  if (h < 48) return `${h} h ago`;
  return `${Math.round(h / 24)} days ago`;
}

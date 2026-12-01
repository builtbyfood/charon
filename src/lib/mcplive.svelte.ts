// Live MCP activity per session, shared by the activity bar (McpBar), the tab dot
// (App) and the status-bar log (McpChip). One set of listeners per window, started
// by App; the folding is pure in mcpactivity.ts.
import { onMcpCall, onMcpApprove, onMcpDesktopGrant } from "./api";
import { apply, empty, waiting, sessionsOf, DONE_SHOW_MS, type Activity } from "./mcpactivity";

export const mcpLive = $state<{ by: Record<string, Activity>; now: number }>({ by: {}, now: Date.now() });

let started = false;
let timer: ReturnType<typeof setInterval> | undefined;

/** Keep `now` moving (timers, the done fade) while anything runs or just ended; stop when quiet. */
function wake() {
  mcpLive.now = Date.now();
  if (!timer) timer = setInterval(tick, 250);
}
function tick() {
  const now = (mcpLive.now = Date.now());
  const live = Object.values(mcpLive.by).some((a) => a.inflight.length > 0 || now - a.last < DONE_SHOW_MS + 500);
  if (!live && timer) { clearInterval(timer); timer = undefined; }
}

function markWaiting(session: string) {
  const a = mcpLive.by[session];
  if (a) mcpLive.by[session] = waiting(a);
}

export async function startMcpLive() {
  if (started) return;
  started = true;
  await onMcpCall((e) => {
    const now = Date.now();
    for (const s of sessionsOf(e)) mcpLive.by[s] = apply(mcpLive.by[s] ?? empty(), e, s, now);
    wake();
  });
  await onMcpApprove((p) => {
    const ss = new Set([p.session, ...(p.targets ?? []).map((t) => t.session)]);
    ss.forEach(markWaiting);
  });
  await onMcpDesktopGrant((p) => markWaiting(p.session));
}

/** A session's activity (undefined until an agent has touched it). */
export const activityOf = (session: string | null | undefined): Activity | undefined =>
  session ? mcpLive.by[session] : undefined;

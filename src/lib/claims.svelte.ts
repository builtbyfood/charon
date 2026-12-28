// The live claim list (mcp:claims), shared by every tab in this window: the claim
// bar (McpBar), the tab title prefix (App), keyboard/paste protection
// (Terminal), the ⚙ claimed chip (ClaimsChip) and the Agents panel. Started by App.
import { mcpClaims, onMcpClaims, type ClaimView } from "./api";

export const claimsLive = $state<{
  list: ClaimView[];
  /** Tab titles by session in this window (App keeps it), for the chip and the panel. */
  titles: Record<string, string>;
  /** Show the tab of a session (App sets it). */
  show: ((session: string) => void) | null;
}>({ list: [], titles: {}, show: null });

let started = false;
export async function startClaims() {
  if (started) return;
  started = true;
  await onMcpClaims((c) => (claimsLive.list = c));
  mcpClaims().then((c) => (claimsLive.list = c)).catch(() => {});
}

export const claimOf = (session: string | null | undefined): ClaimView | undefined =>
  session ? claimsLive.list.find((c) => c.session === session) : undefined;

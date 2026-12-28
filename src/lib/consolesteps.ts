// The steps of an iLO connection, for the tab's connection list: which worked, which
// failed and why, in fixed words. No address, host name, serial number or typed text
// can get in here: only known codes, an HTTP status and a message's length. Most steps
// come from the proxy (bridge/web/steps.rs), the picture from the tab. Pure + node-tested.

export interface StepEvent {
  step: string; ok: boolean; why?: string | null; http?: number | null;
  /** An unknown message: its length and who sent it. */
  bytes?: number | null; from?: "page" | "server" | null;
}
export interface Model { name: string | null; firmware: string | null; viewOnly: boolean }
export type Steps = Partial<Record<StepId, StepEvent>>;

const STEPS = [
  ["tls", "Secure connection (TLS)"],
  ["certificate", "Certificate"],
  ["generation", "iLO generation and firmware"],
  ["sign_in", "Sign-in"],
  ["page", "Console page"],
  ["scripts", "Script patches"],
  ["socket", "Console socket"],
  ["first_message", "First message"],
  ["picture", "First picture"],
  ["sign_out", "Sign-out"],
] as const;
export type StepId = (typeof STEPS)[number][0];

const WHY: Record<string, string> = {
  no_connection: "no connection",
  tls_failed: "the TLS handshake failed",
  certificate_refused: "certificate not accepted",
  certificate_changed: "another certificate than before",
  generation_unknown: "the start page doesn't say which iLO this is",
  page_not_found: "page not found",
  redirected: "redirected",
  not_a_page: "not a web page",
  login_form: "the page shows a login form of its own",
  page_failed: "the page failed",
  http_error: "refused by the iLO",
  decoder_not_found: "decoder script not found",
  decoder_other_name: "decoder script has another name",
  other_socket: "the page asked for a socket Charon doesn't know",
  socket_refused: "the iLO refused the socket",
  no_socket: "the page opened no console socket",
  no_message: "no first message",
  other_format: "first message has another format",
  no_canvas: "picture element not found",
  no_picture: "nothing was drawn",
  not_shown: "nothing was drawn (the tab was not in front)",
  no_answer: "no answer",
  wrong_password: "user name or password refused",
  no_licence: "no remote console licence",
  no_privilege: "no Remote Console privilege",
  console_disabled: "remote console turned off",
  in_use: "someone else is using the console",
  too_many_sessions: "no free session",
  session_ended: "the iLO ended the sign-in",
  ended_unclear: "closed by the iLO, reason unclear",
  error: "refused by the iLO",
};

export function putStep(steps: Steps, e: StepEvent): Steps {
  const id = STEPS.find((s) => s[0] === e.step)?.[0];
  return id ? { ...steps, [id]: e } : steps;
}

export interface StepLine { id: StepId; label: string; state: "ok" | "failed" | "skipped" | "waiting"; note: string }

export function stepLines(steps: Steps, model: Model | null): StepLine[] {
  let failed = false;
  return STEPS.map(([id, label]) => {
    const e = steps[id];
    const http = e?.http ? `HTTP ${Math.round(e.http)}` : "";
    if (!e) {
      // After a failure the rest was not reached. The sign-out only comes at the end.
      return { id, label, state: failed && id !== "sign_out" ? "skipped" : "waiting", note: "" } as StepLine;
    }
    const notes = [];
    if (id === "generation") notes.push(modelText(model));
    if (!e.ok) {
      // Not knowing the generation doesn't stop the connection.
      if (id !== "generation") failed = true;
      notes.push(WHY[e.why ?? ""] ?? "unknown reason");
    }
    if (e.bytes != null) notes.push(`${Math.round(e.bytes)} bytes from the ${e.from === "server" ? "iLO" : "page"}`);
    if (http) notes.push(http);
    return { id, label, state: e.ok ? "ok" : "failed", note: notes.join(", ") } as StepLine;
  });
}

export function modelText(m: Model | null): string {
  return `${m?.name ?? "unknown generation"}, firmware ${m?.firmware ?? "unknown"}`;
}

/** Why a page that opened no console in time failed: the first step that never came. */
export function missing(steps: Steps): { step: StepId; why: string } | null {
  for (const [step, why] of [["page", "no_connection"], ["scripts", "decoder_not_found"], ["socket", "no_socket"], ["first_message", "no_message"]] as const) {
    if (!steps[step]) return { step, why };
    if (!steps[step]!.ok) return null;
  }
  return null;
}
export const whyText = (why: string): string => WHY[why] ?? "unknown reason";

/** For the clipboard. */
export function stepsText(steps: Steps, model: Model | null): string {
  return ["Connection steps", ...stepLines(steps, model).map((l) =>
    `${l.state === "waiting" ? "-" : l.state}`.padEnd(9) + l.label + (l.note ? `: ${l.note}` : ""))].join("\n") + "\n";
}

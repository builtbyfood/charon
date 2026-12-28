//! MCP tools for session claims (`claims.rs`): `claim_session`,
//! `release_session`, `acquire_local`. `list_sessions` reports `claimed_by` and
//! `run_command` honours claims (tools.rs).

use super::claims::{pick_local, ttl_from, Caller, LocalCandidate, Use};
use super::rpc::{tool_error, tool_text};
use super::tools::{local_tier, tier_for};
use super::{claims_changed, log_call, McpShared, Tier, APPROVAL_TIMEOUT};
use crate::AppState;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tauri::Emitter;

/// What acquire_local's new tab is called (also the Agents panel's + New tabs).
pub const AGENT_TAB_TITLE: &str = "local · Claude";
/// A local tab the user typed in this recently is never handed to an agent.
const RECENT_INPUT: Duration = Duration::from_secs(120);
/// Opening a tab and starting its shell.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);

pub fn is_claim_tool(name: &str) -> bool {
    matches!(name, "claim_session" | "release_session" | "acquire_local")
}

pub fn specs() -> Vec<Value> {
    let s = |props: Value, required: Value| json!({ "type": "object", "properties": props, "required": required });
    vec![
        json!({ "name": "claim_session", "description": "Mark a session as in use by you, so the user sees it (a bar on the tab, ⚙ in its title) and their typing doesn't mix with your commands; other MCP clients can't use it meanwhile. Gated like run_command (the user is asked once at exec-approve). While you hold it, run_command there skips the 'user is typing' guard. Held until release_session, your disconnect, the tab closing, the user taking it back (your next call then fails with 'session reclaimed by user'), or ttl_s (default 1800, 60–86400) without any call on it. Without a claim, run_command claims the session for the one command only.",
            "inputSchema": s(json!({ "session": { "type": "string" }, "label": { "type": "string", "description": "What you are doing, shown on the tab's bar (e.g. 'upgrade nginx')." }, "ttl_s": { "type": "integer" } }), json!(["session"])) }),
        json!({ "name": "release_session", "description": "Release a session you claimed (claim_session / acquire_local).",
            "inputSchema": s(json!({ "session": { "type": "string" } }), json!(["session"])) }),
        json!({ "name": "acquire_local", "description": "Get a local shell of your own, claimed for you: a free local tab opened earlier for an agent, or a new one (titled 'local · Claude'). Never a tab the user opened, so you never type into theirs. Gated by the Local tab tier (Settings → MCP): read refuses, exec-approve asks once. Returns { session, opened, shell, cwd }.",
            "inputSchema": s(json!({ "shell": { "type": "string", "description": "e.g. bash, zsh, pwsh, powershell; default: the app's default shell." }, "cwd": { "type": "string" }, "label": { "type": "string" }, "ttl_s": { "type": "integer" } }), json!([])) }),
    ]
}

fn now_ms() -> u64 {
    crate::agents::live::now_ms()
}

/// A once-only approval (no "always"): the dialog shows `what`.
pub(super) async fn ask_once(
    state: &AppState,
    mcp: &McpShared,
    tool: &str,
    session: &str,
    what: &str,
) -> bool {
    let id = uuid::Uuid::new_v4().to_string();
    let rx = mcp.expect(&id).await;
    let _ = state.sessions.app().emit(
        "mcp:approve",
        json!({ "req_id": id, "tool": tool, "session": session, "command": what, "once": true }),
    );
    crate::session::wake_ui();
    match tokio::time::timeout(APPROVAL_TIMEOUT, rx).await {
        Ok(Ok(v)) => v.get("decision").and_then(|d| d.as_str()) == Some("approve"),
        _ => {
            mcp.cancel(&id).await;
            false
        }
    }
}

pub async fn call(
    state: &AppState,
    mcp: &McpShared,
    caller: &Caller,
    name: &str,
    args: Value,
) -> Value {
    let started = Instant::now();
    let session = args
        .get("session")
        .and_then(Value::as_str)
        .map(str::to_string);
    let label = args
        .get("label")
        .and_then(Value::as_str)
        .map(str::to_string);
    let r = match name {
        "claim_session" => claim(state, mcp, caller, session.as_deref(), label, &args).await,
        "release_session" => release(state, mcp, caller, session.as_deref()),
        _ => acquire(state, mcp, caller, label, &args).await,
    };
    let (tier, decision, result) = r;
    let subject = label_subject(name, &args);
    let sess = result
        .as_ref()
        .ok()
        .and_then(|v| v.get("session"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or(session);
    log_call(
        state,
        name,
        sess.as_deref(),
        tier,
        decision,
        result.is_ok(),
        None,
        started.elapsed().as_millis(),
        subject.as_deref(),
        result.as_ref().err().map(String::as_str),
    )
    .await;
    match result {
        Ok(v) => tool_text(&v),
        Err(e) => tool_error(&e),
    }
}

fn label_subject(name: &str, args: &Value) -> Option<String> {
    let l = args.get("label").and_then(Value::as_str);
    match name {
        "acquire_local" => Some(format!(
            "local{}{}",
            args.get("shell")
                .and_then(Value::as_str)
                .map(|s| format!(" {s}"))
                .unwrap_or_default(),
            l.map(|l| format!(" · {l}")).unwrap_or_default()
        )),
        _ => l.map(str::to_string),
    }
}

type Outcome = (Tier, &'static str, Result<Value, String>);

async fn claim(
    state: &AppState,
    mcp: &McpShared,
    caller: &Caller,
    session: Option<&str>,
    label: Option<String>,
    args: &Value,
) -> Outcome {
    let tier = tier_for(state, session).await;
    let Some(session) = session else {
        return (tier, "allow", Err("session is required".into()));
    };
    let Some(info) = state.sessions.info(session).await else {
        return (tier, "allow", Err(format!("no session {session}")));
    };
    if crate::desktop::is_desktop(&info.kind) {
        return (tier, "allow", Err("desktop sessions are not claimed: desktop_* control is granted by the user per tab".into()));
    }
    let mine = mcp.claims.check(session, &caller.id) == Use::Mine;
    if let Use::Other(v) = mcp.claims.check(session, &caller.id) {
        return (
            tier,
            "allow",
            Err(format!(
                "session is in use by {}; use acquire_local for a shell of your own",
                v.client
            )),
        );
    }
    let decision = match tier {
        Tier::Read => {
            return (
                tier,
                "deny",
                Err("permission denied: tier 'read' does not allow claim_session".into()),
            );
        }
        Tier::ExecApprove if !mine => {
            let what = format!(
                "Allow {} to take over {}{}?",
                caller.name,
                info.title,
                label
                    .as_deref()
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default()
            );
            if !ask_once(state, mcp, "claim_session", session, &what).await {
                return (
                    tier,
                    "denied",
                    Err(
                        "denied by the user (or approval timed out — the session was not claimed)"
                            .into(),
                    ),
                );
            }
            "approved"
        }
        _ => "allow",
    };
    let ttl = ttl_from(args.get("ttl_s").and_then(Value::as_u64));
    let r = mcp
        .claims
        .claim(session, caller, label, ttl, false, Instant::now(), now_ms())
        .map(|v| {
            json!({ "session": session, "title": info.title, "claimed_by": v.claimed_by(), "ttl_s": ttl.as_secs() })
        });
    if r.is_ok() {
        claims_changed(state.sessions.app(), mcp);
    }
    (tier, decision, r)
}

fn release(state: &AppState, mcp: &McpShared, caller: &Caller, session: Option<&str>) -> Outcome {
    let Some(session) = session else {
        return (Tier::Read, "allow", Err("session is required".into()));
    };
    let released = mcp.claims.release(session, &caller.id);
    if released {
        claims_changed(state.sessions.app(), mcp);
    }
    (
        Tier::Read,
        "allow",
        Ok(json!({ "session": session, "released": released })),
    )
}

async fn acquire(
    state: &AppState,
    mcp: &McpShared,
    caller: &Caller,
    label: Option<String>,
    args: &Value,
) -> Outcome {
    let local_default = Tier::parse(&state.profile.read().unwrap().local.mcp_tier);
    let tier = local_tier(None, false, local_default);
    let shell = args
        .get("shell")
        .and_then(Value::as_str)
        .map(str::to_string);
    let cwd = args.get("cwd").and_then(Value::as_str).map(str::to_string);
    let decision = match tier {
        Tier::Read => {
            return (tier, "deny", Err("permission denied: the Local tab tier is 'read' (Settings → MCP → Local tab tier), so acquire_local is refused".into()));
        }
        Tier::ExecApprove => {
            let what = format!(
                "Allow {} to use a local shell of its own (a '{AGENT_TAB_TITLE}' tab{})?",
                caller.name,
                shell
                    .as_deref()
                    .map(|s| format!(", {s}"))
                    .unwrap_or_default()
            );
            if !ask_once(state, mcp, "acquire_local", "", &what).await {
                return (
                    tier,
                    "denied",
                    Err("denied by the user (or approval timed out — no shell was opened)".into()),
                );
            }
            "approved"
        }
        Tier::Trusted => "allow",
    };
    // A free agent tab first: never a tab the user opened, never one typed in lately.
    let mut cands = Vec::new();
    for info in state.sessions.list().await {
        if info.kind != "local" || info.admin {
            continue;
        }
        cands.push(LocalCandidate {
            agent_tab: mcp.claims.is_agent_tab(&info.id),
            recent_input: state.sessions.typed_recently(&info.id, RECENT_INPUT).await,
            claimed: mcp.claims.view(&info.id).is_some(),
            shell: info.shell.clone(),
            session: info.id,
        });
    }
    let (session, opened) = match pick_local(&cands, shell.as_deref()) {
        Some(s) => (s, false),
        None => {
            let payload = json!({ "shell": shell, "cwd": cwd, "title": AGENT_TAB_TITLE });
            match super::tools::ask_frontend_for(
                state,
                mcp,
                "mcp:open_local",
                payload,
                OPEN_TIMEOUT,
            )
            .await
            {
                Ok(v) => match v.get("session").and_then(Value::as_str) {
                    Some(s) => (s.to_string(), true),
                    None => {
                        let why = v
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("the app did not open a tab");
                        return (
                            tier,
                            decision,
                            Err(format!("could not open a local tab: {why}")),
                        );
                    }
                },
                Err(e) => {
                    return (
                        tier,
                        decision,
                        Err(format!("could not open a local tab: {e}")),
                    )
                }
            }
        }
    };
    mcp.claims.mark_agent_tab(&session);
    let ttl = ttl_from(args.get("ttl_s").and_then(Value::as_u64));
    let r = mcp.claims.claim(
        &session,
        caller,
        label,
        ttl,
        false,
        Instant::now(),
        now_ms(),
    );
    claims_changed(state.sessions.app(), mcp);
    let info = state.sessions.info(&session).await;
    let r = r.map(|v| {
        json!({
            "session": session, "opened": opened,
            "title": info.as_ref().map(|i| i.title.clone()),
            "shell": info.as_ref().and_then(|i| i.shell.clone()),
            "cwd": info.as_ref().and_then(|i| i.cwd.clone()),
            "claimed_by": v.claimed_by(),
        })
    });
    (tier, decision, r)
}

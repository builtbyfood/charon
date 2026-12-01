//! MCP port-forward tools (Round 6): `list_forwards` (read), `open_forward` /
//! `close_forward` (gated like run_command: exec-approve asks, trusted runs).
//! A forward that exposes something (any remote `-R` forward, or a bind other
//! than loopback) asks every time, even at trusted, and "always for this
//! session" does not cover it. Forwards opened here are ad-hoc: not saved, gone
//! with the session.

use super::rpc::{tool_error, tool_text};
use super::tools::{approved, tier_for};
use super::{gate, log_call, Decision, McpShared, Tier, ToolKind, APPROVAL_TIMEOUT};
use crate::forwards::{self, Forward, Kind};
use crate::AppState;
use serde_json::{json, Value};
use tauri::Emitter;

pub fn is_forward_tool(name: &str) -> bool {
    matches!(name, "list_forwards" | "open_forward" | "close_forward")
}

pub fn specs() -> Vec<Value> {
    let s = |props: Value, required: Value| json!({ "type": "object", "properties": props, "required": required });
    vec![
        json!({ "name": "list_forwards", "description": "List an SSH session's port forwards: kind (local -L, remote -R, dynamic -D SOCKS5), the mapping, state (stopped/starting/up/error), active connections, bytes each way.",
          "inputSchema": s(json!({ "session": { "type": "string" } }), json!(["session"])) }),
        json!({ "name": "open_forward", "description": "Open a port forward on an SSH session (not saved; ends with the session). kind local: this machine listens on bind:port and connections go to host:host_port as seen from the server. remote: the server listens and connections come back to host:host_port on this machine. dynamic: a SOCKS5 proxy on bind:port (names resolved by the server). Give either `spec` in ssh syntax (local/remote `[bind:]port:host:hostport`, dynamic `[bind:]port`) or the fields. bind defaults to 127.0.0.1. Gated like run_command; remote forwards and any non-loopback bind always ask the user.",
          "inputSchema": s(json!({ "session": { "type": "string" }, "kind": { "type": "string", "enum": ["local", "remote", "dynamic"] }, "spec": { "type": "string" },
            "bind": { "type": "string" }, "port": { "type": "integer" }, "host": { "type": "string" }, "host_port": { "type": "integer" } }), json!(["session", "kind"])) }),
        json!({ "name": "close_forward", "description": "Close a port forward by id (from list_forwards / open_forward). A saved forward is stopped; one opened ad hoc is removed.",
          "inputSchema": s(json!({ "session": { "type": "string" }, "id": { "type": "string" } }), json!(["session", "id"])) }),
    ]
}

/// How a call is gated.
#[derive(Debug, PartialEq, Eq)]
pub enum Gate {
    Allow,
    /// Ask the user; `once` = every time, no "always for this session".
    Ask {
        once: bool,
    },
    Deny,
}

pub fn decide(tool: &str, tier: Tier, exposes: bool) -> Gate {
    if tool == "list_forwards" {
        return Gate::Allow;
    }
    let exposing = tool == "open_forward" && exposes;
    match gate(ToolKind::Exec, tier) {
        Decision::Deny => Gate::Deny,
        Decision::NeedApproval => Gate::Ask { once: exposing },
        Decision::Allow if exposing => Gate::Ask { once: true },
        Decision::Allow => Gate::Allow,
    }
}

/// The forward an `open_forward` call describes.
pub fn forward_from(args: &Value) -> Result<Forward, String> {
    let kind = match args.get("kind").and_then(Value::as_str) {
        Some("local") => Kind::Local,
        Some("remote") => Kind::Remote,
        Some("dynamic") => Kind::Dynamic,
        k => return Err(format!("kind must be local, remote or dynamic (got {k:?})")),
    };
    let mut f = match args
        .get("spec")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        Some(spec) => forwards::parse_spec(kind, spec)?,
        None => {
            let port = |k: &str| -> Result<u16, String> {
                match args.get(k).and_then(Value::as_u64) {
                    None => Ok(0),
                    Some(n) => u16::try_from(n).map_err(|_| format!("{k} {n} is not a port")),
                }
            };
            Forward {
                id: forwards::new_id(),
                kind,
                bind: args
                    .get("bind")
                    .and_then(Value::as_str)
                    .filter(|b| !b.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(forwards::loopback),
                port: port("port")?,
                host: args
                    .get("host")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                host_port: port("host_port")?,
                auto: false,
            }
        }
    };
    f.auto = false;
    forwards::check(&f)?;
    Ok(f)
}

async fn ask_once(state: &AppState, mcp: &McpShared, session: &str, what: &str) -> bool {
    let id = uuid::Uuid::new_v4().to_string();
    let rx = mcp.expect(&id).await;
    let _ = state.sessions.app().emit(
        "mcp:approve",
        json!({ "req_id": id, "tool": "open_forward", "session": session, "command": what, "once": true }),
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

pub async fn call(state: &AppState, mcp: &McpShared, name: &str, args: Value) -> Value {
    let started = std::time::Instant::now();
    let session = args
        .get("session")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let tier = tier_for(state, Some(&session)).await;
    let fwd = if name == "open_forward" {
        match forward_from(&args) {
            Ok(f) => Some(f),
            Err(e) => return tool_error(&e),
        }
    } else {
        None
    };
    let subject = match (&fwd, name) {
        (Some(f), _) => Some(forwards::label(f)),
        (None, "close_forward") => args
            .get("id")
            .and_then(Value::as_str)
            .map(|i| format!("close {i}")),
        _ => None,
    };
    let log = |decision: &'static str, ok: bool, error: Option<String>| {
        let (subject, session) = (subject.clone(), session.clone());
        async move {
            log_call(
                state,
                name,
                Some(&session),
                tier,
                decision,
                ok,
                None,
                started.elapsed().as_millis(),
                subject.as_deref(),
                error.as_deref(),
            )
            .await
        }
    };
    let exposes = fwd.as_ref().is_some_and(forwards::exposes);
    let decision = match decide(name, tier, exposes) {
        Gate::Deny => {
            let why = format!(
                "permission denied: tier '{}' does not allow {name}",
                tier.as_str()
            );
            log("deny", false, Some(why.clone())).await;
            return tool_error(&why);
        }
        Gate::Allow => "allow",
        Gate::Ask { once } => {
            let what = match &fwd {
                Some(f) if exposes => format!(
                    "open forward {} (exposes it: {})",
                    forwards::label(f),
                    if f.kind == Kind::Remote {
                        "the server listens"
                    } else {
                        "not loopback"
                    }
                ),
                Some(f) => format!("open forward {}", forwards::label(f)),
                None => subject.clone().unwrap_or_else(|| name.to_string()),
            };
            let ok = if once {
                ask_once(state, mcp, &session, &what).await
            } else {
                approved(state, mcp, name, &session, &what).await.0
            };
            if !ok {
                log("denied", false, None).await;
                return tool_error(
                    "denied by the user (or approval timed out — nothing was opened)",
                );
            }
            "approved"
        }
    };
    let result: Result<Value, String> = match name {
        "list_forwards" => Ok(json!(state.forwards.list(&session))),
        "open_forward" => state
            .forwards
            .add_adhoc(&session, fwd.unwrap())
            .map(|s| json!(s)),
        _ => {
            let id = args.get("id").and_then(Value::as_str).unwrap_or("");
            let adhoc = state
                .forwards
                .list(&session)
                .into_iter()
                .find(|r| r.forward.id == id)
                .map(|r| r.adhoc);
            match adhoc {
                None => Err(format!("no forward {id} on this session")),
                Some(true) => state
                    .forwards
                    .remove(&session, id)
                    .map(|_| json!({ "closed": id, "removed": true })),
                Some(false) => state
                    .forwards
                    .stop(&session, id)
                    .map(|_| json!({ "closed": id, "removed": false })),
            }
        }
    };
    log(decision, result.is_ok(), result.as_ref().err().cloned()).await;
    match result {
        Ok(v) => tool_text(&v),
        Err(e) => tool_error(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposing_forwards_always_ask_and_read_denies() {
        use Gate::*;
        assert_eq!(decide("list_forwards", Tier::Read, false), Allow);
        assert_eq!(decide("open_forward", Tier::Read, false), Deny);
        assert_eq!(
            decide("open_forward", Tier::ExecApprove, false),
            Ask { once: false }
        );
        assert_eq!(
            decide("open_forward", Tier::ExecApprove, true),
            Ask { once: true }
        );
        assert_eq!(decide("open_forward", Tier::Trusted, false), Allow);
        assert_eq!(
            decide("open_forward", Tier::Trusted, true),
            Ask { once: true },
            "even at trusted"
        );
        assert_eq!(decide("close_forward", Tier::Trusted, true), Allow);
        assert_eq!(
            decide("close_forward", Tier::ExecApprove, false),
            Ask { once: false }
        );
    }

    #[test]
    fn open_forward_takes_a_spec_or_fields() {
        let f = forward_from(&json!({ "kind": "local", "spec": "8443:morpheus:443" })).unwrap();
        assert_eq!(
            (f.port, f.host.as_str(), f.host_port, f.auto),
            (8443, "morpheus", 443, false)
        );
        let f = forward_from(
            &json!({ "kind": "remote", "port": 2222, "host": "127.0.0.1", "host_port": 22 }),
        )
        .unwrap();
        assert_eq!((f.kind, f.bind.as_str()), (Kind::Remote, "127.0.0.1"));
        assert!(forwards::exposes(&f));
        let f =
            forward_from(&json!({ "kind": "dynamic", "port": 1080, "bind": "0.0.0.0" })).unwrap();
        assert!(forwards::exposes(&f));
        assert!(
            forward_from(&json!({ "kind": "local", "port": 8443 })).is_err(),
            "no target"
        );
        assert!(forward_from(&json!({ "kind": "x" })).is_err());
        assert!(forward_from(
            &json!({ "kind": "local", "port": 70000, "host": "h", "host_port": 1 })
        )
        .is_err());
    }
}

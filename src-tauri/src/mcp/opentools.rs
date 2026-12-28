//! `open_connection` and `close_connection`: an agent opens the tab of a saved iLO
//! connection. It names the connection and nothing else; address, user and password come
//! from the saved connection and the vault, and never go back to the agent.
//!
//! Prompts (certificate, jump host key, login, console in use) stay with the user in the
//! tab; the agent only hears what the tab waits for. The rules about tabs are in
//! `desktop/tabs.rs`; `Host` is the app, so the tests run without it.

use super::claims::Caller;
use super::rpc::{tool_error, tool_text};
use super::{gate, log_call, Decision, McpShared, Tier, ToolKind};
use crate::desktop::tabs::{Plan, State, Tab, Tabs, MAX_PER_CLIENT};
use crate::AppState;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

const DEFAULT_WAIT_S: u64 = 20;
const MAX_WAIT_S: u64 = 60;
/// The bar's text after the client's name.
const LABEL: &str = "opened this tab";

pub fn is_open_tool(name: &str) -> bool {
    matches!(name, "open_connection" | "close_connection")
}

pub fn specs() -> Vec<Value> {
    vec![
        json!({ "name": "open_connection", "description": "Open a saved iLO connection (kind ilo in list_connections) in a tab of the app, and wait until it is connected or needs the user. Give only its id; address, user and password come from the saved connection. If a tab shows it already, that session is returned and nothing is opened. Tier of the connection: read refuses, exec-approve asks the user each time a tab is opened or connected again, trusted opens at once. Returns { session, connection, name, state, waits_for, reason, already_open }. state: connected (use the desktop_* tools on session; control is still asked for separately) | connecting (not ready within wait_s; call again) | waiting_for_user with waits_for certificate / jump_host_key / login (the user answers in the tab, you can't; tell them, then call again to wait on) | in_use (someone else has the console; only the user can take it over) | disconnected (see reason). A tab the user disconnected is not opened, and a refused login is not repeated. At most 4 open connections a client.",
            "inputSchema": { "type": "object", "additionalProperties": false, "properties": {
                "connection": { "type": "string", "description": "The id of an ilo connection from list_connections." },
                "wait_s": { "type": "integer", "description": "How long to wait for it, 0-60 seconds (default 20)." } }, "required": ["connection"] } }),
        json!({ "name": "close_connection", "description": "Disconnect a session you opened with open_connection. The iLO session is logged out and the tab stays, disconnected; open_connection opens it again. Refused for tabs the user or another client opened, or that the user took back. Returns { session, state, logged_out }.",
            "inputSchema": { "type": "object", "additionalProperties": false, "properties": { "session": { "type": "string" } }, "required": ["session"] } }),
    ]
}

pub struct Node {
    pub name: String,
    pub kind: String,
    pub tier: Tier,
}

/// What the tools need of the app.
#[async_trait]
pub trait Host: Sync {
    async fn node(&self, id: &str) -> Option<Node>;
    /// The approval dialog, once only: true = approved.
    async fn ask(&self, what: &str) -> bool;
    /// Show a new tab without giving it the keyboard, or connect an agent's own again.
    async fn show(&self, session: &str, connection: &str, again: bool) -> Result<(), String>;
    /// The tab's Disconnect. Ok(false) = the iLO did not confirm the logout.
    async fn end(&self, session: &str) -> Result<bool, String>;
    /// The violet bar on the tab, on or off.
    fn mark(&self, session: &str, on: bool);
}

pub struct Outcome {
    pub tier: Tier,
    pub decision: &'static str,
    pub session: Option<String>,
    pub result: Result<Value, String>,
}

/// Only these arguments, whatever a client sends. The values are not repeated.
fn only(args: &Value, allowed: &[&str]) -> Result<(), String> {
    let extra = args
        .as_object()
        .is_some_and(|o| o.keys().any(|k| !allowed.contains(&k.as_str())));
    if extra {
        return Err(format!(
            "only {} may be given; address, user and password come from the saved connection",
            allowed.join(" and ")
        ));
    }
    Ok(())
}

pub async fn open(
    host: &dyn Host,
    tabs: &Tabs,
    dialogs: &tokio::sync::Mutex<()>,
    caller: &Caller,
    args: &Value,
) -> Outcome {
    let mut out = Outcome {
        tier: Tier::Read,
        decision: "allow",
        session: None,
        result: Ok(Value::Null),
    };
    out.result = open_steps(host, tabs, dialogs, caller, args, &mut out).await;
    out
}

async fn open_steps(
    host: &dyn Host,
    tabs: &Tabs,
    dialogs: &tokio::sync::Mutex<()>,
    caller: &Caller,
    args: &Value,
    out: &mut Outcome,
) -> Result<Value, String> {
    only(args, &["connection", "wait_s"])?;
    let id = args
        .get("connection")
        .and_then(Value::as_str)
        .ok_or("connection is required: an id from list_connections")?;
    let wait = match args.get("wait_s") {
        None | Some(Value::Null) => DEFAULT_WAIT_S,
        Some(v) => v
            .as_u64()
            .ok_or("wait_s is a number of seconds, 0 to 60")?
            .min(MAX_WAIT_S),
    };
    let wait = Duration::from_secs(wait);
    let node = host
        .node(id)
        .await
        .ok_or("no saved connection has this id (see list_connections)")?;
    if node.kind != "ilo" {
        return Err(format!(
            "this is a saved {} entry; open_connection opens iLO connections only (kind ilo)",
            node.kind
        ));
    }
    out.tier = node.tier;
    let how = gate(ToolKind::Exec, node.tier);
    if how == Decision::Deny {
        out.decision = "deny";
        return Err("permission denied: tier 'read' does not allow open_connection".into());
    }

    let (session, was) = match refuse(tabs.plan(id, &caller.id))? {
        Plan::Existing(s) => {
            let was = tabs.get(&s).map(|t| t.state);
            (s, was)
        }
        _ => {
            if how == Decision::NeedApproval {
                // One dialog at a time: a second would replace the first on screen.
                let _one = dialogs.lock().await;
                let what = format!(
                    "Allow {} to open the iLO console \"{}\"?",
                    caller.name, node.name
                );
                if !host.ask(&what).await {
                    out.decision = "denied";
                    return Err(
                        "denied by the user (or the approval timed out); nothing was opened".into(),
                    );
                }
                out.decision = "approved";
            }
            // Decided again: the user may have opened or disconnected it meanwhile.
            match refuse(tabs.commit(id, &caller.id))? {
                Plan::Existing(s) => {
                    let was = tabs.get(&s).map(|t| t.state);
                    (s, was)
                }
                p @ (Plan::New(_) | Plan::Again(_)) => {
                    let again = matches!(p, Plan::Again(_));
                    let (Plan::New(s) | Plan::Again(s)) = p else {
                        unreachable!()
                    };
                    out.session = Some(s.clone());
                    host.mark(&s, true);
                    if let Err(e) = host.show(&s, id, again).await {
                        host.mark(&s, false);
                        if again {
                            tabs.disconnected(&s, crate::desktop::tabs::By::Agent);
                        } else {
                            tabs.remove(&s);
                        }
                        return Err(format!("the tab could not be opened: {e}"));
                    }
                    let tab = tabs.settled(&s, None, wait).await;
                    return answer(tab, &s, id, &node.name, false);
                }
                _ => return Err("the tab could not be opened".into()),
            }
        }
    };
    out.session = Some(session.clone());
    let tab = tabs.settled(&session, was, wait).await;
    answer(tab, &session, id, &node.name, true)
}

/// The plans that end the call.
fn refuse(p: Plan) -> Result<Plan, String> {
    Err(match p {
        Plan::UserOff => "the user disconnected this connection's tab, so it is not opened. Only the user can connect it again (Reconnect in the tab)".into(),
        Plan::LoginRefused => "the iLO refused this connection's saved login before, and it is not tried again: the user has to correct it and connect once".into(),
        Plan::TooMany => format!(
            "you have {MAX_PER_CLIENT} connections open, the most a client may have; close one with close_connection"
        ),
        p => return Ok(p),
    })
}

fn answer(
    tab: Option<Tab>,
    session: &str,
    connection: &str,
    name: &str,
    already_open: bool,
) -> Result<Value, String> {
    let tab = tab.ok_or("the user closed the tab")?;
    if tab.off.is_some() {
        return Err(
            "the tab was disconnected meanwhile; only the user can connect it again".into(),
        );
    }
    let (state, waits_for) = tab.state.words();
    Ok(json!({
        "session": session, "connection": connection, "name": name,
        "state": state, "waits_for": waits_for,
        "reason": reason(tab.state, tab.code.as_deref()),
        "already_open": already_open,
    }))
}

/// Fixed texts by code: the tab's own can name hosts and credentials.
fn reason(state: State, code: Option<&str>) -> Option<&'static str> {
    match (state, code) {
        (State::Login, Some("wrong_password")) => {
            Some("the iLO refused the saved user name or password; it is not tried again")
        }
        (State::Login, _) => Some("no usable login is saved for this connection"),
        (State::Closed, Some("no_licence")) => {
            Some("this iLO's licence does not include the remote console")
        }
        (State::Closed, Some("no_privilege")) => {
            Some("this iLO account does not have the Remote Console privilege")
        }
        (State::Closed, Some("session_ended")) => {
            Some("the iLO ended Charon's sign-in, so the console closed")
        }
        (State::Closed, Some("ended_unclear")) => Some(
            "the iLO closed the console: Charon's sign-in ended, or the account does not have the Remote Console privilege",
        ),
        (State::Closed, Some("console_disabled")) => {
            Some("the remote console is turned off in this iLO's settings")
        }
        (State::Closed, Some("too_many_sessions")) => Some("the iLO has no free session"),
        (State::Closed, Some("page_failed")) => {
            Some("the iLO's console page did not work in Charon")
        }
        (State::Closed, Some("other_format")) => {
            Some("this iLO's console speaks in a way Charon doesn't know")
        }
        (State::Closed, _) => Some("the connection failed or ended; the tab shows the user why"),
        _ => None,
    }
}

pub async fn close(host: &dyn Host, tabs: &Tabs, caller: &Caller, args: &Value) -> Outcome {
    let session = args.get("session").and_then(Value::as_str);
    let tab = session.and_then(|s| tabs.get(s));
    let mut out = Outcome {
        tier: Tier::Read,
        decision: "allow",
        session: session.map(str::to_string),
        result: Ok(Value::Null),
    };
    if let Some(n) = tab.as_ref().and_then(|t| t.node.as_deref()) {
        out.tier = host.node(n).await.map_or(Tier::Read, |n| n.tier);
    }
    out.result = async {
        only(args, &["session"])?;
        let session = session.ok_or("session is required")?;
        if tab.is_none_or(|t| t.opener.as_deref() != Some(caller.id.as_str())) {
            return Err("this is not a tab you opened with open_connection (or the user took it back), so it is not closed".to_string());
        }
        let logged_out = match tabs.get(session).and_then(|t| t.off) {
            Some(_) => true,
            None => host.end(session).await?,
        };
        host.mark(session, false);
        let mut v = json!({ "session": session, "state": "disconnected", "logged_out": logged_out });
        if !logged_out {
            v["note"] = "the iLO did not confirm the logout; its session may stay open until the iLO's own time limit".into();
        }
        Ok(v)
    }
    .await;
    out
}

// ------------------------------------------------------------------ the app

struct App<'a> {
    state: &'a AppState,
    mcp: &'a McpShared,
    caller: &'a Caller,
}

#[async_trait]
impl Host for App<'_> {
    async fn node(&self, id: &str) -> Option<Node> {
        let default = Tier::parse(&self.state.profile.read().unwrap().mcp.default_tier);
        let store = self.state.store.lock().await;
        let n = store.get(id).ok().flatten()?;
        let tier = store.effective(id).ok()?.mcp_tier;
        Some(Node {
            name: n.name,
            kind: n.kind.word().to_string(),
            tier: tier.map_or(default, |t| Tier::parse(&t)),
        })
    }

    async fn ask(&self, what: &str) -> bool {
        super::claimtools::ask_once(self.state, self.mcp, "open_connection", "", what).await
    }

    async fn show(&self, session: &str, connection: &str, again: bool) -> Result<(), String> {
        let (event, payload) = if again {
            let p = json!({ "session": session, "op": "reconnect" });
            ("mcp:desktop", p)
        } else {
            let p = json!({ "session": session, "node_id": connection });
            ("mcp:open_desktop", p)
        };
        self.request(event, payload).await.map(|_| ())
    }

    async fn end(&self, session: &str) -> Result<bool, String> {
        let p = json!({ "session": session, "op": "disconnect" });
        let r = self.request("mcp:desktop", p).await?;
        Ok(r["logged_out"].as_bool().unwrap_or(false))
    }

    fn mark(&self, session: &str, on: bool) {
        let claims = &self.mcp.claims;
        if on {
            let ttl = super::claims::ttl_from(Some(super::claims::MAX_TTL_S));
            let now = crate::agents::live::now_ms();
            let label = Some(LABEL.to_string());
            let _ = claims.claim(session, self.caller, label, ttl, false, Instant::now(), now);
        } else {
            claims.release(session, &self.caller.id);
        }
        super::claims_changed(self.state.sessions.app(), self.mcp);
    }
}

impl App<'_> {
    async fn request(&self, event: &str, payload: Value) -> Result<Value, String> {
        let limit = super::BRIDGE_TIMEOUT;
        let r = super::tools::ask_frontend_for(self.state, self.mcp, event, payload, limit).await?;
        if r["ok"].as_bool() == Some(true) {
            return Ok(r);
        }
        // The app's own words, which never name a host or a credential here.
        Err(r["error"]
            .as_str()
            .unwrap_or("the app did not do it")
            .into())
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
    let app = App { state, mcp, caller };
    let out = match name {
        "open_connection" => open(&app, &mcp.tabs, &mcp.open_dialogs, caller, &args).await,
        _ => close(&app, &mcp.tabs, caller, &args).await,
    };
    log_call(
        state,
        name,
        out.session.as_deref(),
        out.tier,
        out.decision,
        out.result.is_ok(),
        None,
        started.elapsed().as_millis(),
        subject(name, &args).as_deref(),
        out.result.as_ref().err().map(String::as_str),
    )
    .await;
    match out.result {
        Ok(v) => tool_text(&v),
        Err(e) => tool_error(&e),
    }
}

/// For the log and the activity bar: the connection's id, if it looks like one, so that
/// nothing else an agent puts there is written down.
pub fn subject(name: &str, args: &Value) -> Option<String> {
    let id = args.get("connection")?.as_str()?;
    (name == "open_connection" && uuid::Uuid::parse_str(id).is_ok()).then(|| id.to_string())
}

#[cfg(test)]
#[path = "opentools_tests.rs"]
mod tests;

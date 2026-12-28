//! MCP desktop tools (R4-5) on RDP/VNC and iLO sessions. The tab that owns the session
//! does the work (`mcp:desktop` → DesktopPane or ConsolePane, answered with `mcp_answer`); this
//! side gates, grants and logs.
//!
//! Control (`desktop_click` … `desktop_key`) is granted per session, not per
//! action: at exec-approve the first call asks the user for 10 min / 1 h / this
//! session; at trusted it is granted on first use. Either way the tab shows the
//! AGENT CONTROL banner with Revoke. Some key combos ask every time
//! (`desktop::always_asks`). The log gets coordinates and key names, never the
//! typed text (its length only); screenshots are never written anywhere.

use super::rpc::tool_error;
use super::tools::{ask_frontend_for, subject, tier_for};
use super::{log_call, McpShared, Tier, APPROVAL_TIMEOUT, BRIDGE_TIMEOUT};
use crate::desktop::{always_asks, parse_combo, screenshot_scale, GrantLen};
use crate::AppState;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tauri::Emitter;

pub fn is_desktop_tool(name: &str) -> bool {
    name.starts_with("desktop_")
}

pub fn is_control(name: &str) -> bool {
    matches!(
        name,
        "desktop_click" | "desktop_move" | "desktop_scroll" | "desktop_type" | "desktop_key"
    )
}

pub fn specs() -> Vec<Value> {
    let s = |props: Value, required: Value| json!({ "type": "object", "properties": props, "required": required });
    let sess = json!({ "type": "string", "description": "an rdp, vnc or ilo session id from list_sessions" });
    vec![
        json!({ "name": "desktop_screenshot", "description": "PNG of an RDP/VNC session's desktop or an iLO console (the server's own screen, also in firmware and boot menus). `scale` 0.25–1.0 (default 0.5) shrinks the image to save tokens; the text part gives the desktop size and frame_age_ms (how long since the client last drew; a large value after an action means the picture may be stale). Coordinates for the other desktop tools are always full-size desktop pixels.",
          "inputSchema": s(json!({ "session": sess, "scale": { "type": "number" } }), json!(["session"])) }),
        json!({ "name": "desktop_info", "description": "Desktop size (as drawn now), the tab's view scale, last pointer position, connection state, frame_age_ms / page_visible, the session's tier, whether control is granted right now (control), whether a grant dialog is open (approval_pending), and what the next control call will do (control_note).",
          "inputSchema": s(json!({ "session": sess }), json!(["session"])) }),
        json!({ "name": "desktop_click", "description": "Click at desktop pixel x,y. button: left (default) | right | middle; double: true for a double click. Needs control (see desktop_info).",
          "inputSchema": s(json!({ "session": sess, "x": { "type": "integer" }, "y": { "type": "integer" }, "button": { "type": "string", "enum": ["left", "right", "middle"] }, "double": { "type": "boolean" } }), json!(["session", "x", "y"])) }),
        json!({ "name": "desktop_move", "description": "Move the pointer to desktop pixel x,y. Needs control.",
          "inputSchema": s(json!({ "session": sess, "x": { "type": "integer" }, "y": { "type": "integer" } }), json!(["session", "x", "y"])) }),
        json!({ "name": "desktop_scroll", "description": "Scroll the wheel at x,y: dy > 0 scrolls down, < 0 up, in notches. Needs control.",
          "inputSchema": s(json!({ "session": sess, "x": { "type": "integer" }, "y": { "type": "integer" }, "dy": { "type": "integer" } }), json!(["session", "x", "y", "dy"])) }),
        json!({ "name": "desktop_type", "description": "Type text (unicode) into whatever has focus. Use desktop_key for Enter, Tab, shortcuts. On an ilo session it is typed key by key (about 20 a second, at most 2000 characters a call, only characters of the connection's keyboard layout; a line break presses Enter). Needs control.",
          "inputSchema": s(json!({ "session": sess, "text": { "type": "string" } }), json!(["session", "text"])) }),
        json!({ "name": "desktop_key", "description": "Press a key or combo: enter, esc, tab, f5, win+r, ctrl+shift+esc, alt+tab… Modifiers ctrl alt shift win, one other key. ctrl+alt+del, win+l, alt+f4 and power keys ask the user every time. Needs control.",
          "inputSchema": s(json!({ "session": sess, "combo": { "type": "string" } }), json!(["session", "combo"])) }),
        json!({ "name": "desktop_wait_idle", "description": "Wait until the desktop has not changed for 500 ms (or timeout_s, default 10, max 120). Use between actions and screenshots. frames_seen = 0 means no frames arrived at all (nothing changed, or the client is not getting updates; see note), not that the work finished.",
          "inputSchema": s(json!({ "session": sess, "timeout_s": { "type": "integer" } }), json!(["session"])) }),
    ]
}

/// What the log line says a desktop call did: coordinates and key names, the
/// length of typed text, never the text.
pub fn desktop_subject(tool: &str, args: &Value) -> Option<String> {
    let n = |k: &str| args.get(k).and_then(|v| v.as_i64());
    let xy = || format!("{},{}", n("x").unwrap_or(-1), n("y").unwrap_or(-1));
    Some(match tool {
        "desktop_click" => format!(
            "click {} {}{}",
            xy(),
            args.get("button")
                .and_then(|v| v.as_str())
                .unwrap_or("left"),
            if args.get("double").and_then(|v| v.as_bool()) == Some(true) {
                " double"
            } else {
                ""
            }
        ),
        "desktop_move" => format!("move {}", xy()),
        "desktop_scroll" => format!("scroll {} dy={}", xy(), n("dy").unwrap_or(0)),
        "desktop_type" => format!(
            "type ({} chars)",
            args.get("text")
                .and_then(|v| v.as_str())
                .map(|t| t.chars().count())
                .unwrap_or(0)
        ),
        "desktop_key" => format!(
            "key {}",
            args.get("combo").and_then(|v| v.as_str()).unwrap_or("?")
        ),
        "desktop_screenshot" => format!(
            "scale {}",
            screenshot_scale(args.get("scale").and_then(|v| v.as_f64()))
        ),
        "desktop_wait_idle" => format!("timeout {}s", wait_secs(args)),
        _ => return None,
    })
}

fn wait_secs(args: &Value) -> u64 {
    args.get("timeout_s")
        .and_then(|v| v.as_u64())
        .unwrap_or(10)
        .clamp(1, 120)
}

/// Characters of one `desktop_type` on an iLO console.
const MAX_CONSOLE_TEXT: usize = 2000;

/// How long an iLO console may take to type `chars`: hold, pause, and timers that run
/// late (Windows rounds them up to 16 ms).
fn typing_time(chars: usize, delay: Duration) -> Duration {
    (delay + Duration::from_millis(60)) * chars as u32
}

/// The connection's pause between typed keys.
async fn key_delay(state: &AppState, session: &str) -> Duration {
    let node = state.sessions.info(session).await.and_then(|i| i.node_id);
    let set = match node {
        Some(id) => {
            let store = state.store.lock().await;
            store.effective(&id).ok().and_then(|e| e.desktop)
        }
        None => None,
    };
    Duration::from_millis(set.and_then(|d| d.key_delay_ms).unwrap_or(15).into())
}

/// Tell every window whether `session` is under agent control (the banner).
pub fn announce_grant(
    app: &tauri::AppHandle,
    session: &str,
    expires_in: Option<Duration>,
    granted: bool,
) {
    let _ = app.emit(
        "desktop:grant",
        json!({ "session": session, "granted": granted, "expires_in_ms": expires_in.map(|d| d.as_millis() as u64) }),
    );
    crate::session::wake_ui();
}

/// Ask the user to grant control of `session`: Some(length) or None (denied / timed out).
async fn ask_grant(state: &AppState, mcp: &McpShared, session: &str) -> Option<GrantLen> {
    let _pending = mcp.desktop_pending.hold(session);
    let info = state.sessions.info(session).await;
    let id = uuid::Uuid::new_v4().to_string();
    let rx = mcp.expect(&id).await;
    let _ = state.sessions.app().emit(
        "mcp:desktop_grant",
        json!({ "req_id": id, "session": session,
                "title": info.as_ref().map(|i| i.title.clone()),
                "host": info.as_ref().and_then(|i| i.host.clone()) }),
    );
    crate::session::wake_ui();
    let reply = match tokio::time::timeout(APPROVAL_TIMEOUT, rx).await {
        Ok(Ok(v)) => v,
        _ => {
            mcp.cancel(&id).await;
            return None;
        }
    };
    reply
        .get("decision")
        .and_then(|d| d.as_str())
        .and_then(GrantLen::parse)
}

/// A one-off yes/no for a combo that always asks (no "always" option).
async fn ask_once(state: &AppState, mcp: &McpShared, session: &str, what: &str) -> bool {
    let id = uuid::Uuid::new_v4().to_string();
    let rx = mcp.expect(&id).await;
    let _ = state.sessions.app().emit(
        "mcp:approve",
        json!({ "req_id": id, "tool": "desktop_key", "session": session, "command": what, "once": true }),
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
    let started = Instant::now();
    let session = args
        .get("session")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let tier = tier_for(state, Some(&session)).await;
    let subj = subject(name, &args);
    let log = |decision: &'static str, ok: bool, error: Option<String>| {
        let subj = subj.clone();
        let session = session.clone();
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
                subj.as_deref(),
                error.as_deref(),
            )
            .await;
        }
    };
    let fail = |decision: &'static str, why: String| {
        let l = log(decision, false, Some(why.clone()));
        async move {
            l.await;
            tool_error(&why)
        }
    };

    if !specs().iter().any(|s| s["name"] == name) {
        return fail("allow", format!("unknown tool {name:?}")).await;
    }
    let Some(info) = state.sessions.info(&session).await else {
        return fail(
            "allow",
            format!("no session {session:?} (see list_sessions)"),
        )
        .await;
    };
    if !crate::desktop::is_desktop(&info.kind) {
        return fail("allow", format!(
            "session {session} is a {} session; the desktop tools need an rdp, vnc or ilo one (use run_command / read_scrollback for terminals)",
            info.kind
        )).await;
    }

    // Before anything is asked of the user. desktop_info still tells the state.
    if name != "desktop_info" {
        if let Some(why) = mcp.tabs.refusal(&session) {
            return fail("allow", why).await;
        }
    }

    let mut decision = "allow";
    if is_control(name) {
        let app = state.sessions.app().clone();
        let now = Instant::now();
        match tier {
            Tier::Read => {
                return fail("deny", format!("permission denied: tier 'read' does not allow {name} (desktop control needs exec-approve or trusted)")).await;
            }
            Tier::ExecApprove if !mcp.desktop.active(&session, now) => {
                match ask_grant(state, mcp, &session).await {
                    Some(len) => {
                        // Disconnected while the dialog was open.
                        if let Some(why) = mcp.tabs.refusal(&session) {
                            return fail("approved", why).await;
                        }
                        let left = mcp.desktop.grant(&session, len, Instant::now());
                        announce_grant(&app, &session, left, true);
                        decision = "approved";
                    }
                    None => {
                        return fail(
                            "denied",
                            "desktop control was not granted by the user (or the prompt timed out)"
                                .into(),
                        )
                        .await
                    }
                }
            }
            Tier::Trusted if !mcp.desktop.active(&session, now) => {
                mcp.desktop.grant(&session, GrantLen::Session, now);
                announce_grant(&app, &session, None, true);
            }
            _ => {}
        }
        if name == "desktop_key" {
            let combo = args.get("combo").and_then(|v| v.as_str()).unwrap_or("");
            let keys = match parse_combo(combo) {
                Ok(k) => k,
                Err(e) => return fail(decision, format!("{e:#}")).await,
            };
            if always_asks(&keys) {
                if !ask_once(state, mcp, &session, &format!("press {}", keys.join("+"))).await {
                    return fail(
                        "denied",
                        format!("{} was not allowed by the user", keys.join("+")),
                    )
                    .await;
                }
                decision = "approved";
            }
        }
    }

    let result = run(state, mcp, name, &args, &session, tier).await;
    match result {
        Ok(v) => {
            log(decision, true, None).await;
            v
        }
        Err(e) => fail(decision, e).await,
    }
}

async fn run(
    state: &AppState,
    mcp: &McpShared,
    name: &str,
    args: &Value,
    session: &str,
    tier: Tier,
) -> Result<Value, String> {
    let op = name.trim_start_matches("desktop_");
    let mut payload = json!({ "session": session, "op": op });
    let mut timeout = BRIDGE_TIMEOUT;
    match name {
        "desktop_screenshot" => {
            payload["scale"] = json!(screenshot_scale(args.get("scale").and_then(|v| v.as_f64())))
        }
        "desktop_wait_idle" => {
            let secs = wait_secs(args);
            payload["timeout_s"] = json!(secs);
            timeout = Duration::from_secs(secs) + Duration::from_secs(5);
        }
        "desktop_key" => {
            let combo = args.get("combo").and_then(|v| v.as_str()).unwrap_or("");
            payload["keys"] = json!(parse_combo(combo).map_err(|e| format!("{e:#}"))?);
        }
        _ => {
            for k in ["x", "y", "dy", "button", "double", "text"] {
                if let Some(v) = args.get(k) {
                    payload[k] = v.clone();
                }
            }
            if matches!(name, "desktop_click" | "desktop_move" | "desktop_scroll")
                && (args.get("x").and_then(|v| v.as_i64()).is_none()
                    || args.get("y").and_then(|v| v.as_i64()).is_none())
            {
                return Err("x and y (integers, desktop pixels) are required".into());
            }
            if name == "desktop_type" && args.get("text").and_then(|v| v.as_str()).is_none() {
                return Err("text is required".into());
            }
        }
    }
    let console = state
        .consoles
        .get(session)
        .filter(|_| name == "desktop_type");
    if console.is_some() {
        let chars = args["text"].as_str().map_or(0, |t| t.chars().count());
        if chars > MAX_CONSOLE_TEXT {
            return Err(format!(
                "{chars} characters; at most {MAX_CONSOLE_TEXT} a call on an ilo session"
            ));
        }
        timeout += typing_time(chars, key_delay(state, session).await);
    }
    let reply = ask_frontend_for(state, mcp, "mcp:desktop", payload, timeout).await;
    if let (Err(_), Some(c)) = (&reply, console) {
        // Nobody waits for it any more: don't go on typing.
        c.stop_keys().await;
    }
    let reply = reply?;
    if reply.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        return Err(reply
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("the desktop tab did not do it")
            .to_string());
    }
    if name == "desktop_screenshot" {
        let data = reply
            .get("png_b64")
            .and_then(|v| v.as_str())
            .ok_or("the tab sent no image")?;
        let age = match reply.get("frame_age_ms").and_then(|v| v.as_u64()) {
            Some(ms) => format!("last frame drawn {ms} ms ago"),
            None => "no frame drawn yet".into(),
        };
        let hidden = if reply.get("page_visible").and_then(|v| v.as_bool()) == Some(false) {
            " (the Charon window is hidden or minimised; the picture may lag)"
        } else {
            ""
        };
        let note = format!(
            "desktop {}x{}; image scaled by {} to {}x{}. Use desktop pixels (image pixel / {}) for click/move/scroll. {age}{hidden}.",
            reply["width"], reply["height"], reply["scale"], reply["image_width"], reply["image_height"], reply["scale"]
        );
        return Ok(json!({ "content": [
            { "type": "image", "data": data, "mimeType": "image/png" },
            { "type": "text", "text": note },
        ] }));
    }
    let mut out = reply.clone();
    if let Some(o) = out.as_object_mut() {
        o.remove("ok");
        // Whether input will be accepted, as the gate in `call` sees it: a live
        // grant; at trusted, the first control call grants one; never at read.
        let active = mcp.desktop.active(session, Instant::now());
        if name == "desktop_info" || is_control(name) {
            o.insert("control".into(), json!(active));
            if let Some(Some(left)) = mcp.desktop.remaining(session, Instant::now()) {
                o.insert("control_expires_in_s".into(), json!(left.as_secs()));
            }
        }
        if name == "desktop_info" {
            o.insert("tier".into(), json!(tier.as_str()));
            o.insert(
                "approval_pending".into(),
                json!(mcp.desktop_pending.is_pending(session)),
            );
            o.insert(
                "control_note".into(),
                json!(match (tier, active) {
                    _ if mcp.tabs.refusal(session).is_some() => "the tab is disconnected",
                    (Tier::Read, _) => "read tier: input is refused",
                    (_, true) => "input is accepted",
                    (Tier::ExecApprove, false) =>
                        "the next control call asks the user for a grant (a dialog in the app)",
                    (Tier::Trusted, false) => "the next control call is granted without asking",
                }),
            );
        }
    }
    Ok(super::rpc::tool_text(&out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_subject_has_coordinates_and_key_names_but_never_typed_text() {
        let a = json!({ "session": "s", "x": 10, "y": 20, "button": "right", "double": true });
        assert_eq!(
            desktop_subject("desktop_click", &a).unwrap(),
            "click 10,20 right double"
        );
        let t = json!({ "session": "s", "text": "hunter2 secret" });
        let s = desktop_subject("desktop_type", &t).unwrap();
        assert_eq!(s, "type (14 chars)");
        assert!(!s.contains("hunter2"));
        assert_eq!(
            desktop_subject("desktop_key", &json!({ "combo": "win+r" })).unwrap(),
            "key win+r"
        );
        assert_eq!(
            desktop_subject("desktop_screenshot", &json!({})).unwrap(),
            "scale 0.5"
        );
        assert_eq!(
            desktop_subject("desktop_wait_idle", &json!({ "timeout_s": 999 })).unwrap(),
            "timeout 120s"
        );
        assert_eq!(desktop_subject("list_sessions", &json!({})), None);
    }

    #[test]
    fn control_tools_are_the_input_ones() {
        for t in [
            "desktop_click",
            "desktop_move",
            "desktop_scroll",
            "desktop_type",
            "desktop_key",
        ] {
            assert!(is_control(t), "{t}");
        }
        for t in ["desktop_screenshot", "desktop_info", "desktop_wait_idle"] {
            assert!(!is_control(t), "{t}");
            assert!(is_desktop_tool(t));
        }
        assert_eq!(specs().len(), 8);
    }
}

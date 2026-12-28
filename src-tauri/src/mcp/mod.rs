//! MCP server: lets an agent (Claude Code, Cursor, …) drive the running app's
//! sessions. The wire protocol is MCP's JSON-RPC 2.0 (see `rpc`), implemented
//! directly rather than via a fast-moving SDK so it stays testable here. Two
//! transports (`http`, `stdio`) both call `dispatch`; the app is the single
//! owner of sessions.
//!
//! Permission tiers come from each session's node (`Settings.mcp_tier`,
//! inherited); without one, `mcp.default_tier`, or for local shells
//! `local.mcp_tier` (Local (admin): read). `read` = list/read/get_connection only; `exec-approve` =
//! run_command / sftp_put pop an in-app approval; `trusted` = no prompt. Every
//! call is appended to `data/mcp.log`.

pub mod claims;
pub mod claimtools;
pub mod desktop;
pub mod forwards;
pub mod http;
pub mod opentools;
pub mod owner;
pub mod rpc;
pub mod stdio;
pub mod steady;
#[cfg(test)]
mod steady_tests;
pub mod tools;

use crate::AppState;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{oneshot, Mutex};

/// Approval waits this long before defaulting to deny.
pub const APPROVAL_TIMEOUT: Duration = Duration::from_secs(60);
/// Frontend round-trips (read_scrollback, open_in_editor) time out here.
pub const BRIDGE_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Read,
    ExecApprove,
    Trusted,
}

impl Tier {
    pub fn parse(s: &str) -> Tier {
        match s {
            "trusted" => Tier::Trusted,
            "exec-approve" => Tier::ExecApprove,
            _ => Tier::Read,
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Tier::Read => "read",
            Tier::ExecApprove => "exec-approve",
            Tier::Trusted => "trusted",
        }
    }
}

/// What a tool does, for the tier gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    /// list/get/read — always allowed.
    Read,
    /// touches files (sftp_get, open_in_editor) — needs ≥ exec-approve, no prompt.
    File,
    /// run_command / sftp_put — prompts at exec-approve, allowed at trusted.
    Exec,
    /// desktop_click/type/key… — at exec-approve the first call asks for a
    /// time-limited grant on that session (`desktop::Grants`), at trusted it is
    /// granted on first use; never at read.
    Control,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allow,
    Deny,
    NeedApproval,
}

/// The tier gate, pure and tested.
pub fn gate(kind: ToolKind, tier: Tier) -> Decision {
    match (kind, tier) {
        (ToolKind::Read, _) => Decision::Allow,
        (_, Tier::Trusted) => Decision::Allow,
        (ToolKind::File, Tier::ExecApprove) => Decision::Allow,
        (ToolKind::Exec, Tier::ExecApprove) => Decision::NeedApproval,
        (ToolKind::Control, Tier::ExecApprove) => Decision::NeedApproval,
        (_, Tier::Read) => Decision::Deny,
    }
}

/// Runtime state of the MCP server, held in `AppState`.
pub struct McpState {
    /// Bearer token for the HTTP transport, and how long it lasts (`steady.rs`).
    /// `load_token` puts the saved one here.
    pub token: Mutex<String>,
    pub token_kept: Mutex<Option<steady::Kept>>,
    /// The saved port was taken: the server runs on a temporary one.
    pub port_busy: Mutex<Option<steady::Busy>>,
    /// The chosen port could not be saved: why.
    pub port_unsaved: Mutex<Option<String>>,
    /// Bound port once the server is listening.
    pub port: Mutex<Option<u16>>,
    running: AtomicBool,
    /// The server; held locked while it starts or stops.
    server: Mutex<Option<http::Server>>,
    /// Pending approvals / frontend round-trips, answered by commands.
    pending: Mutex<HashMap<String, oneshot::Sender<serde_json::Value>>>,
    /// Sessions the user chose "always allow for this session" on.
    always: Mutex<HashSet<String>>,
    /// Sessions with an MCP command in flight (per-session run_command lock).
    busy: std::sync::Mutex<HashSet<String>>,
    /// Desktop sessions an agent may drive right now (R4-5).
    pub desktop: crate::desktop::Grants,
    /// Desktop sessions whose grant dialog is open (desktop_info `approval_pending`).
    pub desktop_pending: crate::desktop::Pending,
    /// Every desktop tab, as the tabs report themselves.
    pub tabs: crate::desktop::tabs::Tabs,
    /// Held while open_connection asks the user.
    pub open_dialogs: Mutex<()>,
    /// The `clientInfo.name` of the last client that sent `initialize` (shown on the
    /// activity bar). One token serves every client, so this is the latest, not per call.
    pub client: std::sync::Mutex<Option<String>>,
    /// Clients by the `Mcp-Session-Id` Charon gave them at `initialize` → their
    /// `clientInfo.name`. A client's DELETE (it is leaving) removes it and ends its claims.
    clients: std::sync::Mutex<HashMap<String, String>>,
    /// Session claims (`claims.rs`).
    pub claims: claims::Claims,
}

impl Default for McpState {
    fn default() -> Self {
        Self {
            token: Mutex::new(gen_token()),
            token_kept: Mutex::new(None),
            port_busy: Mutex::new(None),
            port_unsaved: Mutex::new(None),
            port: Mutex::new(None),
            running: AtomicBool::new(false),
            server: Mutex::new(None),
            pending: Mutex::new(HashMap::new()),
            always: Mutex::new(HashSet::new()),
            busy: std::sync::Mutex::new(HashSet::new()),
            desktop: Default::default(),
            desktop_pending: Default::default(),
            tabs: Default::default(),
            open_dialogs: Default::default(),
            client: std::sync::Mutex::new(None),
            clients: std::sync::Mutex::new(HashMap::new()),
            claims: claims::Claims::default(),
        }
    }
}

impl McpState {
    /// `initialize`: a new client. Returns the id it sends back as `Mcp-Session-Id`.
    pub fn register_client(&self, name: Option<String>) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let name = name.unwrap_or_default();
        self.clients.lock().unwrap().insert(id.clone(), name);
        id
    }

    /// The client behind a request: its `Mcp-Session-Id` if it sent one (an id
    /// from before a restart is taken as given, named after the last client), else
    /// "anon" (a client that ignores session ids: its claims end with the server or
    /// their TTL).
    pub fn caller(&self, session_id: Option<&str>) -> claims::Caller {
        let last = self.client.lock().unwrap().clone().unwrap_or_default();
        let id = session_id
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.len() <= 128);
        let raw = match id {
            Some(id) => self
                .clients
                .lock()
                .unwrap()
                .entry(id.to_string())
                .or_insert_with(|| last.clone())
                .clone(),
            None => last,
        };
        claims::Caller {
            id: id.unwrap_or("anon").to_string(),
            name: claims::display_name(&raw),
        }
    }

    /// The client is leaving (HTTP DELETE): forget it, end its claims.
    pub fn client_gone(&self, session_id: &str) -> Vec<String> {
        self.clients.lock().unwrap().remove(session_id);
        self.claims.release_client(session_id)
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// Register a pending frontend round-trip; the returned receiver resolves when
    /// `answer` is called with the same id (or is dropped on timeout).
    pub async fn expect(&self, id: &str) -> oneshot::Receiver<serde_json::Value> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id.to_string(), tx);
        rx
    }

    pub async fn answer(&self, id: &str, value: serde_json::Value) {
        if let Some(tx) = self.pending.lock().await.remove(id) {
            let _ = tx.send(value);
        }
    }

    pub async fn cancel(&self, id: &str) {
        self.pending.lock().await.remove(id);
    }

    pub async fn always_allows(&self, session: &str) -> bool {
        self.always.lock().await.contains(session)
    }

    pub async fn remember_always(&self, session: &str) {
        self.always.lock().await.insert(session.to_string());
    }

    /// Serialise MCP commands per session: `None` = one is already running.
    pub fn try_busy(self: &Arc<Self>, session: &str) -> Option<BusyGuard> {
        let mut b = self.busy.lock().unwrap();
        if b.contains(session) {
            return None;
        }
        b.insert(session.to_string());
        Some(BusyGuard {
            state: self.clone(),
            session: session.to_string(),
        })
    }
}

/// Releases the per-session run lock on drop.
pub struct BusyGuard {
    state: Arc<McpState>,
    session: String,
}
impl Drop for BusyGuard {
    fn drop(&mut self) {
        self.state.busy.lock().unwrap().remove(&self.session);
    }
}

/// 32 hex chars from the OS RNG (via uuid, which we already depend on).
pub fn gen_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )[..48]
        .to_string()
}

/// A line for `data/mcp.log`. Deliberately carries NO command text, arguments,
/// output, or credential material — only who did what and the tier decision.
#[derive(Serialize)]
struct LogLine<'a> {
    ts: String,
    tool: &'a str,
    session: Option<&'a str>,
    tier: &'a str,
    /// "allow" | "deny" | "approved" | "denied"
    decision: &'a str,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i32>,
    duration_ms: u128,
    /// What the agent asked for: the command line, or the path(s) touched.
    #[serde(skip_serializing_if = "Option::is_none")]
    subject: Option<&'a str>,
    /// Why the call failed, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<&'a str>,
}

/// Longest `subject` / `error` kept per log line.
const LOG_FIELD_MAX: usize = 2000;

fn clip(s: &str) -> &str {
    match s.char_indices().nth(LOG_FIELD_MAX) {
        Some((at, _)) => &s[..at],
        None => s,
    }
}

/// One line in data/mcp.log per tool call, including denied ones. `subject` is
/// what was asked for (see `tools::subject`), so an agent's command can be traced
/// back to the session it ran in.
#[allow(clippy::too_many_arguments)]
pub async fn log_call(
    state: &AppState,
    tool: &str,
    session: Option<&str>,
    tier: Tier,
    decision: &str,
    ok: bool,
    exit_code: Option<i32>,
    duration_ms: u128,
    subject: Option<&str>,
    error: Option<&str>,
) {
    let line = LogLine {
        ts: now_iso(),
        tool,
        session,
        tier: tier.as_str(),
        decision,
        ok,
        exit_code,
        duration_ms,
        subject: subject.map(clip),
        error: error.map(clip),
    };
    announce_done(state, &line);
    append_log(state, &line).await;
}

/// One line in data/mcp.log for a Claude Code permission prompt Charon put to
/// the user (Round 5): tool `agent:<Tool>`, the agent's id as the session, tier
/// `agent`, and what it wanted to run or touch as the subject.
pub async fn log_agent(
    state: &AppState,
    tool: &str,
    agent: &str,
    decision: &str,
    ok: bool,
    duration_ms: u128,
    subject: &str,
) {
    let tool = format!("agent:{tool}");
    let line = LogLine {
        ts: now_iso(),
        tool: &tool,
        session: Some(agent),
        tier: "agent",
        decision,
        ok,
        exit_code: None,
        duration_ms,
        subject: Some(clip(subject)),
        error: None,
    };
    append_log(state, &line).await;
}

async fn append_log(state: &AppState, line: &LogLine<'_>) {
    if let Ok(mut s) = serde_json::to_string(line) {
        s.push('\n');
        let path = state.paths.data_dir.join("mcp.log");
        use tokio::io::AsyncWriteExt;
        if let Ok(mut f) = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await
        {
            let _ = f.write_all(s.as_bytes()).await;
        }
    }
}

/// Live activity for the per-tab activity bar (`mcp:call`): "start" when a tool call
/// arrives, "done" with its log line when it finishes (one per session for a
/// multi-session run_command). Carries only what data/mcp.log records.
pub const CALL_EVENT: &str = "mcp:call";

fn announce_done(state: &AppState, line: &LogLine) {
    use tauri::Emitter;
    if let Ok(mut v) = serde_json::to_value(line) {
        v["phase"] = "done".into();
        let _ = state.sessions.app().emit(CALL_EVENT, v);
    }
}

/// The sessions a tool call names: `session`, or `sessions: [...]` (run_command).
pub fn call_sessions(args: &serde_json::Value) -> Vec<String> {
    let mut out: Vec<String> = args
        .get("sessions")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    if let Some(s) = args.get("session").and_then(|v| v.as_str()) {
        out.retain(|o| o != s);
        out.insert(0, s.to_string());
    }
    out
}

/// A tool call has arrived: tell the activity bars of the sessions it names.
pub fn announce_start(
    app: &tauri::AppHandle,
    client: Option<&str>,
    tool: &str,
    args: &serde_json::Value,
) {
    use tauri::Emitter;
    let _ = app.emit(
        CALL_EVENT,
        serde_json::json!({
            "phase": "start",
            "ts": now_iso(),
            "tool": tool,
            "client": client,
            "sessions": call_sessions(args),
            "subject": tools::subject(tool, args).as_deref().map(clip),
        }),
    );
}

/// The server started or stopped (`mcp:running`), so overlays can show or hide.
/// `busy`: on a temporary port, as the saved one is taken.
pub fn announce_running(app: &tauri::AppHandle, running: bool, port: Option<u16>, busy: bool) {
    use tauri::Emitter;
    let _ = app.emit(
        "mcp:running",
        serde_json::json!({ "running": running, "port": port, "busy": busy }),
    );
}

fn now_iso() -> String {
    // Cheap UTC timestamp without pulling chrono: seconds since epoch is enough for a log.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

pub type McpShared = Arc<McpState>;

// ---------------------------------------------------------------- control

/// The token of this run: the saved one, or a new one (once per run).
pub async fn load_token(state: &AppState) {
    let mut kept = state.mcp.token_kept.lock().await;
    if kept.is_none() {
        let each = state.profile.read().unwrap().mcp.new_token_at_start;
        let (token, k) = steady::token_at_start(&state.paths.data_dir, each, write_private);
        if let steady::Kept::NotSaved(why) = &k {
            tracing::warn!("mcp token not saved, it lasts for this run: {why}");
        }
        *state.mcp.token.lock().await = token;
        *kept = Some(k);
    }
}

/// A new token, saved if tokens are. The server must be started again to use it.
pub async fn new_token(state: &AppState) {
    let mut kept = state.mcp.token_kept.lock().await;
    let token = gen_token();
    *kept = Some(if state.profile.read().unwrap().mcp.new_token_at_start {
        steady::Kept::EachStart
    } else {
        steady::save_token(&state.paths.data_dir, &token, write_private)
    });
    *state.mcp.token.lock().await = token;
}

/// Save the token in use for the next starts, or stop doing so.
pub async fn keep_token(state: &AppState, keep: bool) -> anyhow::Result<()> {
    let mut kept = state.mcp.token_kept.lock().await;
    let token = state.mcp.token.lock().await.clone();
    *kept = Some(if keep {
        steady::save_token(&state.paths.data_dir, &token, write_private)
    } else {
        steady::forget_token(&state.paths.data_dir)?;
        steady::Kept::EachStart
    });
    Ok(())
}

/// Change the MCP settings and write them; nothing changes if they can't be written.
pub fn change_settings(
    state: &AppState,
    change: impl FnOnce(&mut crate::profile::Mcp),
) -> anyhow::Result<()> {
    let mut p = state.profile.write().unwrap();
    let mut new = p.clone();
    change(&mut new.mcp);
    crate::profile::save(&state.paths.data_dir, &new)?;
    *p = new;
    Ok(())
}

/// The saved port, chosen now if there is none yet.
async fn saved_port(state: &AppState) -> anyhow::Result<u16> {
    let port = state.profile.read().unwrap().mcp.port;
    if port != 0 {
        return Ok(port);
    }
    let port = steady::choose_port(0).map_err(anyhow::Error::msg)?;
    let saved = change_settings(state, |m| m.port = port);
    if let Err(e) = &saved {
        tracing::warn!("mcp port not saved: {e:#}");
    }
    *state.mcp.port_unsaved.lock().await = saved.err().map(|e| format!("{e:#}"));
    Ok(port)
}

/// Start the HTTP server (idempotent) on the saved port, or on a temporary one if that is
/// still taken after `patience`. Returns the bound port.
pub async fn start(
    app: &tauri::AppHandle,
    state: &AppState,
    patience: Duration,
) -> anyhow::Result<u16> {
    let mut server = state.mcp.server.lock().await;
    if let Some(s) = &*server {
        return Ok(s.port);
    }
    load_token(state).await;
    let data = &state.paths.data_dir;
    // One left from a crash would send the stdio proxy to a port that isn't ours yet.
    steady::remove_endpoint(data);
    let port = saved_port(state).await?;
    let other = steady::other_instance(data);
    let (listener, busy) = match steady::bind_patiently(port, patience).await {
        Ok(l) => (l, None),
        Err(mut b) => {
            b.same_data = other.as_ref().is_some_and(|o| o.port == port);
            tracing::warn!(port, program = ?b.program, "mcp port taken, using a temporary one");
            let l = steady::bind(0)
                .map_err(|_| anyhow::anyhow!("no local port to be had for the MCP server"))?;
            (l, Some(b))
        }
    };
    let token = state.mcp.token.lock().await.clone();
    let svc = http::AppService {
        app: app.clone(),
        mcp: state.mcp.clone(),
    };
    let s = http::serve(listener, token.clone(), Arc::new(svc))?;
    let bound = s.port;
    *server = Some(s);
    *state.mcp.port.lock().await = Some(bound);
    *state.mcp.port_busy.lock().await = busy.clone();
    state.mcp.running.store(true, Ordering::SeqCst);
    // The stdio clients of another Charon on the same data folder stay with that one.
    if steady::other_instance(data).is_none() {
        // The token is a secret: the file is the user's alone before the token goes in.
        if let Err(e) = steady::write_endpoint(data, bound, &token, write_private) {
            tracing::warn!("mcp endpoint file: {e:#}");
        }
    }
    announce_running(app, true, Some(bound), busy.is_some());
    tracing::info!(port = bound, "mcp server started");
    // Held claims whose TTL ran out (no call on the session for that long).
    let (mcp, app2) = (state.mcp.clone(), app.clone());
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        while mcp.is_running() {
            tick.tick().await;
            let gone = mcp.claims.expire(std::time::Instant::now());
            if !gone.is_empty() {
                tracing::info!("[charon] claims: expired {}", gone.join(", "));
                claims_changed(&app2, &mcp);
            }
        }
    });
    Ok(bound)
}

/// Every window gets the current claims (`mcp:claims`): tab titles, bars, chips.
pub fn claims_changed(app: &tauri::AppHandle, mcp: &McpState) {
    use tauri::Emitter;
    let _ = app.emit("mcp:claims", mcp.claims.list());
}

/// Stop the server and remove the endpoint file.
pub async fn stop(state: &AppState) {
    let mut server = state.mcp.server.lock().await;
    steady::remove_endpoint(&state.paths.data_dir);
    if let Some(s) = server.take() {
        s.stop().await;
    }
    state.mcp.running.store(false, Ordering::SeqCst);
    *state.mcp.port.lock().await = None;
    *state.mcp.port_busy.lock().await = None;
    announce_running(state.sessions.app(), false, None, false);
    // No client can reach the server now: their claims end.
    state.mcp.clients.lock().unwrap().clear();
    if state.mcp.claims.clear() {
        claims_changed(state.sessions.app(), &state.mcp);
    }
    tracing::info!("mcp server stopped");
}

/// Write `bytes` to a file only the current user can read, restricting it before
/// anything is written: mode 0600 on Unix (also on a file left from an earlier
/// run); on Windows the inherited ACL is replaced by one granting the user alone
/// (a portable data dir beside the exe may be readable by others).
pub(crate) fn write_private(path: &std::path::Path, bytes: &[u8]) -> anyhow::Result<()> {
    use std::io::Write;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        f.write_all(bytes)?;
    }
    #[cfg(windows)]
    {
        std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        restrict_acl(path)?;
        std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)?
            .write_all(bytes)?;
    }
    Ok(())
}

/// Windows: drop inherited ACEs and grant only the current user full control.
#[cfg(windows)]
fn restrict_acl(path: &std::path::Path) -> anyhow::Result<()> {
    use std::os::windows::process::CommandExt;
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(d), Ok(u)) if !d.is_empty() => format!(r"{d}\{u}"),
        (_, Ok(u)) => u,
        _ => anyhow::bail!("no USERNAME to grant"),
    };
    let out = std::process::Command::new("icacls")
        .arg(path)
        .args(["/inheritance:r", "/grant:r", &format!("{user}:F")])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "icacls failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    );
    Ok(())
}

/// Compare a presented token with the real one in time independent of where they differ.
pub fn token_matches(presented: &str, token: &str) -> bool {
    let (a, b) = (presented.as_bytes(), token.as_bytes());
    if a.len() != b.len() || b.is_empty() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_sessions_lists_session_then_sessions() {
        use serde_json::json;
        assert_eq!(call_sessions(&json!({ "session": "a" })), vec!["a"]);
        assert_eq!(
            call_sessions(&json!({ "session": "a", "sessions": ["b", "a"] })),
            vec!["a", "b"]
        );
        assert!(call_sessions(&json!({})).is_empty());
    }

    #[test]
    fn tier_gate() {
        // read tier: only Read tools.
        assert_eq!(gate(ToolKind::Read, Tier::Read), Decision::Allow);
        assert_eq!(gate(ToolKind::File, Tier::Read), Decision::Deny);
        assert_eq!(gate(ToolKind::Exec, Tier::Read), Decision::Deny);
        // exec-approve: reads + files free, exec prompts.
        assert_eq!(gate(ToolKind::Read, Tier::ExecApprove), Decision::Allow);
        assert_eq!(gate(ToolKind::File, Tier::ExecApprove), Decision::Allow);
        assert_eq!(
            gate(ToolKind::Exec, Tier::ExecApprove),
            Decision::NeedApproval
        );
        // trusted: everything, no prompt.
        assert_eq!(gate(ToolKind::Exec, Tier::Trusted), Decision::Allow);
        // desktop control: never at read, a grant at exec-approve, free at trusted.
        assert_eq!(gate(ToolKind::Control, Tier::Read), Decision::Deny);
        assert_eq!(
            gate(ToolKind::Control, Tier::ExecApprove),
            Decision::NeedApproval
        );
        assert_eq!(gate(ToolKind::Control, Tier::Trusted), Decision::Allow);
    }

    #[test]
    fn tier_parse_defaults_to_read() {
        assert_eq!(Tier::parse("trusted"), Tier::Trusted);
        assert_eq!(Tier::parse("exec-approve"), Tier::ExecApprove);
        assert_eq!(Tier::parse("read"), Tier::Read);
        assert_eq!(Tier::parse("nonsense"), Tier::Read);
    }

    #[test]
    fn run_lock_is_per_session_and_released_on_drop() {
        let mcp = std::sync::Arc::new(McpState::default());
        let g1 = mcp.try_busy("s1");
        assert!(g1.is_some());
        assert!(mcp.try_busy("s1").is_none(), "second lock on s1 is refused");
        assert!(
            mcp.try_busy("s2").is_some(),
            "a different session is independent"
        );
        drop(g1);
        assert!(mcp.try_busy("s1").is_some(), "lock frees on drop");
    }

    #[test]
    fn token_compare() {
        let t = gen_token();
        assert!(token_matches(&t, &t));
        assert!(!token_matches(&t[..47], &t));
        assert!(!token_matches(&format!("{}x", &t[..47]), &t));
        assert!(!token_matches("", ""), "an empty token never matches");
    }

    #[test]
    fn endpoint_file_is_private_and_holds_the_token() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("mcp-endpoint.json");
        std::fs::write(&p, b"old, longer contents than the new ones").unwrap();
        write_private(&p, b"{\"port\":1}").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"{\"port\":1}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        #[cfg(windows)]
        {
            let out = std::process::Command::new("icacls")
                .arg(&p)
                .output()
                .unwrap();
            let acl = String::from_utf8_lossy(&out.stdout).to_string();
            assert!(!acl.contains("(I)"), "no inherited entries: {acl}");
            assert!(
                !acl.contains("Everyone") && !acl.contains(r"BUILTIN\Users"),
                "{acl}"
            );
        }
    }

    #[test]
    fn token_is_hex_and_long() {
        let t = gen_token();
        assert_eq!(t.len(), 48);
        assert!(t.chars().all(|c| c.is_ascii_hexdigit()));
    }
}

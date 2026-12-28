//! The app side of the Agents feature: Tauri events for runs and badges, the
//! permission dialog, and what the `agent_*` commands do. (Tauri types live
//! here, away from the unit-tested modules.)

use super::live::{now_ms, LiveRow, Meta};
use super::run::{Answer, Approver, Ask, Run, RunSink};
use super::{host, StartOpts, State};
use crate::AppState;
use anyhow::{anyhow, Context, Result};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager};

/// Badge changes for the Agents panel (all windows).
pub const STATE_EVENT: &str = "agent:state";
/// A permission prompt from a headless run; answered with `mcp_answer`.
pub const APPROVE_EVENT: &str = "agent:approve";
/// A prompt was answered or withdrawn (its run ended): close the dialog.
pub const APPROVE_DONE_EVENT: &str = "agent:approve_done";

struct UiSink(AppHandle);

impl RunSink for UiSink {
    fn event(&self, agent: &str, ev: Value) {
        let _ = self.0.emit(&format!("agent:event:{agent}"), ev);
        crate::session::wake_ui();
    }
    fn state(&self, agent: &str, state: State, session_id: Option<&str>) {
        let _ = self.0.emit(
            STATE_EVENT,
            json!({ "id": agent, "state": state, "session_id": session_id }),
        );
        crate::session::wake_ui();
    }
}

/// Puts a run's permission prompts to the user, one dialog each, and writes
/// each decision to data/mcp.log (tool `agent:<Tool>`, tier `agent`).
struct UiApprover {
    app: AppHandle,
    open: Mutex<HashMap<String, Vec<String>>>,
}

#[async_trait::async_trait]
impl Approver for UiApprover {
    async fn ask(&self, agent: &str, ask: &Ask) -> Answer {
        let state = self.app.state::<AppState>();
        let req_id = uuid::Uuid::new_v4().to_string();
        let rx = state.mcp.expect(&req_id).await;
        self.open
            .lock()
            .unwrap()
            .entry(agent.to_string())
            .or_default()
            .push(req_id.clone());
        let started = std::time::Instant::now();
        let cwd = state.agents.cwd(agent);
        let _ = self.app.emit(
            APPROVE_EVENT,
            json!({ "req_id": req_id, "agent": agent, "cwd": cwd, "tool": ask.tool,
                    "subject": ask.subject, "description": ask.description,
                    "offer": ask.offer.as_ref().map(|o| json!({ "label": o.label, "patterns": o.patterns })),
                    "no_offer": ask.no_offer }),
        );
        crate::session::wake_ui();
        // No timeout: the run waits for the user (its badge says so); it ends
        // only if the user answers, or the run stops (`cancel`).
        let reply = rx.await.unwrap_or_else(|_| json!({ "decision": "deny" }));
        if let Some(v) = self.open.lock().unwrap().get_mut(agent) {
            v.retain(|r| r != &req_id);
        }
        let _ = self
            .app
            .emit(APPROVE_DONE_EVENT, json!({ "req_id": req_id }));
        let answer = match reply.get("decision").and_then(Value::as_str) {
            Some("approve") => Answer::Allow,
            Some("session") | Some("tool") if ask.offer.is_some() => Answer::AllowSession,
            Some("session") | Some("tool") => Answer::Allow,
            _ => Answer::Deny,
        };
        let decision = match answer {
            Answer::Allow => "approved".to_string(),
            Answer::AllowSession => format!(
                "approved (session allow {})",
                ask.offer
                    .as_ref()
                    .map(|o| o.patterns.join(", "))
                    .unwrap_or_default()
            ),
            Answer::Deny if reply.get("cancelled").is_some() => "cancelled".into(),
            Answer::Deny => "denied".into(),
        };
        crate::mcp::log_agent(
            &state,
            &ask.tool,
            agent,
            &decision,
            answer != Answer::Deny,
            started.elapsed().as_millis(),
            &ask.subject,
        )
        .await;
        answer
    }

    fn cancel(&self, agent: &str) {
        let ids = self.open.lock().unwrap().remove(agent).unwrap_or_default();
        let app = self.app.clone();
        tauri::async_runtime::spawn(async move {
            let state = app.state::<AppState>();
            for id in ids {
                state
                    .mcp
                    .answer(&id, json!({ "decision": "deny", "cancelled": true }))
                    .await;
            }
        });
    }

    fn noted(&self, agent: &str, ask: &Ask, rule: &str) {
        let (app, agent, ask) = (self.app.clone(), agent.to_string(), ask.clone());
        let decision = format!("allow (session allow {rule})");
        tauri::async_runtime::spawn(async move {
            let state = app.state::<AppState>();
            crate::mcp::log_agent(&state, &ask.tool, &agent, &decision, true, 0, &ask.subject)
                .await;
        });
    }
}

fn approver(app: &AppHandle) -> Arc<dyn Approver> {
    static ONE: std::sync::OnceLock<Arc<UiApprover>> = std::sync::OnceLock::new();
    ONE.get_or_init(|| {
        Arc::new(UiApprover {
            app: app.clone(),
            open: Mutex::default(),
        })
    })
    .clone()
}

fn claude_path(state: &AppState) -> Result<std::path::PathBuf> {
    let configured = state.profile.read().unwrap().agents.claude_path.clone();
    host::find_claude(&configured).ok_or_else(|| {
        anyhow!(if configured.trim().is_empty() {
            "Claude Code (claude) is not on PATH; install it or set its path in Settings → Agents"
                .to_string()
        } else {
            format!("Claude Code not found at {configured} (Settings → Agents)")
        })
    })
}

fn projects_dir() -> Result<std::path::PathBuf> {
    Ok(host::claude_dir()
        .ok_or_else(|| anyhow!("no home folder"))?
        .join("projects"))
}

fn ensure_enabled(state: &AppState) -> Result<()> {
    anyhow::ensure!(
        state.profile.read().unwrap().agents.enabled,
        "Agents are off (Settings → Agents)"
    );
    Ok(())
}

#[derive(Serialize)]
pub struct Listing {
    pub claude: Option<String>,
    pub claude_dir: Option<String>,
    pub host: String,
    pub sessions: Vec<super::SessionSummary>,
    pub live: Vec<LiveRow>,
}

pub async fn list(state: &AppState) -> Result<Listing> {
    ensure_enabled(state)?;
    let dir = host::claude_dir();
    let projects = dir.as_ref().map(|d| d.join("projects"));
    let sessions = match projects {
        Some(p) => tokio::task::spawn_blocking(move || host::list_sessions(&p)).await?,
        None => Vec::new(),
    };
    Ok(Listing {
        claude: claude_path(state)
            .ok()
            .map(|p| p.to_string_lossy().into_owned()),
        claude_dir: dir.map(|d| d.to_string_lossy().into_owned()),
        host: crate::local::hostname(),
        sessions,
        live: state.agents.rows(),
    })
}

/// Who a headless session bills (the + New dialog).
pub async fn auth(state: &AppState) -> Result<super::AuthInfo> {
    ensure_enabled(state)?;
    let v = host::auth_status(&claude_path(state)?).await?;
    let key = std::env::var("ANTHROPIC_API_KEY").ok();
    Ok(super::auth_info(&v, key.as_deref()))
}

pub async fn version(state: &AppState) -> Result<String> {
    host::version(&claude_path(state)?).await
}

#[derive(Serialize)]
pub struct Started {
    pub id: String,
    pub session_id: Option<String>,
}

/// Start (or resume) a headless run for the Agent tab `id`.
pub async fn start_headless(
    app: &AppHandle,
    state: &AppState,
    id: String,
    opts: StartOpts,
) -> Result<Started> {
    ensure_enabled(state)?;
    opts.check().map_err(|e| anyhow!(e))?;
    if let Some(r) = &opts.resume {
        if let Some(other) = state.agents.running_session(r) {
            anyhow::ensure!(
                other == id,
                "this session is already open in another Agent tab"
            );
        }
    }
    if let Some(old) = state.agents.remove_run(&id) {
        old.stop();
    }
    let claude = claude_path(state)?;
    let new_id = uuid::Uuid::new_v4().to_string();
    let session_id = opts.resume.clone().unwrap_or_else(|| new_id.clone());
    let policy = {
        let p = state.profile.read().unwrap();
        super::scope::Policy {
            cwd: opts.cwd.clone(),
            always_ask: p.agents.always_ask,
            prefixes: p.broadcast.confirm_prefixes.clone(),
        }
    };
    let child = host::spawn(&claude, &opts.cwd, &super::headless_args(&opts, &new_id))?;
    let run = Run::start(
        id.clone(),
        child.stdout,
        child.stdin,
        child.kill,
        Arc::new(UiSink(app.clone())),
        approver(app),
        Some(session_id.clone()),
        policy,
    );
    state.agents.add_run(
        Meta {
            id: id.clone(),
            cwd: opts.cwd.clone(),
            permission_mode: opts.permission_mode.clone(),
            started_ms: now_ms(),
        },
        run.clone(),
    );
    // When the process ends: say how (a failed start's reason is on stderr),
    // and leave the live list.
    let (app2, id2, exited) = (app.clone(), id.clone(), child.exited);
    tauri::async_runtime::spawn(async move {
        let (code, stderr) = exited.await.unwrap_or((None, String::new()));
        let _ = app2.emit(
            &format!("agent:event:{id2}"),
            json!({ "kind": "ended", "code": code, "stderr": stderr }),
        );
        let state = app2.state::<AppState>();
        if state
            .agents
            .run(&id2)
            .is_some_and(|r| Arc::ptr_eq(&r, &run))
        {
            state.agents.remove_run(&id2);
        }
        let _ = app2.emit(
            STATE_EVENT,
            json!({ "id": id2, "state": State::Stopped, "session_id": run.session_id() }),
        );
    });
    if let Some(p) = opts
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
    {
        let r = state
            .agents
            .run(&id)
            .ok_or_else(|| anyhow!("the run ended at once"))?;
        r.prompt(p)?;
    }
    Ok(Started {
        id,
        session_id: Some(session_id),
    })
}

fn live_run(state: &AppState, id: &str) -> Result<Arc<Run>> {
    state
        .agents
        .run(id)
        .ok_or_else(|| anyhow!("this session is not running; Resume starts it again"))
}

pub fn prompt(state: &AppState, id: &str, text: &str) -> Result<()> {
    anyhow::ensure!(!text.trim().is_empty(), "nothing to send");
    live_run(state, id)?.prompt(text)
}

pub fn interrupt(state: &AppState, id: &str) -> Result<()> {
    live_run(state, id)?.interrupt();
    Ok(())
}

/// Take back a session allow (the Agent tab's chip).
pub fn revoke(state: &AppState, id: &str, pattern: &str) -> Result<()> {
    live_run(state, id)?.revoke(pattern);
    Ok(())
}

pub fn stop(state: &AppState, id: &str) {
    if let Some(r) = state.agents.run(id) {
        r.stop();
    }
}

#[derive(Serialize)]
pub struct Chat {
    pub records: Vec<Value>,
    pub offset: u64,
    pub more: bool,
}

/// A session's conversation from byte `offset` of its transcript.
pub async fn transcript(state: &AppState, session_id: String, offset: u64) -> Result<Chat> {
    ensure_enabled(state)?;
    let projects = projects_dir()?;
    tokio::task::spawn_blocking(move || {
        let p = host::find_transcript(&projects, &session_id)?;
        let (records, offset, more) = host::read_chat(&p, offset)?;
        Ok(Chat {
            records,
            offset,
            more,
        })
    })
    .await?
}

#[derive(Serialize)]
pub struct TerminalStart {
    pub agent_id: String,
    pub session_id: String,
    /// The shell the tab should run, and the line to type into it.
    pub shell: String,
    pub command: String,
}

/// The hook listener (started with the first terminal session).
async fn hook_port(app: &AppHandle, state: &AppState) -> Result<u16> {
    let mut p = state.agents.hook_port.lock().await;
    if let Some(port) = *p {
        return Ok(port);
    }
    let app2 = app.clone();
    let port = super::hooks::listen(Arc::new(move |token: &str, v: Value| {
        let state = app2.state::<AppState>();
        match state.agents.on_hook(token, &v) {
            Some(row) => {
                own_tab_claim(&app2, &state, &row, v.get("hook_event_name").and_then(Value::as_str));
                let _ = app2.emit(STATE_EVENT, json!({ "id": row.id, "state": row.state, "session_id": row.session_id, "activity": row.activity }));
                crate::session::wake_ui();
                true
            }
            None => false,
        }
    }))
    .await?;
    *p = Some(port);
    Ok(port)
}

/// A Claude Code session Charon started holds its own terminal tab while it
/// lives (claimed when it starts or takes a prompt, released when it ends), so
/// that tab shows the claim bar too. Its keys and pastes are never blocked: the
/// user types Claude's prompts there.
fn own_tab_claim(app: &AppHandle, state: &AppState, row: &LiveRow, event: Option<&str>) {
    let Some(tab) = row.tab.as_deref() else {
        return;
    };
    let claims = &state.mcp.claims;
    let changed = match event {
        Some("SessionEnd") => claims.release_own(tab),
        Some("SessionStart" | "UserPromptSubmit") if claims.view(tab).is_none() => {
            let caller = crate::mcp::claims::Caller {
                id: format!("hook:{}", row.id),
                name: "Claude Code".into(),
            };
            let label = std::path::Path::new(&row.cwd)
                .file_name()
                .map(|n| n.to_string_lossy().to_string());
            claims
                .claim(
                    tab,
                    &caller,
                    label,
                    crate::mcp::claims::DEFAULT_TTL,
                    true,
                    std::time::Instant::now(),
                    now_ms(),
                )
                .is_ok()
        }
        _ => false,
    };
    if changed {
        crate::mcp::claims_changed(app, &state.mcp);
    }
}

/// The terminal tab of agent `agent_id` connected as session `session`.
pub fn terminal_tab(app: &AppHandle, state: &AppState, agent_id: &str, session: &str) {
    if let Some(row) = state.agents.set_tab(agent_id, session) {
        // Already running (the tab reconnected): claim it now.
        if row.state != State::Starting && row.state != State::Stopped {
            own_tab_claim(app, state, &row, Some("SessionStart"));
        }
    }
}

/// Prepare an interactive session in a terminal tab: its hook settings file,
/// and the command line the tab types into its shell.
pub async fn terminal(app: &AppHandle, state: &AppState, opts: StartOpts) -> Result<TerminalStart> {
    ensure_enabled(state)?;
    opts.check().map_err(|e| anyhow!(e))?;
    anyhow::ensure!(
        std::path::Path::new(&opts.cwd).is_dir(),
        "no such folder: {}",
        opts.cwd
    );
    let claude = claude_path(state)?;
    let port = hook_port(app, state).await?;
    let agent_id = uuid::Uuid::new_v4().to_string();
    let token = crate::mcp::gen_token();
    let exe = std::env::current_exe().context("Charon's own path")?;
    let cmd = super::hook_command(&exe.to_string_lossy(), port, &token).map_err(|e| anyhow!(e))?;
    let dir = state.paths.data_dir.join("agents");
    std::fs::create_dir_all(&dir)?;
    let settings = dir.join(format!("{agent_id}.settings.json"));
    // Holds the hook token: the user's alone, like mcp-endpoint.json.
    crate::mcp::write_private(&settings, super::hook_settings(&cmd).to_string().as_bytes())?;
    let new_id = uuid::Uuid::new_v4().to_string();
    let session_id = opts.resume.clone().unwrap_or_else(|| new_id.clone());
    let args = super::interactive_args(&opts, &new_id, Some(&settings.to_string_lossy()));
    let shell = crate::local::default_shell();
    let command = match super::command_line(
        super::ShellKind::of(&shell),
        &claude.to_string_lossy(),
        &args,
    ) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&settings);
            return Err(anyhow!(e));
        }
    };
    state.agents.add_terminal(
        Meta {
            id: agent_id.clone(),
            cwd: opts.cwd.clone(),
            permission_mode: opts.permission_mode.clone(),
            started_ms: now_ms(),
        },
        token,
        Some(session_id.clone()),
        Some(settings),
    );
    let _ = app.emit(
        STATE_EVENT,
        json!({ "id": agent_id, "state": State::Starting, "session_id": session_id }),
    );
    Ok(TerminalStart {
        agent_id,
        session_id,
        shell,
        command,
    })
}

/// The terminal tab of an interactive session closed.
pub fn terminal_closed(app: &AppHandle, state: &AppState, agent_id: &str) {
    state.agents.remove_terminal(agent_id);
    let _ = app.emit(
        STATE_EVENT,
        json!({ "id": agent_id, "state": State::Stopped }),
    );
}

/// The app is quitting: end every headless run (a child is not ended with us on Windows).
pub fn stop_all(state: &AppState) {
    for id in state.agents.run_ids() {
        stop(state, &id);
    }
}

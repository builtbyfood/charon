//! Tauri commands = the UI's API. Keep these thin; logic lives in the other modules.

use crate::connections::Node;
use crate::local::{LocalParams, LocalSession};
use crate::serial::{PortInfo, SerialSession, SerialSettings};
use crate::session::SessionInfo;
use crate::ssh::{Auth, Hop, HostKeyChanged, SshError, SshParams, SshSession};
use crate::vault::{Secret, SecretKind, SecretMeta, VaultStatus};
use crate::AppState;
use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::State;

type CmdResult<T> = Result<T, String>;

/// `{:#}` so anyhow errors print their whole chain ("connect h:22: host key
/// rejected"), not just the outermost context.
fn err<E: std::fmt::Display>(e: E) -> String {
    format!("{e:#}")
}

#[derive(Serialize)]
pub struct AppInfo {
    pub version: String,
    pub portable: bool,
    pub data_dir: String,
    /// "windows" | "macos" | "linux" — the UI gates the local sudo button (no tty
    /// password under Windows UAC).
    pub os: String,
    /// Current OS user, the login user for a local sudo prompt.
    pub user: String,
    /// CHARON_DEBUG_TICKER=1: show a plain DOM counter (WebKitGTK repaint isolation test).
    pub debug_ticker: bool,
}

#[tauri::command]
pub fn app_info(state: State<'_, AppState>) -> AppInfo {
    let os = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    AppInfo {
        version: env!("CARGO_PKG_VERSION").into(),
        portable: state.paths.portable,
        data_dir: state.paths.data_dir.display().to_string(),
        os: os.into(),
        user,
        debug_ticker: std::env::var("CHARON_DEBUG_TICKER").is_ok_and(|v| v == "1"),
    }
}

#[tauri::command]
pub async fn list_connections(state: State<'_, AppState>) -> CmdResult<Vec<Node>> {
    state.store.lock().await.all().map_err(err)
}

#[tauri::command]
pub async fn save_connection(state: State<'_, AppState>, node: Node) -> CmdResult<()> {
    state.store.lock().await.upsert(&node).map_err(err)
}

#[tauri::command]
pub async fn delete_connection(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.store.lock().await.delete(&id).map_err(err)
}

// ---------------------------------------------------------------- profile

#[tauri::command]
pub fn get_profile(state: State<'_, AppState>) -> crate::profile::Profile {
    state.profile.read().unwrap().clone()
}

/// Full replace + write to data/profiles/<name>.toml.
#[tauri::command]
pub fn save_profile(
    state: State<'_, AppState>,
    mut profile: crate::profile::Profile,
) -> CmdResult<()> {
    let mut current = state.profile.write().unwrap();
    // The window's copy may be older than what the MCP commands changed.
    profile.mcp.keep_server_settings(&current.mcp);
    crate::profile::save(&state.paths.data_dir, &profile).map_err(err)?;
    crate::repaint::configure(&profile.terminal.linux_repaint);
    *current = profile;
    Ok(())
}

// ---------------------------------------------------------------- import

/// `kind`: "ssh_config" | "putty" | "mobaxterm"; `path` overrides the default location.
#[tauri::command]
pub async fn import_connections(
    state: State<'_, AppState>,
    kind: String,
    path: Option<String>,
    policy: Option<crate::import::DupPolicy>,
) -> CmdResult<crate::import::ImportReport> {
    let source = crate::import::Source::parse_kind(&kind).map_err(err)?;
    let path = path
        .filter(|p| !p.trim().is_empty())
        .map(std::path::PathBuf::from);
    let parsed = crate::import::load(source, path.as_deref()).map_err(err)?;
    let store = state.store.lock().await;
    crate::import::apply(
        &store,
        state.vault.as_ref(),
        source,
        parsed,
        policy.unwrap_or_default(),
    )
    .map_err(err)
}

/// Parse only: what would be added and what already exists. Parsing is cheap,
/// so `import_connections` simply parses again when the user confirms.
#[tauri::command]
pub async fn import_preview(
    state: State<'_, AppState>,
    kind: String,
    path: Option<String>,
) -> CmdResult<crate::import::ImportPreview> {
    let source = crate::import::Source::parse_kind(&kind).map_err(err)?;
    let path = path
        .filter(|p| !p.trim().is_empty())
        .map(std::path::PathBuf::from);
    let parsed = crate::import::load(source, path.as_deref()).map_err(err)?;
    let store = state.store.lock().await;
    crate::import::preview(&store, &parsed).map_err(err)
}

// ---------------------------------------------------------------- vault
// Secret values never cross this boundary outward; the UI only sees names + kinds.

#[tauri::command]
pub fn vault_status(state: State<'_, AppState>) -> VaultStatus {
    state.vault.status()
}

/// Sync on purpose: scrypt takes ~1 s and Tauri runs sync commands off the async runtime.
#[tauri::command]
pub fn vault_unlock(state: State<'_, AppState>, master: String) -> CmdResult<VaultStatus> {
    state.vault.unlock(&master).map_err(err)?;
    Ok(state.vault.status())
}

#[tauri::command]
pub fn vault_list(state: State<'_, AppState>) -> CmdResult<Vec<SecretMeta>> {
    state.vault.list().map_err(err)
}

#[tauri::command]
pub fn vault_set(state: State<'_, AppState>, name: String, secret: Secret) -> CmdResult<()> {
    state.vault.set(&name, &secret).map_err(err)
}

#[tauri::command]
pub fn vault_delete(state: State<'_, AppState>, name: String) -> CmdResult<()> {
    state.vault.delete(&name).map_err(err)
}

/// Rename a credential and point every connection that used it at the new name.
/// Returns how many connections changed.
#[tauri::command]
pub async fn vault_rename(
    state: State<'_, AppState>,
    from: String,
    to: String,
) -> CmdResult<usize> {
    let to = to.trim().to_string();
    state.vault.rename(&from, &to).map_err(err)?;
    state
        .store
        .lock()
        .await
        .rename_credential(&from, &to)
        .map_err(err)
}

/// Change a credential's kind / secret / passphrase and optionally its name; fields
/// left out keep their stored values, so nothing is ever read back to the UI.
/// Returns how many connections followed a rename.
#[tauri::command]
pub async fn vault_edit(
    state: State<'_, AppState>,
    name: String,
    to: String,
    edit: crate::vault::SecretEdit,
) -> CmdResult<usize> {
    let old = state
        .vault
        .get(&name)
        .map_err(err)?
        .ok_or_else(|| format!("no credential named {name:?}"))?;
    let new = crate::vault::apply_edit(&old, &edit).map_err(err)?;
    let to = to.trim().to_string();
    if !to.is_empty() && to != name && state.vault.get(&to).map_err(err)?.is_some() {
        return Err(format!("a credential named {to:?} already exists"));
    }
    if new != old {
        state.vault.set(&name, &new).map_err(err)?;
    }
    if to.is_empty() || to == name {
        return Ok(0);
    }
    state.vault.rename(&name, &to).map_err(err)?;
    state
        .store
        .lock()
        .await
        .rename_credential(&name, &to)
        .map_err(err)
}

/// Installed monospace families (Linux: fontconfig; elsewhere empty, the UI probes).
#[tauri::command]
pub async fn font_families() -> Vec<String> {
    tokio::task::spawn_blocking(crate::fonts::mono_families)
        .await
        .unwrap_or_default()
}

/// Save the shell a connection starts (None/blank = the login shell).
#[tauri::command]
pub async fn connection_set_remote_shell(
    state: State<'_, AppState>,
    id: String,
    shell: Option<String>,
) -> CmdResult<()> {
    state
        .store
        .lock()
        .await
        .set_remote_shell(&id, shell.as_deref())
        .map_err(err)
}

#[derive(Serialize)]
pub struct HostShells {
    /// "unix" (from /etc/shells) or "windows" (from `where`).
    pub os: &'static str,
    pub shells: Vec<String>,
}

/// The shells the host of an SSH session offers, asked on an exec channel.
#[tauri::command]
pub async fn session_shells(state: State<'_, AppState>, id: String) -> CmdResult<HostShells> {
    let sess = state.sessions.get(&id).await.map_err(err)?;
    let run = |cmd: &'static str| {
        let sess = sess.clone();
        async move {
            tokio::time::timeout(std::time::Duration::from_secs(10), sess.exec_channel(cmd))
                .await
                .map_err(|_| "the host did not answer within 10s".to_string())?
                .map_err(err)
        }
    };
    let (out, code) = run("cat /etc/shells").await?;
    if code == 0 {
        return Ok(HostShells {
            os: "unix",
            shells: crate::ssh::parse_shells(&String::from_utf8_lossy(&out), true),
        });
    }
    let (out, _) = run("where pwsh powershell cmd").await?;
    let shells = crate::ssh::parse_shells(&String::from_utf8_lossy(&out), false);
    if shells.is_empty() {
        return Err("this host does not list its shells".into());
    }
    Ok(HostShells {
        os: "windows",
        shells,
    })
}

// ---------------------------------------------------------------- sessions

/// `session_open_ssh` needs one distinguishable failure: "nothing to authenticate
/// with", so the UI can ask for a password inline instead of showing an error.
#[derive(Serialize)]
pub struct OpenError {
    /// "need_credential" | "hostkey_changed" | "type_changed" | "error", or why an iLO refused
    /// (`bridge::web::ErrorKind`: "wrong_password", "no_licence", …).
    pub kind: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostkey: Option<Box<HostKeyChanged>>,
    /// need_credential: the user Charon would log in as (the connection's, else the
    /// OS user), so the prompt can show it and let it be changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
}

/// A saved node's effective settings, for a tab that opens it as `kind`.
fn settings_for(
    store: &crate::connections::Store,
    id: &str,
    kind: &str,
) -> Result<crate::connections::Settings, OpenError> {
    if let Some(now) = store.retyped(id, kind).map_err(OpenError::other)? {
        return Err(OpenError::retyped(&now));
    }
    store.effective(id).map_err(OpenError::other)
}

impl OpenError {
    /// The tab's type isn't the saved connection's any more. Nothing is opened: the
    /// settings and the login are meant for the new type.
    fn retyped(now: &crate::connections::Kind) -> Self {
        Self {
            kind: "type_changed",
            message: format!(
                "This connection is {} now. Press Reconnect to open it as that.",
                now.named()
            ),
            hostkey: None,
            user: None,
        }
    }

    fn other<E: std::fmt::Display>(e: E) -> Self {
        Self {
            kind: "error",
            message: format!("{e:#}"),
            hostkey: None,
            user: None,
        }
    }

    /// Classify a connect failure: host key mismatches get their own kind + details.
    fn connect(e: anyhow::Error) -> Self {
        match e.downcast_ref::<SshError>() {
            Some(SshError::HostKeyChanged(d)) => Self {
                kind: "hostkey_changed",
                message: format!("{e:#}"),
                hostkey: Some(Box::new(d.clone())),
                user: None,
            },
            _ => Self::other(e),
        }
    }
}

#[derive(Deserialize)]
pub struct OpenSsh {
    /// Session id chosen by the UI so it can subscribe to `ssh:hostkey:{id}`
    /// before the connection starts. Generated here if absent.
    pub id: Option<String>,
    /// Either a saved node id…
    pub node_id: Option<String>,
    /// …or ad-hoc quick-connect fields.
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    pub password: Option<String>,
    pub key_path: Option<String>,
    /// Vault entry name; overrides the node's effective credential.
    pub credential: Option<String>,
    /// Shell to start; overrides the node's `remote_shell`.
    #[serde(default)]
    pub remote_shell: Option<String>,
    pub cols: u16,
    pub rows: u16,
    /// Quick-connect `-L/-R/-D` forwards (started with the node's auto ones).
    #[serde(default)]
    pub forwards: Option<Vec<crate::forwards::Forward>>,
}

#[tauri::command]
pub async fn session_open_ssh(
    state: State<'_, AppState>,
    req: OpenSsh,
) -> Result<SessionInfo, OpenError> {
    // Resolve saved node → effective settings, quick-connect fields override.
    let eff = match &req.node_id {
        Some(id) => settings_for(&*state.store.lock().await, id, "ssh")?,
        None => Default::default(),
    };
    let saved_forwards = crate::forwards::effective(&eff);
    let host = req
        .host
        .or(eff.host)
        .ok_or_else(|| OpenError::other("host required"))?;
    let user = req.user.or(eff.user).unwrap_or_else(whoami);
    let port = req.port.or(eff.port).unwrap_or(22);

    // Inline password/key wins; otherwise the credential name resolves through the vault.
    let auth = if let Some(key) = req.key_path {
        Auth::Key {
            key,
            passphrase: req.password,
        }
    } else if let Some(pw) = req.password {
        Auth::Password(pw)
    } else if let Some(name) = req.credential.or(eff.credential) {
        match state.vault.get(&name).map_err(OpenError::other)? {
            // Take the values out; the emptied Secret is wiped when it drops.
            Some(mut s) if s.kind == SecretKind::Password => {
                Auth::Password(std::mem::take(&mut s.value))
            }
            Some(mut s) => Auth::Key {
                key: std::mem::take(&mut s.value),
                passphrase: s.key_passphrase.take(),
            },
            None => {
                return Err(OpenError {
                    kind: "need_credential",
                    message: format!("credential {name:?} is not in the vault"),
                    hostkey: None,
                    user: Some(user.clone()),
                })
            }
        }
    } else {
        return Err(OpenError {
            kind: "need_credential",
            message: "no credential".into(),
            hostkey: None,
            user: Some(user.clone()),
        });
    };

    // Jump hosts: `jump_host` names a saved node (which may itself have a jump
    // host) or is a plain `[user@]host[:port]`. Hops without their own
    // credential reuse the target's.
    let mut jumps = Vec::new();
    if let Some(j) = eff.jump_host.as_deref().filter(|j| !j.trim().is_empty()) {
        let store = state.store.lock().await;
        resolve_jumps(&store, state.vault.as_ref(), j, &user, &auth, &mut jumps, 0)?;
    }

    let id = req
        .id
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let keepalive = {
        let secs = state.profile.read().unwrap().ssh.keepalive_seconds;
        (secs > 0).then(|| std::time::Duration::from_secs(secs))
    };
    let shell = req
        .remote_shell
        .or(eff.remote_shell)
        .filter(|s| !s.trim().is_empty());
    let params = SshParams {
        host: host.clone(),
        port,
        user: user.clone(),
        auth,
        jumps,
        cols: req.cols,
        rows: req.rows,
        keepalive,
        shell: shell.clone(),
    };

    let connect = SshSession::connect(
        state.sessions.clone(),
        state.hostkeys.clone(),
        id.clone(),
        params,
    );
    // Disconnect while it connects (or asks about a host key) ends it here.
    let sess = state
        .sessions
        .off
        .unless_off(&id, connect)
        .await
        .ok_or_else(|| OpenError::other(crate::useroff::refusal(&id)))?
        .map_err(OpenError::connect)?;
    let mut info = SessionInfo::new(id, format!("{user}@{host}"), "ssh");
    info.shell_integration = eff.shell_integration.unwrap_or(true);
    info.node_id = req.node_id.clone();
    info.host = Some(host.clone());
    info.remote_shell = shell;
    if let Some(t) = crate::session::Session::tunnels(&*sess) {
        state.forwards.open_session(
            &info.id,
            t,
            saved_forwards,
            req.forwards.unwrap_or_default(),
        );
    }
    if let Err(e) = state.sessions.admit(info.clone(), sess).await {
        state.forwards.close_session(&info.id);
        return Err(OpenError::other(e));
    }
    Ok(info)
}

#[derive(Deserialize)]
pub struct OpenLocal {
    pub id: Option<String>,
    pub node_id: Option<String>,
    pub shell: Option<String>,
    pub cwd: Option<String>,
    /// Elevated shell (Windows sudo inline / `sudo -i`); see `local::elevation_for`.
    #[serde(default)]
    pub admin: bool,
    pub cols: u16,
    pub rows: u16,
}

#[tauri::command]
pub async fn session_open_local(
    state: State<'_, AppState>,
    req: OpenLocal,
) -> Result<SessionInfo, OpenError> {
    let eff = match &req.node_id {
        Some(id) => settings_for(&*state.store.lock().await, id, "local")?,
        None => Default::default(),
    };
    let id = req
        .id
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let shell = req
        .shell
        .or(eff.shell)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(crate::local::default_shell);
    let (program, args) = if req.admin {
        match crate::local::elevation_for(&shell) {
            crate::local::Elevation::Inline { program, args } => (program, args),
            crate::local::Elevation::NewWindow { why } => {
                // Best we can do: an elevated console of its own, and say why.
                #[cfg(windows)]
                crate::local::open_elevated_window(&shell).map_err(OpenError::other)?;
                return Err(OpenError::other(format!(
                    "{why}. An elevated ConPTY cannot be embedded from a non-elevated process, so the shell was opened in its own window instead."
                )));
            }
        }
    } else {
        (shell.clone(), vec![])
    };
    // Optional sudo password (Unix): the node's credential, else the bare-Local
    // profile setting. Best-effort — a missing/locked/non-password credential just
    // means no sudo button. LocalSession ignores it on Windows (UAC).
    let cred_name = eff.credential.clone().or_else(|| {
        let c = state
            .profile
            .read()
            .unwrap()
            .local
            .credential
            .trim()
            .to_string();
        (!c.is_empty()).then_some(c)
    });
    let sudo_password = cred_name.and_then(|name| match state.vault.get(&name) {
        Ok(Some(mut s)) if s.kind == SecretKind::Password => Some(std::mem::take(&mut s.value)),
        _ => None,
    });
    // Elevated, `program` is sudo: name the shell it starts, for the hidden-command syntax.
    let shell_name = req.admin.then(|| shell.clone());
    let params = LocalParams {
        shell: Some(program),
        args,
        cwd: req.cwd.or(eff.cwd),
        cols: req.cols,
        rows: req.rows,
        sudo_password,
        shell_name,
    };
    let sess = LocalSession::spawn(state.sessions.app().clone(), id.clone(), params)
        .map_err(OpenError::other)?;
    let title = if req.admin {
        format!("{} (admin)", basename(&shell))
    } else {
        basename(&sess.program)
    };
    let mut info = SessionInfo::new(id, title, "local");
    info.node_id = req.node_id.clone();
    // For MCP list_sessions and the tier rule (an elevated shell is never trusted by default).
    info.admin = req.admin;
    info.host = Some(crate::local::hostname());
    let launched = if req.admin { &shell } else { &sess.program };
    info.shell = Some(basename(launched).trim_end_matches(".exe").to_string());
    // Local shells get shell-integration too (only injected when a known shell is
    // detected from the prompt — pwsh/bash/zsh; cmd.exe is left alone).
    info.shell_integration = eff.shell_integration.unwrap_or(true);
    state
        .sessions
        .admit(info.clone(), sess)
        .await
        .map_err(OpenError::other)?;
    Ok(info)
}

fn basename(p: &str) -> String {
    std::path::Path::new(p)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string())
}

#[derive(Deserialize)]
pub struct OpenSerial {
    pub id: Option<String>,
    /// Saved node, or…
    pub node_id: Option<String>,
    /// …ad-hoc line settings (override the node's if both given).
    pub serial: Option<SerialSettings>,
    pub cols: u16,
    pub rows: u16,
}

#[tauri::command]
pub async fn session_open_serial(
    state: State<'_, AppState>,
    req: OpenSerial,
) -> Result<SessionInfo, OpenError> {
    let eff = match &req.node_id {
        Some(id) => settings_for(&*state.store.lock().await, id, "serial")?,
        None => Default::default(),
    };
    let settings = req.serial.or(eff.serial).unwrap_or_default();
    let id = req
        .id
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let sess = SerialSession::open(state.sessions.app().clone(), id.clone(), &settings)
        .map_err(OpenError::other)?;
    let info = SessionInfo::new(id, settings.label(), "serial");
    state
        .sessions
        .admit(info.clone(), sess)
        .await
        .map_err(OpenError::other)?;
    Ok(info)
}

#[tauri::command]
pub fn serial_list_ports() -> CmdResult<Vec<PortInfo>> {
    crate::serial::list_ports().map_err(err)
}

/// Turn a `jump_host` string into hops, outermost first. A saved node's own
/// jump host is followed recursively (bounded), so "web → bastion → outer" works.
fn resolve_jumps(
    store: &crate::connections::Store,
    vault: &dyn crate::vault::Vault,
    jump: &str,
    default_user: &str,
    default_auth: &Auth,
    out: &mut Vec<Hop>,
    depth: u8,
) -> Result<(), OpenError> {
    if depth > 4 {
        return Err(OpenError::other("jump host chain too deep (loop?)"));
    }
    let jump = jump.trim();
    // A saved node by name, or by exact host.
    let node = store
        .all()
        .map_err(OpenError::other)?
        .into_iter()
        .find(|n| {
            n.kind == crate::connections::Kind::Ssh
                && (n.name == jump || n.settings.host.as_deref() == Some(jump))
        });
    let (host, port, user, credential, nested) = match node {
        Some(n) => {
            let e = store.effective(&n.id).map_err(OpenError::other)?;
            let host = e
                .host
                .ok_or_else(|| OpenError::other(format!("jump host {jump:?} has no address")))?;
            (
                host,
                e.port.unwrap_or(22),
                e.user,
                e.credential,
                e.jump_host,
            )
        }
        None => {
            let (user, rest) = match jump.rsplit_once('@') {
                Some((u, r)) => (Some(u.to_string()), r),
                None => (None, jump),
            };
            let (host, port) = match rest.rsplit_once(':') {
                Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) && !h.is_empty() => (
                    h.to_string(),
                    p.parse()
                        .map_err(|_| OpenError::other(format!("bad port in jump host {jump:?}")))?,
                ),
                _ => (rest.to_string(), 22),
            };
            (host, port, user, None, None)
        }
    };
    // Outer hops first: recurse before pushing this one.
    if let Some(n) = nested.filter(|n| !n.trim().is_empty() && n.trim() != jump) {
        resolve_jumps(store, vault, &n, default_user, default_auth, out, depth + 1)?;
    }
    let auth = match credential {
        Some(name) => match vault.get(&name).map_err(OpenError::other)? {
            Some(mut s) if s.kind == SecretKind::Password => {
                Auth::Password(std::mem::take(&mut s.value))
            }
            Some(mut s) => Auth::Key {
                key: std::mem::take(&mut s.value),
                passphrase: s.key_passphrase.take(),
            },
            None => {
                return Err(OpenError::other(format!(
                    "credential {name:?} for jump host {host} is not in the vault"
                )))
            }
        },
        None => default_auth.clone(),
    };
    out.push(Hop {
        host,
        port,
        user: user.unwrap_or_else(|| default_user.to_string()),
        auth,
    });
    Ok(())
}

/// "Host was reinstalled": drop the stale entry from Charon's own known_hosts.
/// The user's ~/.ssh/known_hosts is never modified.
#[tauri::command]
pub fn hostkey_forget(state: State<'_, AppState>, host: String, port: u16) -> CmdResult<usize> {
    state.hostkeys.forget(&host, port).map_err(err)
}

/// UI's reply to an `ssh:hostkey:{id}` prompt.
#[tauri::command]
pub async fn ssh_hostkey_answer(
    state: State<'_, AppState>,
    id: String,
    accept: bool,
) -> CmdResult<()> {
    state
        .sessions
        .answer_hostkey(&id, accept)
        .await
        .map_err(err)
}

/// The UI detected the remote shell from its prompt; remember it on the session.
#[tauri::command]
pub async fn session_set_shell(
    state: State<'_, AppState>,
    id: String,
    shell: Option<String>,
) -> CmdResult<()> {
    state.sessions.set_shell(&id, shell).await.map_err(err)
}

/// The shell reported its cwd over OSC 7.
#[tauri::command]
pub async fn session_set_cwd(
    state: State<'_, AppState>,
    id: String,
    cwd: Option<String>,
) -> CmdResult<()> {
    state.sessions.set_cwd(&id, cwd).await.map_err(err)
}

#[tauri::command]
pub async fn session_write(
    state: State<'_, AppState>,
    id: String,
    data_b64: String,
) -> CmdResult<()> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_b64)
        .map_err(err)?;
    // xterm answering the shell's cursor query (pwsh asks at every prompt) is not
    // the user typing; counted as typing it would hold off MCP run_command for 3 s.
    if !crate::hidden::is_terminal_report(&bytes) {
        state.sessions.mark_user_write(&id).await;
    }
    state
        .sessions
        .get(&id)
        .await
        .map_err(err)?
        .write(&bytes)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn session_resize(
    state: State<'_, AppState>,
    id: String,
    cols: u16,
    rows: u16,
) -> CmdResult<()> {
    state
        .sessions
        .get(&id)
        .await
        .map_err(err)?
        .resize(cols, rows)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn session_close(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.mcp.tabs.remove(&id);
    end_session(&state, &id).await;
    Ok(())
}

/// The user disconnected a terminal tab that stays open: as closing it, but a connect
/// under way or waiting for a host key answer ends too, and an agent that calls on the
/// session is told by whom it was ended (`useroff.rs`). Reconnect starts a new session.
#[tauri::command]
pub async fn session_disconnect(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.sessions.off.mark(&id);
    state.sessions.cancel_hostkey_prompt(&id).await;
    end_session(&state, &id).await;
    tracing::info!(session = %id, "disconnected by the user");
    Ok(())
}

/// End a session and everything that is only its own: forwards, an agent's claim, root
/// SFTP, the connection with its jump hosts (or the shell, or the port).
async fn end_session(state: &AppState, id: &str) {
    state.forwards.close_session(id);
    if state.mcp.claims.forget(id) {
        crate::mcp::claims_changed(state.sessions.app(), &state.mcp);
    }
    state.sudo_fs.lock().await.remove(id);
    state.sessions.end(id).await;
    crate::session::SessionManager::release(state.sessions.app(), id);
}

// ---- moving a tab between windows (tabmove.rs)

/// Park a session's output while its tab is in flight.
#[tauri::command]
pub fn session_hold(app: tauri::AppHandle, id: String) {
    crate::session::SessionManager::hold(&app, &id);
}

/// The tab landed: emit what was held.
#[tauri::command]
pub fn session_release(app: tauri::AppHandle, id: String) {
    crate::session::SessionManager::release(&app, &id);
}

#[tauri::command]
pub fn tab_stash(state: State<'_, AppState>, json: String) -> String {
    state.tab_stash.put(json)
}

#[tauri::command]
pub fn tab_take(state: State<'_, AppState>, token: String) -> CmdResult<String> {
    state
        .tab_stash
        .take(&token)
        .ok_or_else(|| "that tab is no longer waiting to be moved".to_string())
}

#[derive(Serialize)]
pub struct DropTarget {
    /// Another Charon window under the cursor, if any.
    pub window: Option<String>,
    /// Cursor, physical screen pixels.
    pub x: f64,
    pub y: f64,
}

/// Where a tab dragged out of `from` was let go: over another window, or empty space.
#[tauri::command]
pub fn tab_drop_target(app: tauri::AppHandle, from: String) -> CmdResult<DropTarget> {
    use tauri::Manager;
    let p = app.cursor_position().map_err(err)?;
    let wins: Vec<(String, crate::tabmove::Rect)> = app
        .webview_windows()
        .into_iter()
        .filter(|(_, w)| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
        .filter_map(|(l, w)| {
            let pos = w.outer_position().ok()?;
            let size = w.outer_size().ok()?;
            Some((
                l,
                crate::tabmove::Rect {
                    x: pos.x,
                    y: pos.y,
                    w: size.width,
                    h: size.height,
                },
            ))
        })
        .collect();
    let window = crate::tabmove::window_at(&wins, &from, p.x, p.y).map(str::to_string);
    Ok(DropTarget {
        window,
        x: p.x,
        y: p.y,
    })
}

/// Open a new window for the stashed tab `token`, its top-left near (x, y)
/// (physical pixels), `width`×`height` logical. The window reads the token back
/// from its label. Async: building a window inside a sync command deadlocks on Windows.
#[tauri::command]
pub async fn tab_window_open(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    token: String,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> CmdResult<String> {
    let label = format!("tab-{token}");
    // Same webview profile as the main window (portable: data/webview).
    let mut b =
        tauri::WebviewWindowBuilder::new(&app, &label, tauri::WebviewUrl::App("index.html".into()));
    if let Some(dir) = state.paths.webview_data_dir() {
        b = b.data_directory(dir);
    }
    // Same browser arguments as the main window (a WebView2 profile requires it).
    #[cfg(windows)]
    {
        b = b.additional_browser_args(crate::paths::WEBVIEW2_ARGS);
    }
    let w = b
        .title("Charon")
        .inner_size(width.max(500.0), height.max(300.0))
        .min_inner_size(500.0, 300.0)
        .visible(false)
        .build()
        .map_err(err)?;
    // Grab point a little inside the new window's title bar.
    let _ = w.set_position(tauri::PhysicalPosition::new(
        (x - 80.0) as i32,
        (y - 12.0) as i32,
    ));
    let _ = w.show();
    let _ = w.set_focus();
    Ok(label)
}

#[derive(Serialize, Clone)]
struct AdoptMsg {
    token: String,
    x: f64,
    y: f64,
}

/// Hand the stashed tab `token` to the existing window `label`, dropped at (x, y).
#[tauri::command]
pub fn tab_send(
    app: tauri::AppHandle,
    label: String,
    token: String,
    x: f64,
    y: f64,
) -> CmdResult<()> {
    use tauri::{Emitter, Manager};
    app.emit_to(label.as_str(), "tab:adopt", AdoptMsg { token, x, y })
        .map_err(err)?;
    crate::session::wake_ui();
    if let Some(w) = app.get_webview_window(&label) {
        let _ = w.set_focus();
    }
    Ok(())
}

/// The tabs the previous run left open, window label → that window's list.
#[tauri::command]
pub fn tabs_saved(
    state: State<'_, AppState>,
) -> std::collections::BTreeMap<String, serde_json::Value> {
    state.open_tabs.saved()
}

/// The calling window's current tabs, kept for the next start.
#[tauri::command]
pub fn tabs_save(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    tabs: serde_json::Value,
) -> CmdResult<()> {
    state.open_tabs.set(window.label(), tabs).map_err(err)
}

/// The calling window's MultiExec roles (session id → "source" | "target"), for MCP.
#[tauri::command]
pub fn broadcast_roles(
    state: State<'_, AppState>,
    window: tauri::WebviewWindow,
    roles: std::collections::HashMap<String, String>,
) {
    state.broadcast.set(window.label(), roles);
}

/// A tab window whose last tab left closes itself.
#[tauri::command]
pub fn window_close_self(window: tauri::WebviewWindow) -> CmdResult<()> {
    window.close().map_err(err)
}

/// Send session `id`'s output (and its close) to this channel.
#[tauri::command]
pub fn session_attach(id: String, channel: tauri::ipc::Channel<crate::session::OutMsg>) {
    crate::session::SessionManager::attach(&id, channel);
}

/// The debug ticker changed the page: repaint like after output. Returns the
/// repaint mode in effect ("off" on other OSes).
#[tauri::command]
pub fn repaint_poke() -> &'static str {
    crate::repaint::poke("ticker");
    crate::repaint::mode().name()
}

/// Output timing trace: `on` switches it, the result is the current state.
#[tauri::command]
pub fn trace_output(on: Option<bool>) -> bool {
    use std::sync::atomic::Ordering;
    if let Some(on) = on {
        crate::session::TRACE.store(on, Ordering::Relaxed);
    }
    crate::session::TRACE.load(Ordering::Relaxed)
}

/// A `[charon]` console line from a window, copied to stdout so release builds
/// (no devtools) can be diagnosed from a terminal.
#[tauri::command]
pub fn log_frontend(window: tauri::WebviewWindow, level: String, msg: String) {
    let w = window.label();
    match level.as_str() {
        "error" => tracing::error!(target: "charon::ui", "{w}: {msg}"),
        "warn" => tracing::warn!(target: "charon::ui", "{w}: {msg}"),
        _ => tracing::info!(target: "charon::ui", "{w}: {msg}"),
    }
}

#[tauri::command]
pub async fn clipboard_read(app: tauri::AppHandle) -> CmdResult<String> {
    crate::clipboard::read_text(&app).await.map_err(err)
}

#[tauri::command]
pub async fn clipboard_write(app: tauri::AppHandle, text: String) -> CmdResult<()> {
    crate::clipboard::write_text(&app, text).await.map_err(err)
}

fn whoami() -> String {
    std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "root".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connections::{Kind, Settings, Store};
    use crate::vault::{FileVault, Vault};
    use std::path::Path;

    fn node(id: &str, name: &str, parent: Option<&str>, settings: Settings) -> Node {
        Node {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            kind: Kind::Ssh,
            name: name.into(),
            sort: 0,
            settings,
        }
    }

    fn hops(
        store: &Store,
        vault: &dyn crate::vault::Vault,
        jump: &str,
    ) -> Vec<(String, u16, String, bool)> {
        let mut out = Vec::new();
        resolve_jumps(
            store,
            vault,
            jump,
            "deflt",
            &Auth::Password("pw".into()),
            &mut out,
            0,
        )
        .map_err(|e| e.message)
        .unwrap();
        out.into_iter()
            .map(|h| {
                (
                    h.host,
                    h.port,
                    h.user,
                    matches!(h.auth, Auth::Password(ref p) if p == "pw"),
                )
            })
            .collect()
    }

    /// A tab opens its saved connection only as the type it has now: each pair.
    #[test]
    fn a_connection_opens_only_as_the_type_it_is_now() {
        const ALL: [Kind; 6] = [
            Kind::Ssh,
            Kind::Local,
            Kind::Serial,
            Kind::Rdp,
            Kind::Vnc,
            Kind::Ilo,
        ];
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("t.db")).unwrap();
        for now in &ALL {
            store
                .upsert(&Node {
                    id: "n".into(),
                    kind: now.clone(),
                    name: "n".into(),
                    ..Default::default()
                })
                .unwrap();
            for tab in &ALL {
                match settings_for(&store, "n", tab.word()) {
                    Ok(_) => assert_eq!(now, tab),
                    Err(e) => {
                        assert_ne!(now, tab);
                        assert_eq!(e.kind, "type_changed");
                        assert!(e.message.contains(now.named()), "{}", e.message);
                    }
                }
            }
        }
        // A deleted one is an error of its own, as before.
        assert_ne!(
            settings_for(&store, "gone", "ssh").err().map(|e| e.kind),
            Some("type_changed")
        );
    }

    #[test]
    fn plain_jump_strings_parse_and_reuse_target_auth() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let vault = FileVault::open(tempfile::tempdir().unwrap().path());
        assert_eq!(
            hops(&store, &vault, "bastion"),
            vec![("bastion".into(), 22, "deflt".into(), true)]
        );
        assert_eq!(
            hops(&store, &vault, "ops@bastion:2222"),
            vec![("bastion".into(), 2222, "ops".into(), true)]
        );
        assert_eq!(
            hops(&store, &vault, "  ops@10.0.0.1 "),
            vec![("10.0.0.1".into(), 22, "ops".into(), true)]
        );
    }

    #[test]
    fn saved_node_chain_resolves_outermost_first_with_its_own_credential() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let vault = FileVault::open(dir.path());
        vault.unlock("m").unwrap();
        vault
            .set(
                "bastion-key",
                &Secret {
                    kind: SecretKind::Key,
                    value: "/k".into(),
                    key_passphrase: None,
                },
            )
            .unwrap();
        store
            .upsert(&node(
                "outer",
                "outer",
                None,
                Settings {
                    host: Some("outer.example".into()),
                    user: Some("o".into()),
                    ..Default::default()
                },
            ))
            .unwrap();
        store
            .upsert(&node(
                "bastion",
                "bastion",
                None,
                Settings {
                    host: Some("b.example".into()),
                    port: Some(2200),
                    credential: Some("bastion-key".into()),
                    jump_host: Some("outer".into()),
                    ..Default::default()
                },
            ))
            .unwrap();

        let mut out = Vec::new();
        resolve_jumps(
            &store,
            &vault,
            "bastion",
            "deflt",
            &Auth::Password("pw".into()),
            &mut out,
            0,
        )
        .map_err(|e| e.message)
        .unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(
            (out[0].host.as_str(), out[0].user.as_str()),
            ("outer.example", "o")
        );
        assert!(
            matches!(out[0].auth, Auth::Password(_)),
            "no credential → target's auth"
        );
        assert_eq!(
            (out[1].host.as_str(), out[1].port, out[1].user.as_str()),
            ("b.example", 2200, "deflt")
        );
        assert!(matches!(out[1].auth, Auth::Key { ref key, .. } if key == "/k"));
    }

    #[test]
    fn jump_loops_are_cut() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let vault = FileVault::open(tempfile::tempdir().unwrap().path());
        store
            .upsert(&node(
                "a",
                "a",
                None,
                Settings {
                    host: Some("a.h".into()),
                    jump_host: Some("b".into()),
                    ..Default::default()
                },
            ))
            .unwrap();
        store
            .upsert(&node(
                "b",
                "b",
                None,
                Settings {
                    host: Some("b.h".into()),
                    jump_host: Some("a".into()),
                    ..Default::default()
                },
            ))
            .unwrap();
        let mut out = Vec::new();
        let err = resolve_jumps(
            &store,
            &vault,
            "a",
            "u",
            &Auth::Password("p".into()),
            &mut out,
            0,
        )
        .err()
        .unwrap();
        assert!(err.message.contains("too deep"), "{}", err.message);
    }
}

// ---------------------------------------------------------------- files (SFTP pane / editor)
// `session` = None means the local disk (editor opening a local file); a local PTY
// session also resolves to the local disk, an SSH session to its SFTP subsystem.

// `via` = "shell" routes through the interactive shell (ShellFs) instead of the
// session's own file access — for browsing as root after `sudo -i`.
async fn fs_for(
    state: &AppState,
    session: Option<&str>,
    via: Option<&str>,
) -> CmdResult<std::sync::Arc<dyn crate::sftp::Fs>> {
    match session.filter(|s| !s.is_empty()) {
        None => Ok(std::sync::Arc::new(crate::sftp::LocalFs)),
        Some(id) => match via {
            // Root SFTP over sudo (P6): opened by sftp_sudo_open, cached in AppState.
            Some("sudo") => state
                .sudo_fs
                .lock()
                .await
                .get(id)
                .cloned()
                .ok_or_else(|| "no sudo SFTP session; open one first".to_string()),
            Some("shell") => Ok(std::sync::Arc::new(crate::sftp::ShellFs {
                session: state.sessions.get(id).await.map_err(err)?,
            })),
            _ => state
                .sessions
                .get(id)
                .await
                .map_err(err)?
                .fs()
                .await
                .map_err(err),
        },
    }
}

/// Standard sftp-server locations, then $PATH.
const SFTP_SERVER_PROBE: &str = "for p in /usr/lib/openssh/sftp-server /usr/libexec/openssh/sftp-server /usr/lib/sftp-server \"$(command -v sftp-server 2>/dev/null)\"; do [ -x \"$p\" ] && { printf %s \"$p\"; break; }; done";

/// Outcome of a sudo-sftp attempt — always Ok so the UI can show why it fell back
/// (the reason also goes to the log). `ok=false` means use the shell backend.
#[derive(serde::Serialize)]
pub struct SudoOutcome {
    pub ok: bool,
    /// The sftp-server path that was probed, or None if not found.
    pub probe: Option<String>,
    /// "ok" | "refused" | "timeout" | "skipped" | "error"
    pub sudo: &'static str,
    pub reason: String,
}

/// Open a root SFTP session over sudo. `password` is used if given, else the
/// session's own SSH password (never returned to the UI). On success later
/// sftp_* calls with via="sudo" go through it. A live channel is reused, so the
/// pane and editor documents bound to sudo share one (and one password ask).
#[tauri::command]
pub async fn sftp_sudo_open(
    state: State<'_, AppState>,
    session: String,
    password: Option<String>,
) -> CmdResult<SudoOutcome> {
    let existing = state.sudo_fs.lock().await.get(&session).cloned();
    if let Some(fs) = existing {
        if fs.home().await.is_ok() {
            return Ok(SudoOutcome {
                ok: true,
                probe: None,
                sudo: "ok",
                reason: "reused".into(),
            });
        }
        state.sudo_fs.lock().await.remove(&session);
    }
    let sess = state.sessions.get(&session).await.map_err(err)?;
    // Probe on its own exec channel, not the interactive shell, so this works while
    // the terminal is busy (Retry as sudo from vim). Capped like the sudo handshake.
    let probe = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        sess.exec_channel(SFTP_SERVER_PROBE),
    )
    .await;
    let (out, code) = match probe {
        Ok(r) => r.map_err(err)?,
        Err(_) => {
            return Ok(SudoOutcome {
                ok: false,
                probe: None,
                sudo: "timeout",
                reason: "sftp-server probe did not finish within 10s".into(),
            })
        }
    };
    let server = crate::hidden::strip_escapes(&String::from_utf8_lossy(&out))
        .trim()
        .to_string();
    if server.is_empty() {
        tracing::warn!(session = %session, probe_exit = code, "sudo-sftp: probe=none");
        return Ok(SudoOutcome {
            ok: false,
            probe: None,
            sudo: "skipped",
            reason: "sftp-server not found on the host".into(),
        });
    }
    let pw = match password.filter(|p| !p.is_empty()) {
        Some(p) => p,
        None => sess
            .ssh_password()
            .await
            .ok_or_else(|| "a sudo password is required".to_string())?,
    };
    // sudo can hang forever if the host has `Defaults requiretty` (no tty on an
    // exec channel) or is waiting on a prompt; cap the handshake.
    let outcome = match tokio::time::timeout(
        std::time::Duration::from_secs(12),
        sess.sudo_fs(&pw, &server),
    )
    .await
    {
        Ok(Ok(fs)) => {
            state.sudo_fs.lock().await.insert(session.clone(), fs);
            SudoOutcome {
                ok: true,
                probe: Some(server.clone()),
                sudo: "ok",
                reason: String::new(),
            }
        }
        Ok(Err(e)) => {
            let reason = format!("{e:#}");
            let low = reason.to_lowercase();
            // requiretty, a wrong password, or no sudo-able sftp-server: refused.
            let sudo = if low.contains("tty")
                || low.contains("incorrect")
                || low.contains("try again")
                || low.contains("authentication")
                || low.contains("eof")
                || low.contains("version")
                || low.contains("did not start")
            {
                "refused"
            } else {
                "error"
            };
            SudoOutcome {
                ok: false,
                probe: Some(server.clone()),
                sudo,
                reason,
            }
        }
        Err(_) => SudoOutcome {
            ok: false,
            probe: Some(server.clone()),
            sudo: "timeout",
            reason: "sudo did not respond within 12s (requiretty, or waiting on a prompt?)".into(),
        },
    };
    tracing::info!(session = %session, probe = %server, sudo = outcome.sudo, reason = %outcome.reason, "sudo-sftp");
    Ok(outcome)
}

/// Whether the session has a stored SSH password sudo could reuse (for the UI's
/// "use saved password" offer). The password itself never crosses this boundary.
#[tauri::command]
pub async fn sftp_sudo_has_password(
    state: State<'_, AppState>,
    session: String,
) -> CmdResult<bool> {
    Ok(state
        .sessions
        .get(&session)
        .await
        .map_err(err)?
        .ssh_password()
        .await
        .is_some())
}

#[tauri::command]
pub async fn sftp_sudo_clear(state: State<'_, AppState>, session: String) -> CmdResult<()> {
    state.sudo_fs.lock().await.remove(&session);
    Ok(())
}

/// Answer a sudo/su password prompt in the terminal with the session's stored
/// password (password auth). The password is written straight to the session and
/// never crosses to the UI or a log. Returns whether anything was sent.
#[tauri::command]
pub async fn sudo_send_password(state: State<'_, AppState>, session: String) -> CmdResult<bool> {
    let sess = state.sessions.get(&session).await.map_err(err)?;
    let Some(pw) = sess.ssh_password().await else {
        tracing::info!(session = %session, "sudo: send requested but no stored password");
        return Ok(false);
    };
    let mut line = pw.into_bytes();
    line.push(b'\n');
    sess.write(&line).await.map_err(err)?;
    tracing::info!(session = %session, "sudo: password sent to prompt");
    Ok(true)
}

#[tauri::command]
pub async fn sftp_home(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
) -> CmdResult<String> {
    fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .home()
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn sftp_list(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    path: String,
) -> CmdResult<crate::sftp::Listing> {
    fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .list(&path)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn sftp_stat(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    path: String,
) -> CmdResult<crate::sftp::Entry> {
    fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .stat(&path)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn sftp_mkdir(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    path: String,
) -> CmdResult<()> {
    fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .mkdir(&path)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn sftp_rename(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    from: String,
    to: String,
) -> CmdResult<()> {
    fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .rename(&from, &to)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn sftp_delete(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    path: String,
    is_dir: bool,
) -> CmdResult<()> {
    fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .delete(&path, is_dir)
        .await
        .map_err(err)
}

#[tauri::command]
pub async fn sftp_chmod(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    path: String,
    mode: u32,
) -> CmdResult<()> {
    fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .chmod(&path, mode)
        .await
        .map_err(err)
}

/// Runs the transfer to completion (progress arrives as `sftp:progress` events
/// keyed by `transfer`); the result is the final verdict.
async fn run_transfer<F, Fut>(state: &AppState, transfer: &str, f: F) -> CmdResult<()>
where
    F: FnOnce(crate::sftp::Transfer) -> Fut,
    Fut: std::future::Future<Output = (crate::sftp::Transfer, anyhow::Result<()>)>,
{
    let flag = state.transfers.start(transfer);
    let app = state.sessions.app().clone();
    let emit = move |p: crate::sftp::Progress| {
        let _ = tauri::Emitter::emit(&app, "sftp:progress", p);
        crate::session::wake_ui();
    };
    let t = crate::sftp::Transfer::new(transfer.to_string(), Some(Box::new(emit)), flag);
    let (t, r) = f(t).await;
    state.transfers.finish(transfer);
    match r {
        Ok(()) => {
            t.report(0, 0, "done", None);
            Ok(())
        }
        Err(e) => {
            let state_name = if t.cancelled() { "cancelled" } else { "error" };
            t.report(0, 0, state_name, Some(format!("{e:#}")));
            Err(format!("{e:#}"))
        }
    }
}

#[tauri::command]
pub async fn sftp_get(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    transfer: String,
    remote: String,
    local: String,
) -> CmdResult<()> {
    let fs = fs_for(&state, session.as_deref(), via.as_deref()).await?;
    run_transfer(&state, &transfer, |t| async move {
        let r = fs.download(&remote, std::path::Path::new(&local), &t).await;
        (t, r)
    })
    .await
}

#[tauri::command]
pub async fn sftp_put(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    transfer: String,
    local: String,
    remote: String,
) -> CmdResult<()> {
    let fs = fs_for(&state, session.as_deref(), via.as_deref()).await?;
    run_transfer(&state, &transfer, |t| async move {
        let r = fs.upload(std::path::Path::new(&local), &remote, &t).await;
        (t, r)
    })
    .await
}

#[tauri::command]
pub fn sftp_cancel(state: State<'_, AppState>, transfer: String) -> bool {
    state.transfers.cancel(&transfer)
}

/// Options for a recursive/multi-item transfer, minus `parallel` which comes from
/// the profile (`files.parallel_transfers`).
#[derive(serde::Deserialize)]
pub struct TreeArgs {
    pub follow_symlinks: bool,
    pub preserve_mode: bool,
    pub preserve_mtime: bool,
    pub conflict: crate::transfer::Conflict,
}

/// A tree-transfer progress event tagged with its transfer id, emitted as `sftp:tree`.
#[derive(Clone, serde::Serialize)]
struct TreeMsg {
    transfer: String,
    #[serde(flatten)]
    event: crate::transfer::TreeEvent,
}

/// Build the shared bits for a tree transfer: the cancel flag, resolved options,
/// and a reporter that emits `sftp:tree` events.
fn tree_setup(
    state: &AppState,
    transfer: &str,
    args: TreeArgs,
) -> (
    std::sync::Arc<std::sync::atomic::AtomicBool>,
    crate::transfer::TreeOpts,
    crate::transfer::Reporter,
) {
    let flag = state.transfers.start(transfer);
    let parallel = state
        .profile
        .read()
        .unwrap()
        .files
        .parallel_transfers
        .max(1) as usize;
    let opts = crate::transfer::TreeOpts {
        parallel,
        follow_symlinks: args.follow_symlinks,
        preserve_mode: args.preserve_mode,
        preserve_mtime: args.preserve_mtime,
        conflict: args.conflict,
    };
    let app = state.sessions.app().clone();
    let tid = transfer.to_string();
    let report: crate::transfer::Reporter = std::sync::Arc::new(move |event| {
        let _ = tauri::Emitter::emit(
            &app,
            "sftp:tree",
            TreeMsg {
                transfer: tid.clone(),
                event,
            },
        );
        crate::session::wake_ui();
    });
    (flag, opts, report)
}

/// Recursively download `remote` (file or directory) into local `dest_dir`.
/// `only` (retry) restricts to those `rel` paths.
#[allow(clippy::too_many_arguments)] // a Tauri command: each argument is an IPC field
#[tauri::command]
pub async fn sftp_get_tree(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    transfer: String,
    remote: String,
    dest_dir: String,
    opts: TreeArgs,
    only: Option<Vec<String>>,
) -> CmdResult<()> {
    let fs = fs_for(&state, session.as_deref(), via.as_deref()).await?;
    let (flag, topts, report) = tree_setup(&state, &transfer, opts);
    let only = only.map(|v| v.into_iter().collect::<std::collections::HashSet<_>>());
    let r = crate::transfer::download_tree(
        fs,
        &remote,
        std::path::Path::new(&dest_dir),
        &topts,
        flag,
        report,
        only.as_ref(),
    )
    .await;
    state.transfers.finish(&transfer);
    r.map_err(err)
}

/// Recursively upload local `local` (file or directory) into remote `dest_dir`.
#[allow(clippy::too_many_arguments)] // a Tauri command: each argument is an IPC field
#[tauri::command]
pub async fn sftp_put_tree(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    transfer: String,
    local: String,
    dest_dir: String,
    opts: TreeArgs,
    only: Option<Vec<String>>,
) -> CmdResult<()> {
    let fs = fs_for(&state, session.as_deref(), via.as_deref()).await?;
    let (flag, topts, report) = tree_setup(&state, &transfer, opts);
    let only = only.map(|v| v.into_iter().collect::<std::collections::HashSet<_>>());
    let r = crate::transfer::upload_tree(
        fs,
        std::path::Path::new(&local),
        &dest_dir,
        &topts,
        flag,
        report,
        only.as_ref(),
    )
    .await;
    state.transfers.finish(&transfer);
    r.map_err(err)
}

/// Copy `src` (file or directory) into `dest_dir` on the same filesystem, as a
/// tracked tree transfer (`sftp:tree` events).
#[allow(clippy::too_many_arguments)] // a Tauri command: each argument is an IPC field
#[tauri::command]
pub async fn sftp_copy_tree(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    transfer: String,
    src: String,
    dest_dir: String,
    opts: TreeArgs,
    only: Option<Vec<String>>,
) -> CmdResult<()> {
    let fs = fs_for(&state, session.as_deref(), via.as_deref()).await?;
    let (flag, topts, report) = tree_setup(&state, &transfer, opts);
    let only = only.map(|v| v.into_iter().collect::<std::collections::HashSet<_>>());
    let r =
        crate::transfer::copy_tree(fs, &src, &dest_dir, &topts, flag, report, only.as_ref()).await;
    state.transfers.finish(&transfer);
    r.map_err(err)
}

/// One item of `sftp_move`: the new path, or why it did not move.
#[derive(Serialize)]
pub struct Moved {
    pub from: String,
    /// None = skipped (exists, conflict "skip") or failed (`error`).
    pub to: Option<String>,
    pub error: Option<String>,
}

/// Move items into `dest_dir` on the same filesystem; each item succeeds or fails
/// on its own.
#[tauri::command]
pub async fn sftp_move(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    paths: Vec<String>,
    dest_dir: String,
    conflict: crate::transfer::Conflict,
) -> CmdResult<Vec<Moved>> {
    let fs = fs_for(&state, session.as_deref(), via.as_deref()).await?;
    let mut out = Vec::new();
    for from in paths {
        match crate::transfer::move_item(fs.as_ref(), &from, &dest_dir, conflict).await {
            Ok(to) => out.push(Moved {
                from,
                to,
                error: None,
            }),
            Err(e) => out.push(Moved {
                from,
                to: None,
                error: Some(format!("{e:#}")),
            }),
        }
    }
    Ok(out)
}

/// Delete a file, symlink or whole directory tree.
#[tauri::command]
pub async fn sftp_delete_tree(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    path: String,
) -> CmdResult<()> {
    let p = path.trim_end_matches(['/', '\\']);
    if p.is_empty() || p.ends_with(':') {
        return Err(format!("refusing to delete {path:?}"));
    }
    fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .remove_tree(&path)
        .await
        .map_err(err)
}

// ---------------------------------------------------------------- editor

/// Editor files are held in memory: refuse anything larger than this.
const EDITOR_LIMIT: u64 = 64 * 1024 * 1024;

#[tauri::command]
pub async fn file_read(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    path: String,
) -> CmdResult<crate::textfile::TextFile> {
    let bytes = fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .read(&path, EDITOR_LIMIT)
        .await
        .map_err(err)?;
    if crate::textfile::looks_binary(&bytes) {
        return Err(format!("{path} looks like a binary file"));
    }
    Ok(crate::textfile::decode(&bytes))
}

/// Atomic replace through `Fs::write` (temp file + rename).
#[tauri::command]
pub async fn file_write(
    state: State<'_, AppState>,
    session: Option<String>,
    via: Option<String>,
    path: String,
    text: String,
    encoding: crate::textfile::Encoding,
    eol: crate::textfile::Eol,
) -> CmdResult<u64> {
    let bytes = crate::textfile::encode(&text, encoding, eol);
    fs_for(&state, session.as_deref(), via.as_deref())
        .await?
        .write(&path, &bytes)
        .await
        .map_err(err)?;
    Ok(bytes.len() as u64)
}

// ---------------------------------------------------------------- docs / flag help (P5)

/// Cache dir for `<cmd> --help` output, one file per command basename.
fn help_cache_dir(state: &AppState) -> std::path::PathBuf {
    state.paths.data_dir.join("help-cache")
}

/// Only cache/lookup safe command basenames (no path separators / metacharacters).
fn safe_cmd(cmd: &str) -> Option<String> {
    let base = cmd.rsplit(['/', '\\']).next().unwrap_or(cmd);
    if !base.is_empty()
        && base
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '+'))
    {
        Some(base.to_string())
    } else {
        None
    }
}

/// `<cmd> --help` over the session, hidden and cached per host in data/help-cache.
/// Returns "" when the command has no --help; the UI then relies on tldr alone.
#[tauri::command]
pub async fn help_fetch(
    state: State<'_, AppState>,
    session: String,
    cmd: String,
) -> CmdResult<String> {
    let base = safe_cmd(&cmd).ok_or_else(|| "unsafe command name".to_string())?;
    // Cache key includes the host so two boxes don't share a version's flags.
    let key = format!("{}@{base}", session.get(..8).unwrap_or(&session));
    let path = help_cache_dir(&state).join(&key);
    if let Ok(text) = tokio::fs::read_to_string(&path).await {
        return Ok(text);
    }
    let sess = state.sessions.get(&session).await.map_err(err)?;
    // Try --help then -h; strip escapes, keep it bounded.
    let script = format!(
        "{b} --help 2>&1 || {b} -h 2>&1 || true",
        b = crate::hidden::sq(&base)
    );
    // Own exec channel, never the interactive shell: a hidden command there starts
    // with Ctrl+U, which would wipe the line the user is typing the flag on.
    let line = format!("{script} | head -n 300");
    let run = sess.exec_channel(&line);
    let (out, _) = tokio::time::timeout(std::time::Duration::from_secs(10), run)
        .await
        .map_err(|_| "--help did not finish within 10s".to_string())?
        .map_err(err)?;
    let text = crate::hidden::strip_escapes(&String::from_utf8_lossy(&out));
    let _ = tokio::fs::create_dir_all(help_cache_dir(&state)).await;
    let _ = tokio::fs::write(&path, &text).await;
    Ok(text)
}

// ---------------------------------------------------------------- MCP (R2-4)

#[derive(Serialize)]
pub struct McpStatus {
    pub enabled: bool,
    pub running: bool,
    /// Where the server listens now.
    pub port: Option<u16>,
    /// The port in the settings; 0 = none chosen yet.
    pub saved_port: u16,
    /// The saved port is taken: `port` is a temporary one.
    pub busy: Option<crate::mcp::steady::Busy>,
    pub token: String,
    pub token_kept: Option<crate::mcp::steady::Kept>,
    pub new_token_at_start: bool,
    /// The chosen port could not be saved: why.
    pub port_unsaved: Option<String>,
    pub default_tier: String,
}

#[tauri::command]
pub async fn mcp_status(state: State<'_, AppState>) -> CmdResult<McpStatus> {
    let m = state.profile.read().unwrap().mcp.clone();
    // Whoever never turned the server on gets no token file.
    if m.enabled || crate::mcp::steady::has_token(&state.paths.data_dir) {
        crate::mcp::load_token(&state).await;
    }
    Ok(McpStatus {
        enabled: m.enabled,
        running: state.mcp.is_running(),
        port: *state.mcp.port.lock().await,
        saved_port: m.port,
        busy: state.mcp.port_busy.lock().await.clone(),
        token: state.mcp.token.lock().await.clone(),
        token_kept: state.mcp.token_kept.lock().await.clone(),
        new_token_at_start: m.new_token_at_start,
        port_unsaved: state.mcp.port_unsaved.lock().await.clone(),
        default_tier: m.default_tier,
    })
}

/// Persist `enabled` in the profile and start/stop the server to match.
#[tauri::command]
pub async fn mcp_set_enabled(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    enabled: bool,
) -> CmdResult<McpStatus> {
    crate::mcp::change_settings(&state, |m| m.enabled = enabled).map_err(err)?;
    if enabled {
        crate::mcp::start(&app, &state, crate::mcp::steady::SHORT_PATIENCE)
            .await
            .map_err(err)?;
    } else {
        crate::mcp::stop(&state).await;
    }
    mcp_status(state).await
}

/// Stop and start a running server, so that a new port or token takes effect.
async fn mcp_restart(app: &tauri::AppHandle, state: &AppState) -> CmdResult<()> {
    if state.mcp.is_running() {
        crate::mcp::stop(state).await;
        crate::mcp::start(app, state, crate::mcp::steady::SHORT_PATIENCE)
            .await
            .map_err(err)?;
    }
    Ok(())
}

/// New bearer token; restarts the endpoint so it takes effect. The old one is refused
/// from then on, also on connections that are open.
#[tauri::command]
pub async fn mcp_regen_token(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<McpStatus> {
    crate::mcp::new_token(&state).await;
    mcp_restart(&app, &state).await?;
    mcp_status(state).await
}

/// Change the saved port: `port`, or a new free one (None). If the saved port was taken,
/// the token changes too: another copy of Charon may have the same one (a copied data
/// folder), or a client may have sent it to the program that took the port.
#[tauri::command]
pub async fn mcp_set_port(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    port: Option<u32>,
) -> CmdResult<McpStatus> {
    use crate::mcp::steady;
    let saved = state.profile.read().unwrap().mcp.port;
    let was_busy = state.mcp.port_busy.lock().await.is_some();
    let new = match port {
        Some(p) => steady::valid_port(p)?,
        None => steady::choose_port(saved)?,
    };
    if new == saved {
        return mcp_status(state).await;
    }
    // A free one, except the temporary port it runs on now: that one is free once it stops.
    if *state.mcp.port.lock().await != Some(new) {
        if let Err(b) = steady::bind(new) {
            return Err(match (b.reserved, b.program) {
                (true, _) => format!("port {new} is reserved by the system"),
                (_, Some(p)) => format!("port {new} is in use by {p}"),
                _ => format!("port {new} is in use"),
            });
        }
    }
    crate::mcp::change_settings(&state, |m| m.port = new).map_err(err)?;
    *state.mcp.port_unsaved.lock().await = None;
    if was_busy {
        crate::mcp::new_token(&state).await;
    }
    mcp_restart(&app, &state).await?;
    mcp_status(state).await
}

/// Try the saved port again after it was taken.
#[tauri::command]
pub async fn mcp_retry_port(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> CmdResult<McpStatus> {
    mcp_restart(&app, &state).await?;
    mcp_status(state).await
}

/// "New token at every start". The token in use stays for this run.
#[tauri::command]
pub async fn mcp_new_token_at_start(state: State<'_, AppState>, on: bool) -> CmdResult<McpStatus> {
    crate::mcp::load_token(&state).await;
    crate::mcp::change_settings(&state, |m| m.new_token_at_start = on).map_err(err)?;
    crate::mcp::keep_token(&state, !on).await.map_err(err)?;
    mcp_status(state).await
}

/// Session claims held by MCP clients (`mcp:claims` carries changes).
#[tauri::command]
pub fn mcp_claims(state: State<'_, AppState>) -> Vec<crate::mcp::claims::ClaimView> {
    state.mcp.claims.list()
}

/// The user takes a claimed session back (Take over / Release); `session` None = all.
/// The holder's next call on it fails with "session reclaimed by user".
#[tauri::command]
pub fn mcp_claim_release(state: State<'_, AppState>, session: Option<String>) -> CmdResult<()> {
    // Nor may the client close the tab any more, if it opened it.
    state.mcp.tabs.disown(session.as_deref());
    let changed = match session {
        Some(s) => state.mcp.claims.takeover(&s),
        None => !state.mcp.claims.takeover_all().is_empty(),
    };
    if changed {
        crate::mcp::claims_changed(state.sessions.app(), &state.mcp);
    }
    Ok(())
}

/// The MCP tier an agent gets on this session (the activity overlay shows it).
#[tauri::command]
pub async fn mcp_session_tier(state: State<'_, AppState>, session: String) -> CmdResult<String> {
    Ok(crate::mcp::tools::tier_for(&state, Some(&session))
        .await
        .as_str()
        .to_string())
}

// ---------------------------------------------------------------- agents (Round 5)

#[tauri::command]
pub async fn agents_list(state: State<'_, AppState>) -> CmdResult<crate::agents::app::Listing> {
    crate::agents::app::list(&state).await.map_err(err)
}

#[tauri::command]
pub async fn agents_auth(state: State<'_, AppState>) -> CmdResult<crate::agents::AuthInfo> {
    crate::agents::app::auth(&state).await.map_err(err)
}

#[tauri::command]
pub async fn agents_version(state: State<'_, AppState>) -> CmdResult<String> {
    crate::agents::app::version(&state).await.map_err(err)
}

/// Start or resume a headless run for the Agent tab `id`.
#[tauri::command]
pub async fn agent_start(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
    opts: crate::agents::StartOpts,
) -> CmdResult<crate::agents::app::Started> {
    crate::agents::app::start_headless(&app, &state, id, opts)
        .await
        .map_err(err)
}

#[tauri::command]
pub fn agent_prompt(state: State<'_, AppState>, id: String, text: String) -> CmdResult<()> {
    crate::agents::app::prompt(&state, &id, &text).map_err(err)
}

#[tauri::command]
pub fn agent_interrupt(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    crate::agents::app::interrupt(&state, &id).map_err(err)
}

#[tauri::command]
pub fn agent_revoke(state: State<'_, AppState>, id: String, pattern: String) -> CmdResult<()> {
    crate::agents::app::revoke(&state, &id, &pattern).map_err(err)
}

#[tauri::command]
pub fn agent_stop(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    crate::agents::app::stop(&state, &id);
    Ok(())
}

#[tauri::command]
pub async fn agent_transcript(
    state: State<'_, AppState>,
    session_id: String,
    offset: u64,
) -> CmdResult<crate::agents::app::Chat> {
    crate::agents::app::transcript(&state, session_id, offset)
        .await
        .map_err(err)
}

/// An interactive session for a terminal tab: the shell and the line to type.
#[tauri::command]
pub async fn agent_terminal(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    opts: crate::agents::StartOpts,
) -> CmdResult<crate::agents::app::TerminalStart> {
    crate::agents::app::terminal(&app, &state, opts)
        .await
        .map_err(err)
}

/// The terminal tab of an interactive agent session connected (its hooks then claim it).
#[tauri::command]
pub fn agent_terminal_tab(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    agent_id: String,
    session: String,
) -> CmdResult<()> {
    crate::agents::app::terminal_tab(&app, &state, &agent_id, &session);
    Ok(())
}

#[tauri::command]
pub fn agent_terminal_closed(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    agent_id: String,
) -> CmdResult<()> {
    crate::agents::app::terminal_closed(&app, &state, &agent_id);
    Ok(())
}

/// The UI answers an approval / scrollback / open-editor round-trip.
#[tauri::command]
pub async fn mcp_answer(
    state: State<'_, AppState>,
    req_id: String,
    value: serde_json::Value,
) -> CmdResult<()> {
    state.mcp.answer(&req_id, value).await;
    Ok(())
}

/// Config snippet to paste into a client. `kind`: "claude" (Claude Code / Cursor
/// mcpServers JSON) or "stdio" (command form). The token is embedded.
#[tauri::command]
pub async fn mcp_config(state: State<'_, AppState>, kind: String) -> CmdResult<String> {
    crate::mcp::load_token(&state).await;
    let port = state.profile.read().unwrap().mcp.port;
    let token = state.mcp.token.lock().await.clone();
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "charon".into());
    let snippet = match kind.as_str() {
        "stdio" => serde_json::json!({
            "mcpServers": { "charon": { "command": exe, "args": ["--mcp-stdio"] } }
        }),
        // Sent to the saved port, the token would reach the program that has taken it.
        _ if state.mcp.port_busy.lock().await.is_some() => {
            return Err(format!(
                "port {port} is taken by another program: try again or choose a new port first"
            ))
        }
        _ if port == 0 => return Err("enable the server first: it has no port yet".into()),
        // HTTP with the bearer token.
        _ => serde_json::json!({
            "mcpServers": { "charon": {
                "type": "http",
                "url": format!("http://127.0.0.1:{port}/mcp"),
                "headers": { "Authorization": format!("Bearer {token}") }
            } }
        }),
    };
    Ok(serde_json::to_string_pretty(&snippet).unwrap_or_default())
}

/// Tail of data/mcp.log for the live call log (most recent last).
#[tauri::command]
pub async fn mcp_log(
    state: State<'_, AppState>,
    lines: Option<usize>,
) -> CmdResult<Vec<serde_json::Value>> {
    let path = state.paths.data_dir.join("mcp.log");
    let text = tokio::fs::read_to_string(&path).await.unwrap_or_default();
    let n = lines.unwrap_or(200);
    let all: Vec<&str> = text.lines().collect();
    let start = all.len().saturating_sub(n);
    Ok(all[start..]
        .iter()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect())
}

/// `man <cmd>` on the active session (own exec channel), escape-stripped, for the docs
/// pane. `col -bx` flattens overstrike/backspaces; bounded so a huge page is fine.
#[tauri::command]
pub async fn man_fetch(
    state: State<'_, AppState>,
    session: String,
    cmd: String,
) -> CmdResult<String> {
    let base = safe_cmd(&cmd).ok_or_else(|| "unsafe command name".to_string())?;
    let sess = state.sessions.get(&session).await.map_err(err)?;
    let script = format!(
        "man -P cat {b} 2>/dev/null | col -bx | head -n 500",
        b = crate::hidden::sq(&base)
    );
    // Own exec channel: this runs while the user is typing the command at the prompt.
    let (out, code) = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        sess.exec_channel(&script),
    )
    .await
    .map_err(|_| "man did not finish within 10s".to_string())?
    .map_err(err)?;
    let text = crate::hidden::strip_escapes(&String::from_utf8_lossy(&out));
    if code != 0 || text.trim().is_empty() {
        return Err(format!("no man page for {base} on this host"));
    }
    Ok(text)
}

/// Download the latest tldr pages into data/tldr.json.gz. Returns the page count.
#[tauri::command]
pub async fn tldr_update(state: State<'_, AppState>) -> CmdResult<usize> {
    crate::docs::update(&state.paths.data_dir)
        .await
        .map_err(err)
}

/// The gzipped tldr bundle (data-dir override, else the embedded build-time copy)
/// as base64. Served over IPC because the webview CSP blocks fetching a static asset.
#[tauri::command]
pub async fn tldr_bundle(state: State<'_, AppState>) -> CmdResult<String> {
    let data_dir = state.paths.data_dir.clone();
    let bytes = tokio::task::spawn_blocking(move || crate::docs::bundle_bytes(&data_dir))
        .await
        .map_err(err)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

// ---- Port forwards (Round 6: forwards/, ssh/forward.rs)

#[tauri::command]
pub async fn forwards_list(
    state: State<'_, AppState>,
    session: String,
) -> CmdResult<Vec<crate::forwards::run::Status>> {
    Ok(state.forwards.list(&session))
}

#[tauri::command]
pub async fn forward_start(
    state: State<'_, AppState>,
    session: String,
    id: String,
) -> CmdResult<crate::forwards::run::Status> {
    state.forwards.start(&session, &id)
}

#[tauri::command]
pub async fn forward_stop(
    state: State<'_, AppState>,
    session: String,
    id: String,
) -> CmdResult<crate::forwards::run::Status> {
    state.forwards.stop(&session, &id)
}

/// A one-off forward on a running session (not saved to the node).
#[tauri::command]
pub async fn forward_add_adhoc(
    state: State<'_, AppState>,
    session: String,
    forward: crate::forwards::Forward,
) -> CmdResult<crate::forwards::run::Status> {
    state.forwards.add_adhoc(&session, forward)
}

#[tauri::command]
pub async fn forward_remove(
    state: State<'_, AppState>,
    session: String,
    id: String,
) -> CmdResult<()> {
    state.forwards.remove(&session, &id)
}

#[derive(Serialize)]
pub struct QuickTarget {
    pub target: String,
    pub forwards: Vec<crate::forwards::Forward>,
}

/// Quick-connect `user@host[:port] -L … -R … -D …`.
#[tauri::command]
pub fn forwards_parse_quick(line: String) -> CmdResult<QuickTarget> {
    let (target, forwards) = crate::forwards::parse_quick(&line)?;
    Ok(QuickTarget { target, forwards })
}

/// One `-L/-R/-D` spec (the + ad-hoc row), e.g. `8443:morpheus:443`.
#[tauri::command]
pub fn forward_parse(
    kind: crate::forwards::Kind,
    spec: String,
) -> CmdResult<crate::forwards::Forward> {
    crate::forwards::parse_spec(kind, &spec)
}

// ---- RDP / VNC tabs (Round 4: desktop/, bridge.rs)

#[derive(Deserialize)]
pub struct DesktopConnect {
    /// The tab's session id (chosen by the UI, kept across reconnects and window moves).
    pub id: String,
    /// "rdp" | "vnc" | "ilo".
    pub kind: String,
    pub node_id: Option<String>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub user: Option<String>,
    /// Typed into the tab's login prompt and not saved; otherwise the vault's.
    pub password: Option<String>,
}

#[derive(Serialize)]
pub struct DesktopConnected {
    /// ws://127.0.0.1:<port>/<kind>/<token>, single use. iLO: the console page,
    /// http://<secret>.localhost:<port>/….
    pub url: String,
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    /// RDP only: the web client does NLA (CredSSP) itself, so it is handed the
    /// password for this connection. VNC and iLO passwords stay in Rust.
    pub password: Option<String>,
    pub settings: crate::desktop::DesktopSettings,
    /// The jump host the connection goes through, if any.
    pub via: Option<String>,
    /// An agent may drive this desktop right now (MCP grant), and for how long
    /// (None = until revoked). A tab that moved windows shows the banner again.
    pub control: bool,
    pub control_expires_in_ms: Option<u64>,
    /// RDP: why the connection's shared folders are not shared this time (a
    /// folder that is gone, …); the desktop connects without them.
    pub drives_error: Option<String>,
}

/// Make a bridge route for one connection attempt of an RDP/VNC tab, or log in to an
/// iLO and start its console proxy, registering the tab's session the first time.
#[tauri::command]
pub async fn desktop_connect(
    state: State<'_, AppState>,
    req: DesktopConnect,
) -> Result<DesktopConnected, OpenError> {
    state.mcp.tabs.connecting(&req.id);
    // None = an iLO, which has a proxy of its own instead of a bridge route.
    let (kind_str, kind) = match req.kind.as_str() {
        "rdp" => ("rdp", Some(crate::bridge::Kind::Rdp)),
        "vnc" => ("vnc", Some(crate::bridge::Kind::Vnc)),
        "ilo" => ("ilo", None),
        k => return Err(OpenError::other(format!("not a desktop kind: {k:?}"))),
    };
    let (eff, node_name) = match &req.node_id {
        Some(id) => {
            let store = state.store.lock().await;
            let eff = settings_for(&store, id, &req.kind)?;
            let name = store.get(id).ok().flatten().map(|n| n.name);
            (eff, name)
        }
        None => (Default::default(), None),
    };
    let host = req
        .host
        .or(eff.host.clone())
        .filter(|h| !h.trim().is_empty())
        .ok_or_else(|| OpenError::other("host required"))?;
    let port = req
        .port
        .or(eff.port)
        .unwrap_or_else(|| crate::desktop::default_port(&req.kind));
    let user = req.user.or(eff.user.clone()).filter(|u| !u.is_empty());
    let need = |message: &str| OpenError {
        kind: "need_credential",
        message: message.to_string(),
        hostkey: None,
        user: user.clone(),
    };
    let password: Option<String> = match req.password {
        Some(p) => Some(p),
        None => match &eff.credential {
            Some(name) => match state.vault.get(name).map_err(OpenError::other)? {
                Some(mut s) if s.kind == SecretKind::Password => Some(std::mem::take(&mut s.value)),
                // An SSH key (a folder's, say): ask for a login, as when there is none.
                Some(_) => {
                    return Err(need(&format!(
                        "credential {name:?} is a key; {} needs a password",
                        req.kind.to_uppercase()
                    )))
                }
                None => return Err(need(&format!("credential {name:?} is not in the vault"))),
            },
            None => None,
        },
    };
    if kind != Some(crate::bridge::Kind::Vnc) && (password.is_none() || user.is_none()) {
        let what = if kind.is_some() { "RDP" } else { "iLO" };
        return Err(need(&format!("{what} needs a user name and password")));
    }

    // Through the folder's / node's jump host, like SSH. Hops without their own
    // credential reuse this one.
    let mut hops = Vec::new();
    let via = eff.jump_host.clone().filter(|j| !j.trim().is_empty());
    if let Some(j) = &via {
        let store = state.store.lock().await;
        let default_user = user.clone().unwrap_or_else(whoami);
        let default_auth = Auth::Password(password.clone().unwrap_or_default());
        resolve_jumps(
            &store,
            state.vault.as_ref(),
            j,
            &default_user,
            &default_auth,
            &mut hops,
            0,
        )?;
    }
    let keepalive = {
        let secs = state.profile.read().unwrap().ssh.keepalive_seconds;
        (secs > 0).then(|| std::time::Duration::from_secs(secs))
    };

    if state.sessions.info(&req.id).await.is_none() {
        let title = node_name.unwrap_or_else(|| match &user {
            Some(u) => format!("{u}@{host}"),
            None => host.clone(),
        });
        let mut info = SessionInfo::new(req.id.clone(), title, kind_str);
        info.node_id = req.node_id.clone();
        info.host = Some(host.clone());
        state
            .sessions
            .register(
                info,
                match kind {
                    Some(_) => {
                        std::sync::Arc::new(crate::desktop::DesktopSession { kind: kind_str })
                    }
                    None => std::sync::Arc::new(crate::desktop::consoles::ConsoleSession {
                        id: req.id.clone(),
                        kind: kind_str,
                        consoles: state.consoles.clone(),
                    }),
                },
            )
            .await;
    }

    let way = crate::desktop::open::Way {
        id: req.id.clone(),
        host: host.clone(),
        port,
        hops,
        keepalive,
    };
    let Some(kind) = kind else {
        let keys = key_options(
            eff.desktop.as_ref().and_then(|d| d.steady_keys),
            eff.desktop.as_ref().and_then(|d| d.key_hold_ms),
        );
        let url = open_console(&state, way, user.clone(), password, keys).await?;
        let grant = state
            .mcp
            .desktop
            .remaining(&req.id, std::time::Instant::now());
        tracing::info!(session = %req.id, %host, port, via = ?via, "iLO console ready");
        return Ok(DesktopConnected {
            url,
            host,
            port,
            user,
            password: None,
            settings: eff.desktop.unwrap_or_default(),
            via,
            control: grant.is_some(),
            control_expires_in_ms: grant.flatten().map(|d| d.as_millis() as u64),
            drives_error: None,
        });
    };
    let bridge = crate::desktop::open::bridge(&state.bridge)
        .await
        .map_err(OpenError::other)?;
    let vnc = (kind == crate::bridge::Kind::Vnc).then(|| crate::bridge::vnc::VncAuth {
        username: user.clone(),
        password: password.clone().map(zeroize::Zeroizing::new),
    });
    // RDP: shared folders, checked now (a missing folder connects without drives).
    let mut drives_error = None;
    let drives: Option<std::sync::Arc<dyn crate::bridge::rdpdr::MakeChannel>> =
        match (kind, eff.desktop.as_ref().and_then(|d| d.drives.clone())) {
            (crate::bridge::Kind::Rdp, Some(list)) if !list.is_empty() => {
                match crate::desktop::drives::Shares::new(list) {
                    Ok(s) => Some(std::sync::Arc::new(s)),
                    Err(e) => {
                        drives_error = Some(format!("{e:#}"));
                        None
                    }
                }
            }
            _ => None,
        };
    let route = crate::desktop::open::route(
        &state.sessions,
        &state.hostkeys,
        &state.certs,
        crate::desktop::open::RouteSpec {
            way,
            kind,
            vnc,
            drives,
        },
    );
    let token = bridge.add(route);
    let grant = state
        .mcp
        .desktop
        .remaining(&req.id, std::time::Instant::now());
    tracing::info!(session = %req.id, kind = %req.kind, %host, port, via = ?via, "desktop route ready");
    Ok(DesktopConnected {
        url: bridge.url(kind, &token),
        host,
        port,
        user,
        password: if kind == crate::bridge::Kind::Rdp {
            password
        } else {
            None
        },
        settings: eff.desktop.unwrap_or_default(),
        via,
        control: grant.is_some(),
        control_expires_in_ms: grant.flatten().map(|d| d.as_millis() as u64),
        drives_error,
    })
}

/// Log in to an iLO and start the tab's console proxy; returns the page's address.
async fn open_console(
    state: &AppState,
    way: crate::desktop::open::Way,
    user: Option<String>,
    password: Option<String>,
    keys: crate::bridge::web::KeyOptions,
) -> Result<String, OpenError> {
    use crate::bridge::web::{ilo::Ilo, Console, Target};
    let id = way.id.clone();
    let (host, port) = (way.host.clone(), way.port);
    let ticket = state.consoles.begin(&id).await;
    let (dial, cert) = way.build(&state.sessions, &state.hostkeys, &state.certs);
    let console = Console::open(Target {
        vendor: std::sync::Arc::new(Ilo),
        host,
        port,
        dial,
        cert: Some(cert),
        user: user.clone().unwrap_or_default(),
        password: zeroize::Zeroizing::new(password.unwrap_or_default()),
        parents: crate::desktop::open::origins(),
        events: crate::desktop::open::console_events(&state.sessions, &id),
        keys,
    })
    .await
    .map_err(|e| OpenError {
        kind: e.kind.as_str(),
        message: e.message,
        hostkey: None,
        user,
    })?;
    let url = console.url();
    if !state.consoles.finish(&id, ticket, console).await {
        return Err(OpenError::other("the tab was closed or connected again"));
    }
    Ok(url)
}

/// The user chose, in the tab's *console in use* dialog, to take the console from
/// whoever has it. Good for the page's next connection only.
#[tauri::command]
pub fn desktop_take_over(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    console(&state, &id)?.allow_take_over().map_err(err)
}

/// The user confirmed *Allow typing* in the tab of a console Charon doesn't know. For this
/// connection only. No MCP tool leads here.
#[tauri::command]
pub fn desktop_allow_typing(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    console(&state, &id)?.allow_input().map_err(err)
}

/// The console page failed: end the login now, so no session is left on the server. The
/// tab stays as it is (unlike `desktop_disconnect`, which is the user's).
#[tauri::command]
pub async fn desktop_sign_out(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state.consoles.close(&id).await.map_err(err)
}

fn console(state: &AppState, id: &str) -> CmdResult<std::sync::Arc<crate::bridge::web::Console>> {
    state
        .consoles
        .get(id)
        .ok_or_else(|| "the console is not connected".into())
}

/// The longest a key is held: well below the 250 ms after which a server may start to
/// repeat it.
const MAX_KEY_HOLD_MS: u16 = 100;
/// Longest pause between two keys of a text.
const MAX_KEY_DELAY_MS: u16 = 1000;
/// Longest text sent as keys: about 8 minutes at the usual speed.
const MAX_TYPED: usize = 20_000;

fn key_options(steady: Option<bool>, hold_ms: Option<u16>) -> crate::bridge::web::KeyOptions {
    let d = crate::bridge::web::KeyOptions::default();
    crate::bridge::web::KeyOptions {
        steady: steady.unwrap_or(d.steady),
        hold: hold_ms.map_or(d.hold, |ms| {
            std::time::Duration::from_millis(ms.min(MAX_KEY_HOLD_MS).into())
        }),
    }
}

/// The tab's *steady keys* switch and hold: how the console's keys are sent from now on.
#[tauri::command]
pub async fn desktop_steady_keys(
    state: State<'_, AppState>,
    id: String,
    on: bool,
    hold_ms: Option<u16>,
) -> CmdResult<()> {
    let c = console(&state, &id)?;
    let hold = match hold_ms {
        Some(n) if n <= 100 => std::time::Duration::from_millis(n.into()),
        Some(_) => return Err("the key hold is 0 to 100 ms".into()),
        None => c.keys().hold,
    };
    c.set_keys(crate::bridge::web::KeyOptions { steady: on, hold })
        .await;
    Ok(())
}

#[derive(serde::Serialize)]
pub struct TextCheck {
    keys: usize,
    /// Each is an Enter.
    newlines: usize,
    /// Characters the layout has no key for.
    unsupported: Vec<char>,
    too_long: bool,
}

/// What Send text would do with a text.
#[tauri::command]
pub fn desktop_type_check(text: String, layout: Option<String>) -> CmdResult<TextCheck> {
    use crate::bridge::web::hid;
    let text = zeroize::Zeroizing::new(text);
    let p = hid::plan(&text, hid::Layout::parse(layout.as_deref()).map_err(err)?);
    Ok(TextCheck {
        keys: p.taps.len(),
        newlines: p.newlines,
        too_long: p.taps.len() > MAX_TYPED,
        unsupported: p.unsupported,
    })
}

#[derive(serde::Deserialize)]
pub struct TypeReq {
    id: String,
    /// The text, or the vault credential whose password is typed. The password is read
    /// here and never goes to the webview.
    text: Option<String>,
    credential: Option<String>,
    layout: Option<String>,
    delay_ms: Option<u16>,
}

#[derive(serde::Serialize)]
pub struct TypeDone {
    sent: usize,
    total: usize,
    cancelled: bool,
}

/// Send text (or `desktop_type`): type into an iLO console, one key at a time. Answers
/// when it is done; `desktop:event:{id}` has the progress. The text is never logged.
#[tauri::command]
pub async fn desktop_type(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    req: TypeReq,
) -> CmdResult<TypeDone> {
    use crate::bridge::web::hid;
    use tauri::Emitter;
    let c = console(&state, &req.id)?;
    let secret = req.credential.is_some();
    let text = zeroize::Zeroizing::new(match (req.text, req.credential) {
        (Some(t), None) => t,
        (None, Some(name)) => match state.vault.get(&name).map_err(err)? {
            Some(mut s) if s.kind == SecretKind::Password => std::mem::take(&mut s.value),
            Some(_) => return Err(format!("credential {name:?} is a key, not a password")),
            None => return Err(format!("credential {name:?} is not in the vault")),
        },
        _ => return Err("a text or a credential is required".into()),
    });
    let layout = hid::Layout::parse(req.layout.as_deref()).map_err(err)?;
    let plan = hid::plan(&text, layout);
    if !plan.unsupported.is_empty() {
        return Err(if secret {
            "the password has characters this keyboard layout has no key for".into()
        } else {
            let list: Vec<String> = plan.unsupported.iter().map(char::to_string).collect();
            format!(
                "this keyboard layout has no key for: {} (nothing was typed)",
                list.join(" ")
            )
        });
    }
    let total = plan.taps.len();
    if total > MAX_TYPED {
        return Err(format!(
            "the text is too long: {total} keys, at most {MAX_TYPED}"
        ));
    }
    let gap =
        std::time::Duration::from_millis(req.delay_ms.unwrap_or(15).min(MAX_KEY_DELAY_MS).into());
    let event = format!("desktop:event:{}", req.id);
    let last = std::sync::Mutex::new(None::<std::time::Instant>);
    let _ = app.emit(
        &event,
        serde_json::json!({ "kind": "typing", "sent": 0, "total": total }),
    );
    let progress = |sent: usize| {
        // A few times a second is enough to look at.
        let mut last = last.lock().unwrap();
        if sent == total || last.is_none_or(|t| t.elapsed().as_millis() >= 150) {
            *last = Some(std::time::Instant::now());
            let p = serde_json::json!({ "kind": "typing", "sent": sent, "total": total });
            let _ = app.emit(&event, p);
        }
    };
    let r = c.type_taps(&plan.taps, gap, progress).await;
    let _ = app.emit(
        &event,
        serde_json::json!({ "kind": "typing", "sent": null, "total": total }),
    );
    crate::session::wake_ui();
    let r = r.map_err(|e| format!("{e:#}"))?;
    tracing::info!(session = %req.id, keys = r.sent, cancelled = r.cancelled, "text sent to the console");
    Ok(TypeDone {
        sent: r.sent,
        total,
        cancelled: r.cancelled,
    })
}

/// Cancel a text being typed, and let go of every key.
#[tauri::command]
pub async fn desktop_type_stop(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    if let Some(c) = state.consoles.get(&id) {
        c.stop_keys().await;
    }
    Ok(())
}

/// Press one key or combo (`desktop::parse_combo` names) in an iLO console.
#[tauri::command]
pub async fn desktop_press(
    state: State<'_, AppState>,
    id: String,
    keys: Vec<String>,
    layout: Option<String>,
) -> CmdResult<()> {
    use crate::bridge::web::hid;
    let layout = hid::Layout::parse(layout.as_deref()).map_err(err)?;
    let tap = hid::combo(&keys, layout).map_err(err)?;
    console(&state, &id)?.press(tap).await.map_err(err)
}

/// The pointer in an iLO console: a position in a `width`×`height` picture, the buttons
/// that are down (1 left, 2 right, 4 middle) and wheel steps.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn desktop_mouse(
    state: State<'_, AppState>,
    id: String,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
    buttons: u8,
    wheel: i8,
) -> CmdResult<()> {
    let m = crate::bridge::web::Mouse {
        x,
        y,
        width,
        height,
        buttons: buttons & 7,
        wheel,
    };
    console(&state, &id)?.mouse(&m).await.map_err(err)
}

/// The tab's answer to a `desktop:cert:{id}` prompt.
#[tauri::command]
pub async fn desktop_cert_answer(
    state: State<'_, AppState>,
    id: String,
    accept: bool,
) -> CmdResult<()> {
    state
        .sessions
        .answer_hostkey(&crate::desktop::open::cert_key(&id), accept)
        .await
        .map_err(err)
}

/// Revoke an agent's desktop-control grant on a session (the tab's Revoke
/// button, or the tab closing).
#[tauri::command]
pub async fn desktop_revoke(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
) -> CmdResult<bool> {
    let had = state.mcp.desktop.revoke(&id);
    crate::mcp::desktop::announce_grant(&app, &id, None, false);
    Ok(had)
}

/// A desktop tab says how it is (`desktop/tabs.rs`). Not async: the reports stay in order.
#[tauri::command]
#[allow(clippy::too_many_arguments)] // a Tauri command: each argument is an IPC field
pub fn desktop_tab_state(
    state: State<'_, AppState>,
    id: String,
    kind: String,
    node_id: Option<String>,
    status: String,
    retrying: bool,
    code: Option<String>,
    off: bool,
) -> CmdResult<()> {
    let s = crate::desktop::tabs::State::parse(&status, retrying)
        .ok_or_else(|| format!("not a tab state: {status:?}"))?;
    state.mcp.tabs.report(&id, node_id, s, code, off);
    state.mcp.tabs.set_kind(&id, &kind);
    Ok(())
}

/// The user disconnected a desktop tab that stays open: ends an agent's control, and for
/// an iLO lets go of all keys, stops a text being typed and logs out. The tab drops its
/// own RDP/VNC client. Returns why the iLO session may still be open, if so.
/// `agent` = close_connection asked for it.
#[tauri::command]
pub async fn desktop_disconnect(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    id: String,
    agent: Option<bool>,
) -> CmdResult<Option<String>> {
    use crate::desktop::tabs::By;
    let by = match agent {
        Some(true) => By::Agent,
        _ => By::User,
    };
    state.mcp.tabs.disconnected(&id, by);
    if state.mcp.claims.forget(&id) {
        crate::mcp::claims_changed(&app, &state.mcp);
    }
    state.mcp.desktop.revoke(&id);
    crate::mcp::desktop::announce_grant(&app, &id, None, false);
    let ended = state.consoles.close(&id).await;
    tracing::info!(session = %id, ?by, "desktop tab disconnected");
    Ok(ended.err().map(|e| format!("{e:#}")))
}

// ── RDP clipboard files (desktop::files) ─────────────────────────────────────

/// The local files and folders a user sends to an RDP tab, walked into the
/// collection the web client puts on the remote clipboard.
#[tauri::command]
pub async fn desktop_files_list(
    paths: Vec<String>,
) -> CmdResult<Vec<crate::desktop::files::LocalEntry>> {
    tokio::task::spawn_blocking(move || crate::desktop::files::list_local(&paths))
        .await
        .map_err(err)?
        .map_err(err)
}

/// One local file's bytes (a file the user chose to send), as a binary reply.
#[tauri::command]
pub async fn desktop_file_read(path: String) -> CmdResult<tauri::ipc::Response> {
    let bytes = tokio::fs::read(&path).await.map_err(err)?;
    Ok(tauri::ipc::Response::new(bytes))
}

/// Where a file or folder copied from the remote lands under `dir` (the folder
/// the user picked): its untrusted name and relative path are checked, a taken
/// file name gets a number, parent folders are made and the file is created
/// empty (so the name is ours). Returns the path to write to.
#[tauri::command]
pub async fn desktop_save_target(
    dir: String,
    rel: Option<String>,
    name: String,
    is_dir: bool,
) -> CmdResult<String> {
    tokio::task::spawn_blocking(move || -> anyhow::Result<String> {
        let target = crate::desktop::files::safe_target(
            std::path::Path::new(&dir),
            rel.as_deref().unwrap_or(""),
            &name,
        )?;
        if is_dir {
            std::fs::create_dir_all(&target)?;
            return Ok(target.to_string_lossy().into_owned());
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // create_new: if another save takes the name between the check and here, try the next.
        loop {
            let p = crate::desktop::files::unique_path(&target, |c| c.exists());
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&p)
            {
                Ok(_) => return Ok(p.to_string_lossy().into_owned()),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
    })
    .await
    .map_err(err)?
    .map_err(err)
}

/// Write one chunk of a file copied from the remote. Binary body; headers
/// `x-path` (base64 of the UTF-8 path `desktop_save_target` returned) and
/// `x-offset`.
#[tauri::command]
pub async fn desktop_file_write(request: tauri::ipc::Request<'_>) -> CmdResult<()> {
    use base64::Engine;
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err("expected a binary body".into());
    };
    let h = |k: &str| {
        request
            .headers()
            .get(k)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .ok_or_else(|| format!("missing {k}"))
    };
    let path = base64::engine::general_purpose::STANDARD
        .decode(h("x-path")?)
        .map_err(err)?;
    let path = String::from_utf8(path).map_err(err)?;
    let offset: u64 = h("x-offset")?.parse().map_err(err)?;
    let data = data.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new().write(true).open(&path)?;
        f.seek(SeekFrom::Start(offset))?;
        f.write_all(&data)?;
        Ok(())
    })
    .await
    .map_err(err)?
    .map_err(err)
}

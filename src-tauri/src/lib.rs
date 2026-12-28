//! Charon backend. Tauri commands live in `commands.rs`; everything else is plain Rust
//! so it can be unit-tested and later reused by the MCP server without the UI.

pub mod agents;
pub mod bisect;
pub mod bridge;
pub mod broadcast;
pub mod clipboard;
pub mod commands;
pub mod connections;
pub mod desktop;
pub mod docs;
pub mod fonts;
pub mod forwards;
pub mod hidden;
pub mod hostkeys;
pub mod import;
pub mod local;
pub mod mcp;
pub mod opentabs;
pub mod outbox;
pub mod paths;
pub mod ppk;
pub mod profile;
pub mod repaint;
pub mod serial;
pub mod session;
pub mod sftp;
pub mod ssh;
pub mod tabmove;
pub mod textfile;
pub mod transfer;
pub mod useroff;
pub mod vault;
pub mod webkitenv;

use std::sync::Arc;
use tauri::Manager;

pub struct AppState {
    pub paths: paths::AppPaths,
    pub sessions: session::SessionManager,
    pub store: Arc<tokio::sync::Mutex<connections::Store>>,
    pub vault: Arc<dyn vault::Vault>,
    pub hostkeys: Arc<hostkeys::HostKeys>,
    pub profile: Arc<std::sync::RwLock<profile::Profile>>,
    pub transfers: sftp::Transfers,
    /// Root SFTP sessions opened via sudo (P6), keyed by session id.
    pub sudo_fs: tokio::sync::Mutex<std::collections::HashMap<String, Arc<dyn sftp::Fs>>>,
    pub mcp: mcp::McpShared,
    /// Tabs in flight between windows (`tabmove.rs`).
    pub tab_stash: tabmove::Stash,
    /// What reopens at the next start (`opentabs.rs`).
    pub open_tabs: opentabs::OpenTabs,
    /// MultiExec roles per window, for MCP list_sessions (`broadcast.rs`).
    pub broadcast: broadcast::Roles,
    /// RDP/VNC tabs' WebSocket bridge, started on first use (`desktop/open.rs`).
    pub bridge: tokio::sync::OnceCell<Arc<bridge::Bridge>>,
    /// iLO console tabs' proxies and logins (`desktop/consoles.rs`).
    pub consoles: Arc<desktop::consoles::Consoles>,
    /// Accepted RDP / VeNCrypt / iLO certificates (`data/known_certs.json`).
    pub certs: Arc<desktop::CertStore>,
    /// Claude Code sessions Charon is running (Round 5, `agents/`).
    pub agents: agents::live::Agents,
    /// Port forwards of the SSH sessions (Round 6, `forwards/`).
    pub forwards: forwards::run::Forwards,
}

/// The main window (label "main"), as tauri.conf.json used to declare it.
fn main_window(
    app: &tauri::AppHandle,
    webview_dir: Option<std::path::PathBuf>,
) -> tauri::Result<()> {
    let mut w =
        tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("index.html".into()))
            .title("Charon")
            .inner_size(1280.0, 800.0)
            .min_inner_size(800.0, 500.0);
    if let Some(dir) = webview_dir {
        w = w.data_directory(dir);
    }
    #[cfg(windows)]
    {
        w = w.additional_browser_args(paths::WEBVIEW2_ARGS);
    }
    w.build()?;
    Ok(())
}

/// What `RUST_LOG` may show: at trace, tungstenite writes out whole handshake requests,
/// session keys included, so it stays at info.
pub(crate) fn log_filter(f: tracing_subscriber::EnvFilter) -> tracing_subscriber::EnvFilter {
    f.add_directive("tungstenite=info".parse().expect("a valid directive"))
}

pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(log_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "charon=info".into()),
        ))
        .init();

    if bisect::active() {
        tracing::info!("[charon] bisect: {}", bisect::describe());
    }
    // WebKitGTK's DMABUF renderer: off on VMs and GPU-less machines (it
    // mis-composites there), on everywhere else (off, some real GPUs stop
    // presenting frames until input). See `webkitenv.rs`. Must happen before the
    // webview initialises.
    #[cfg(target_os = "linux")]
    {
        let user_set = std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_some();
        let gfx = webkitenv::detect();
        let off = webkitenv::disable_dmabuf(user_set, gfx) && !bisect::has("dmabuf");
        if off {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
        tracing::info!(
            "[charon] webkit: dmabuf={} (vm={} render_node={}{})",
            if off
                || (user_set
                    && std::env::var("WEBKIT_DISABLE_DMABUF_RENDERER").is_ok_and(|v| v != "0"))
            {
                "off"
            } else {
                "on"
            },
            gfx.vm,
            gfx.render_node,
            if user_set {
                ", WEBKIT_DISABLE_DMABUF_RENDERER set"
            } else {
                ""
            }
        );
    }

    // Data dir first: the WebView2 profile location must be decided before any
    // window exists (see `paths::webview_data_dir`).
    let paths = match paths::AppPaths::detect() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("charon: {e:#}");
            std::process::exit(1);
        }
    };
    tracing::info!(portable = paths.portable, dir = %paths.data_dir.display(), "data dir");
    if let Some(dir) = paths.webview_data_dir() {
        // WebView2 honours this over Tauri's default (%LOCALAPPDATA%\<id>\EBWebView).
        // Two Charons at different integrity levels (an elevated `tauri dev` and a
        // double-clicked exe) sharing one profile leaves the second one deaf to the
        // keyboard: it attaches to the elevated browser process and UIPI blocks
        // focus between the two. Portable and dev builds therefore get their own.
        std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &dir);
        tracing::info!(dir = %dir.display(), "webview profile");
    }

    let mut builder = tauri::Builder::default();
    if !bisect::has("noplugins") {
        builder = builder
            .plugin(tauri_plugin_shell::init())
            .plugin(tauri_plugin_dialog::init())
            .plugin(tauri_plugin_clipboard_manager::init());
    }
    if bisect::active() {
        builder = builder.plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("charon-bisect")
                .js_init_script(bisect::init_script())
                .build(),
        );
    }
    builder
        // WebView2 quirk: the window is shown (and takes Win32 focus) before the
        // webview controller exists, so a DOM `autofocus` shows a caret that gets no
        // keystrokes until the user clicks in the page. Hand the controller keyboard
        // focus once the page is up. Harmless elsewhere.
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Finished && !bisect::has("nofocus")
            {
                if let Err(e) = webview.set_focus() {
                    tracing::warn!("webview focus: {e}");
                }
            }
        })
        // Detached tab windows need the main one (sidebar, MCP approvals, editor):
        // closing the main window ends the app, closing its tab windows too.
        // Open tabs: closing the main window is quitting (every window's tabs are
        // kept for next time); closing a tab window on its own closes its tabs.
        .on_window_event(|w, e| {
            let state = w.try_state::<AppState>();
            match (w.label() == "main", e) {
                (true, tauri::WindowEvent::CloseRequested { .. }) => {
                    if let Some(s) = state {
                        s.open_tabs.quitting();
                    }
                }
                (true, tauri::WindowEvent::Destroyed) => {
                    if let Some(s) = state {
                        s.open_tabs.quitting();
                    }
                    w.app_handle().exit(0);
                }
                (false, tauri::WindowEvent::Destroyed) => {
                    if let Some(s) = state {
                        s.broadcast.forget(w.label());
                        if let Err(e) = s.open_tabs.closed(w.label()) {
                            tracing::warn!("open tabs: {e:#}");
                        }
                    }
                }
                _ => {}
            }
        })
        .setup(move |app| {
            let webview_dir = paths.webview_data_dir();
            let store = connections::Store::open(&paths.data_dir.join("charon.db"))?;
            let vault: Arc<dyn vault::Vault> =
                Arc::from(vault::open(&paths.data_dir, paths.portable)?);
            let hostkeys = Arc::new(hostkeys::HostKeys::new(&paths.data_dir));
            let profile = Arc::new(std::sync::RwLock::new(profile::load_default(
                &paths.data_dir,
            )));
            let open_tabs = opentabs::OpenTabs::new(&paths.data_dir);
            let certs = Arc::new(desktop::CertStore::new(&paths.data_dir));
            repaint::configure(&profile.read().unwrap().terminal.linux_repaint);
            #[cfg(target_os = "linux")]
            if !bisect::has("norepaint") {
                repaint::start(app.handle().clone());
            }
            app.manage(AppState {
                open_tabs,
                broadcast: broadcast::Roles::default(),
                hostkeys,
                profile,
                paths,
                sessions: session::SessionManager::new(app.handle().clone()),
                store: Arc::new(tokio::sync::Mutex::new(store)),
                vault,
                transfers: sftp::Transfers::default(),
                sudo_fs: tokio::sync::Mutex::new(std::collections::HashMap::new()),
                mcp: Arc::new(mcp::McpState::default()),
                tab_stash: tabmove::Stash::default(),
                bridge: tokio::sync::OnceCell::new(),
                consoles: Default::default(),
                certs,
                agents: Default::default(),
                forwards: Default::default(),
            });
            agents::live::sweep_settings(&app.state::<AppState>().paths.data_dir.join("agents"));
            // The main window is built here, not in tauri.conf.json, so it can be given
            // the webview profile dir (portable: data/webview) on every platform that
            // supports one (WebView2, WebKitGTK; macOS's WKWebView has no such option).
            // After `manage`: the page's first commands need AppState.
            main_window(app.handle(), webview_dir)?;
            // Start the MCP server if the profile has it enabled.
            {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let state = handle.state::<AppState>();
                    let enabled = state.profile.read().unwrap().mcp.enabled;
                    if enabled && !crate::bisect::has("nomcp") {
                        if let Err(e) = mcp::start(&handle, &state, mcp::steady::PATIENCE).await {
                            tracing::warn!("mcp autostart failed: {e:#}");
                        }
                    }
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::get_profile,
            commands::save_profile,
            commands::list_connections,
            commands::save_connection,
            commands::delete_connection,
            commands::vault_status,
            commands::vault_unlock,
            commands::vault_list,
            commands::vault_set,
            commands::vault_delete,
            commands::vault_rename,
            commands::vault_edit,
            commands::font_families,
            commands::connection_set_remote_shell,
            commands::session_shells,
            commands::import_connections,
            commands::import_preview,
            commands::session_open_ssh,
            commands::session_open_local,
            commands::session_open_serial,
            commands::serial_list_ports,
            commands::sftp_home,
            commands::sftp_list,
            commands::sftp_stat,
            commands::sftp_mkdir,
            commands::sftp_rename,
            commands::sftp_delete,
            commands::sftp_chmod,
            commands::sftp_get,
            commands::sftp_put,
            commands::sftp_get_tree,
            commands::sftp_put_tree,
            commands::sftp_copy_tree,
            commands::sftp_move,
            commands::sftp_delete_tree,
            commands::sftp_cancel,
            commands::sftp_sudo_open,
            commands::sftp_sudo_has_password,
            commands::sftp_sudo_clear,
            commands::sudo_send_password,
            commands::help_fetch,
            commands::man_fetch,
            commands::tldr_update,
            commands::tldr_bundle,
            commands::mcp_status,
            commands::mcp_set_enabled,
            commands::mcp_regen_token,
            commands::mcp_set_port,
            commands::mcp_retry_port,
            commands::mcp_new_token_at_start,
            commands::mcp_answer,
            commands::mcp_config,
            commands::mcp_log,
            commands::mcp_session_tier,
            commands::mcp_claims,
            commands::mcp_claim_release,
            commands::agent_terminal_tab,
            commands::file_read,
            commands::file_write,
            commands::ssh_hostkey_answer,
            commands::hostkey_forget,
            commands::session_write,
            commands::session_set_shell,
            commands::session_set_cwd,
            commands::session_resize,
            commands::session_close,
            commands::session_disconnect,
            commands::session_hold,
            commands::session_release,
            commands::tab_stash,
            commands::tab_take,
            commands::tab_drop_target,
            commands::tab_window_open,
            commands::tab_send,
            commands::tabs_saved,
            commands::tabs_save,
            commands::broadcast_roles,
            commands::window_close_self,
            commands::clipboard_read,
            commands::session_attach,
            commands::trace_output,
            commands::repaint_poke,
            commands::log_frontend,
            commands::clipboard_write,
            commands::desktop_connect,
            commands::desktop_cert_answer,
            commands::desktop_revoke,
            commands::desktop_disconnect,
            commands::desktop_tab_state,
            commands::desktop_take_over,
            commands::desktop_allow_typing,
            commands::desktop_sign_out,
            commands::desktop_steady_keys,
            commands::desktop_type_check,
            commands::desktop_type,
            commands::desktop_type_stop,
            commands::desktop_press,
            commands::desktop_mouse,
            commands::desktop_files_list,
            commands::desktop_file_read,
            commands::desktop_save_target,
            commands::desktop_file_write,
            commands::agents_list,
            commands::agents_version,
            commands::agent_start,
            commands::agent_prompt,
            commands::agent_interrupt,
            commands::forwards_list,
            commands::forward_start,
            commands::forward_stop,
            commands::forward_add_adhoc,
            commands::forward_remove,
            commands::forwards_parse_quick,
            commands::forward_parse,
            commands::agents_auth,
            commands::agent_revoke,
            commands::agent_stop,
            commands::agent_transcript,
            commands::agent_terminal,
            commands::agent_terminal_closed,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Charon")
        .run(|app, e| {
            // Quit from the app menu / Cmd+Q: no window close comes first.
            if let tauri::RunEvent::ExitRequested { .. } = e {
                if let Some(s) = app.try_state::<AppState>() {
                    s.open_tabs.quitting();
                    agents::app::stop_all(&s);
                    if s.mcp.is_running() {
                        mcp::steady::remove_endpoint(&s.paths.data_dir);
                    }
                    // Log out of the iLOs, which have few sessions to spare.
                    if !s.consoles.is_empty() {
                        let limit = std::time::Duration::from_secs(3);
                        tauri::async_runtime::block_on(s.consoles.close_all(limit));
                    }
                }
            }
        });
}

//! Session registry. A session is anything that produces bytes and accepts bytes:
//! SSH shell, local PTY, serial port. The UI only ever sees the `id`.

use anyhow::{anyhow, Result};
use async_trait::async_trait;
use base64::Engine;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::Arc;
use tauri::AppHandle;
use tokio::sync::{oneshot, Mutex};

/// Output parked for sessions whose tab is moving between windows.
static HOLDS: std::sync::LazyLock<crate::tabmove::Holds> =
    std::sync::LazyLock::new(Default::default);

/// One message on a session's output channel (`session_attach`).
#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum OutMsg {
    /// `seq` and `t` (ms since the epoch, at emit) let the UI log delivery lag.
    Data {
        seq: u64,
        t: f64,
        b64: String,
    },
    Closed {
        reason: String,
    },
}

/// The channel each session's output goes to: the Terminal that owns the tab
/// attaches one, and a tab moving windows replaces it. A per-session channel,
/// not a global event, so delivery doesn't depend on event routing. Output from
/// before the attach (banner, first prompt) waits in the outbox and goes first.
static OUT: std::sync::LazyLock<crate::outbox::Outbox> = std::sync::LazyLock::new(Default::default);
static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Log every output emit with a timestamp (`trace_output`, or CHARON_TRACE_OUTPUT=1).
pub static TRACE: std::sync::LazyLock<std::sync::atomic::AtomicBool> =
    std::sync::LazyLock::new(|| {
        std::sync::atomic::AtomicBool::new(
            std::env::var("CHARON_TRACE_OUTPUT").is_ok_and(|v| v == "1"),
        )
    });

fn now_ms() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64() * 1000.0)
        .unwrap_or(0.0)
}

/// After sending to the UI from a background thread: on Linux, poke GTK's main
/// loop so the message is dispatched now rather than at the next input event.
pub fn wake_ui() {
    #[cfg(target_os = "linux")]
    if !crate::bisect::has("nowake") {
        gtk::glib::MainContext::default().wakeup();
    }
}

#[async_trait]
pub trait Session: Send + Sync {
    async fn write(&self, data: &[u8]) -> Result<()>;
    async fn resize(&self, cols: u16, rows: u16) -> Result<()>;
    async fn close(&self) -> Result<()>;
    /// File access for the SFTP pane / editor, if this kind of session has any
    /// (SFTP subsystem for SSH, the local disk for a local PTY).
    async fn fs(&self) -> Result<Arc<dyn crate::sftp::Fs>> {
        Err(anyhow!("this session has no file access"))
    }
    /// Run a command on the interactive shell without the user seeing it (see
    /// `hidden.rs`): returns its output and exit code. SSH and local shells do this.
    async fn exec_hidden(&self, _cmd: &str) -> Result<(Vec<u8>, i32)> {
        Err(anyhow!("this session cannot run hidden commands"))
    }
    /// Run `script` as root, outside the interactive shell (MCP `run_command` of a
    /// `sudo …` command): sudo with no terminal, `password` written to sudo's stdin
    /// and nowhere else, and only when sudo needs one (`hidden::ROOT_PROBE`); the
    /// script's own stdin is /dev/null. Nothing watches the output for prompts.
    /// Returns stdout + stderr and the exit code.
    async fn exec_root(&self, _script: &str, _password: Option<&str>) -> Result<(Vec<u8>, i32)> {
        Err(anyhow::anyhow!(
            "running a command as root isn't supported in this kind of session"
        ))
    }
    /// Run a non-interactive command on its own exec channel over the same
    /// connection: no pty, never touches the interactive shell, so it works while
    /// the terminal is busy (vim, a long build). Returns stdout and exit code. SSH only.
    async fn exec_channel(&self, _cmd: &str) -> Result<(Vec<u8>, i32)> {
        Err(anyhow!("this session cannot open exec channels"))
    }
    /// Open a root SFTP channel via `sudo -S <server>` (P6). SSH only.
    async fn sudo_fs(&self, _password: &str, _server: &str) -> Result<Arc<dyn crate::sftp::Fs>> {
        Err(anyhow!("this session has no sudo file access"))
    }
    /// The password this session authenticated with, if password auth — offered
    /// (never shown) to sudo so the user need not retype it.
    async fn ssh_password(&self) -> Option<String> {
        None
    }
    /// The UI detected the shell running in the session ("bash", "pwsh", …), or
    /// lost track of it (None). Local sessions pick the hidden-command syntax from it.
    fn shell_changed(&self, _shell: Option<&str>) {}
    /// SSH sessions: what port forwards run over (`crate::forwards`).
    fn tunnels(&self) -> Option<Arc<dyn crate::forwards::run::Tunnels>> {
        None
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionInfo {
    pub id: String,
    pub title: String,
    pub kind: String,
    /// Inject the OSC 133 hook once the first prompt is seen.
    #[serde(default)]
    pub shell_integration: bool,
    /// Shell detected by the UI ("bash", "zsh", "fish", "pwsh"), for the docs feature.
    #[serde(default)]
    pub shell: Option<String>,
    /// Working directory reported by the shell over OSC 7 (SFTP "follow shell").
    #[serde(default)]
    pub cwd: Option<String>,
    /// Saved node this session came from (for MCP tier resolution); None for ad-hoc.
    #[serde(default)]
    pub node_id: Option<String>,
    /// Remote host, for MCP `list_sessions`.
    #[serde(default)]
    pub host: Option<String>,
    /// SSH: the shell started instead of the login shell, if one was chosen.
    #[serde(default)]
    pub remote_shell: Option<String>,
    /// Local: an elevated shell ("Local (admin)"). MCP never trusts it by default.
    #[serde(default)]
    pub admin: bool,
}

impl SessionInfo {
    pub fn new(id: String, title: String, kind: &str) -> Self {
        Self {
            id,
            title,
            kind: kind.into(),
            shell_integration: false,
            shell: None,
            cwd: None,
            node_id: None,
            host: None,
            remote_shell: None,
            admin: false,
        }
    }
}

/// How long a terminal session gets to close cleanly.
const CLOSE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Desktop sessions have no limit here: an iLO's logout has its own, and cut short it
/// would leave the login open on the server.
fn close_limit(kind: &str) -> Option<std::time::Duration> {
    (!crate::desktop::is_desktop(kind)).then_some(CLOSE_TIMEOUT)
}

/// Open sessions by id.
type SessionMap = HashMap<String, (SessionInfo, Arc<dyn Session>)>;

#[derive(Clone)]
pub struct SessionManager {
    app: AppHandle,
    inner: Arc<Mutex<SessionMap>>,
    /// Last time the user typed into a session (for the MCP run_command guard).
    last_write: Arc<Mutex<HashMap<String, std::time::Instant>>>,
    /// Sessions mid-connect waiting for the user to accept/reject a host key.
    hostkey_prompts: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
    /// Sessions the user disconnected while their tab stayed open.
    pub off: Arc<crate::useroff::UserOff>,
}

impl SessionManager {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            inner: Arc::new(Mutex::new(HashMap::new())),
            last_write: Arc::new(Mutex::new(HashMap::new())),
            hostkey_prompts: Arc::new(Mutex::new(HashMap::new())),
            off: Arc::default(),
        }
    }

    /// Register that session `id` is about to ask about a host key; the receiver
    /// resolves when `answer_hostkey` is called (or is dropped if it never is, at once for
    /// a session the user disconnected).
    pub async fn expect_hostkey_answer(&self, id: &str) -> oneshot::Receiver<bool> {
        let (tx, rx) = oneshot::channel();
        let mut pending = self.hostkey_prompts.lock().await;
        if !self.off.has(id) {
            pending.insert(id.to_string(), tx);
        }
        rx
    }

    pub async fn answer_hostkey(&self, id: &str, accept: bool) -> Result<()> {
        let mut pending = self.hostkey_prompts.lock().await;
        let Some(tx) = pending.remove(id) else {
            let waiting: Vec<&String> = pending.keys().collect();
            tracing::warn!(session = %id, accept, ?waiting, "host key answer for a session that is not waiting");
            return Err(anyhow!("no host key prompt is waiting for session {id}"));
        };
        drop(pending);
        tracing::info!(session = %id, accept, "host key answer received");
        tx.send(accept)
            .map_err(|_| anyhow!("session {id} gave up waiting"))
    }

    pub async fn cancel_hostkey_prompt(&self, id: &str) {
        self.hostkey_prompts.lock().await.remove(id);
    }

    pub fn app(&self) -> &AppHandle {
        &self.app
    }

    pub async fn register(&self, info: SessionInfo, s: Arc<dyn Session>) {
        self.inner.lock().await.insert(info.id.clone(), (info, s));
    }

    /// Register a session that has just connected, unless the user disconnected it
    /// meanwhile: then it is closed and this fails.
    pub async fn admit(&self, info: SessionInfo, s: Arc<dyn Session>) -> Result<()> {
        {
            let mut g = self.inner.lock().await;
            if !self.off.has(&info.id) {
                g.insert(info.id.clone(), (info, s));
                return Ok(());
            }
        }
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, s.close()).await;
        Err(anyhow!(crate::useroff::refusal(&info.id)))
    }

    /// End session `id` and forget it. A server that no longer answers can't hold up a
    /// terminal: after `CLOSE_TIMEOUT` the connection is dropped as it is.
    pub async fn end(&self, id: &str) {
        let Some((info, s)) = self.inner.lock().await.remove(id) else {
            return;
        };
        let Some(limit) = close_limit(&info.kind) else {
            let _ = s.close().await;
            return;
        };
        if tokio::time::timeout(limit, s.close()).await.is_err() {
            tracing::warn!(session = %id, "no clean close within {limit:?}; connection dropped");
        }
    }

    pub async fn get(&self, id: &str) -> Result<Arc<dyn Session>> {
        self.inner
            .lock()
            .await
            .get(id)
            .map(|(_, s)| s.clone())
            .ok_or_else(|| match self.off.has(id) {
                true => anyhow!("session {id} was disconnected by the user"),
                false => anyhow!("no session {id}"),
            })
    }

    pub async fn set_shell(&self, id: &str, shell: Option<String>) -> Result<()> {
        let mut inner = self.inner.lock().await;
        let (info, sess) = inner
            .get_mut(id)
            .ok_or_else(|| anyhow!("no session {id}"))?;
        sess.shell_changed(shell.as_deref());
        info.shell = shell;
        Ok(())
    }

    pub async fn set_cwd(&self, id: &str, cwd: Option<String>) -> Result<()> {
        let mut inner = self.inner.lock().await;
        let (info, _) = inner
            .get_mut(id)
            .ok_or_else(|| anyhow!("no session {id}"))?;
        info.cwd = cwd;
        Ok(())
    }

    pub async fn info(&self, id: &str) -> Option<SessionInfo> {
        self.inner.lock().await.get(id).map(|(i, _)| i.clone())
    }

    /// Record that the user just typed into `id` (called from `session_write`).
    pub async fn mark_user_write(&self, id: &str) {
        self.last_write
            .lock()
            .await
            .insert(id.to_string(), std::time::Instant::now());
    }

    /// True if the user typed into `id` within `within` (so an injected hidden
    /// command would clobber what they're typing).
    pub async fn typed_recently(&self, id: &str, within: std::time::Duration) -> bool {
        self.last_write
            .lock()
            .await
            .get(id)
            .map(|t| t.elapsed() < within)
            .unwrap_or(false)
    }

    pub async fn list(&self) -> Vec<SessionInfo> {
        self.inner
            .lock()
            .await
            .values()
            .map(|(i, _)| i.clone())
            .collect()
    }

    /// Push output bytes to the UI. Base64 so binary-safe through JSON.
    /// While the session's tab moves between windows the bytes are held instead
    /// (see `tabmove.rs`).
    pub fn emit_data(app: &AppHandle, id: &str, data: &[u8]) {
        HOLDS.data(id, data, |b| Self::emit_now(app, id, b));
    }

    fn emit_now(_app: &AppHandle, id: &str, data: &[u8]) {
        use crate::outbox::{Msg, Route};
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let t = now_ms();
        let via = match OUT.send(
            id,
            Msg::Data {
                seq,
                t,
                bytes: data.to_vec(),
            },
        ) {
            Route::Sent => "channel",
            Route::Buffered => "pending",
            Route::BufferedDropping => "pending-full",
        };
        wake_ui();
        if !data.is_empty() {
            crate::repaint::poke("output");
        }
        if TRACE.load(std::sync::atomic::Ordering::Relaxed) {
            tracing::info!(
                "[charon] out: emit session={id} seq={seq} bytes={} via={via} t={t:.1}",
                data.len()
            );
        }
    }

    fn closed_now(_app: &AppHandle, id: &str, reason: &str) {
        OUT.send(
            id,
            crate::outbox::Msg::Closed {
                reason: reason.to_string(),
            },
        );
        wake_ui();
        crate::repaint::poke("output");
    }

    /// Route `id`'s output to `ch` from now on (replacing a previous window's),
    /// after the output that arrived before any channel was attached.
    pub fn attach(id: &str, ch: tauri::ipc::Channel<OutMsg>) {
        use crate::outbox::Msg;
        let sink = Box::new(move |m: Msg| {
            let _ = ch.send(match m {
                Msg::Data { seq, t, bytes } => OutMsg::Data {
                    seq,
                    t,
                    b64: base64::engine::general_purpose::STANDARD.encode(bytes),
                },
                Msg::Closed { reason } => OutMsg::Closed { reason },
            });
        });
        let (flushed, dropped) = OUT.attach(id, sink);
        if flushed > 0 {
            wake_ui();
            crate::repaint::poke("output");
            tracing::info!(
                "[charon] out: attach session={id} flushed={flushed} dropped_bytes={dropped}"
            );
        }
    }

    pub fn emit_closed(app: &AppHandle, id: &str, reason: &str) {
        HOLDS.closed(id, reason, |r| Self::closed_now(app, id, r));
    }

    /// Park `id`'s output. An empty data event marks the point: every byte before
    /// it reached the UI, everything after waits for `release`.
    pub fn hold(app: &AppHandle, id: &str) {
        HOLDS.hold(id, || Self::emit_now(app, id, b""));
    }

    /// Resume `id`, emitting what was held (and a close that happened meanwhile).
    pub fn release(app: &AppHandle, id: &str) {
        HOLDS.release(
            id,
            |b| Self::emit_now(app, id, b),
            |r| Self::closed_now(app, id, r),
        );
    }
}

/// Where a `Coalescer` sends each flushed chunk.
type EmitFn = Box<dyn FnMut(&[u8]) + Send>;

/// Batches a session's output so the UI gets at most one event per window (16 ms)
/// instead of one per SSH packet / PTY read. The first byte of a burst is emitted
/// immediately (low latency); bytes within the window accumulate and flush
/// together. The batch tail never waits for the next event: the driver arms a
/// timer from `due_in()` and calls `flush_timer()` when it elapses, even with no
/// further traffic. A size cap bounds memory during a flood.
///
/// The emit is a closure (no `AppHandle` in the struct) so this is unit-testable
/// without a Tauri handle: an `AppHandle` in the test binary links the dialog
/// plugin's comctl32 v6 imports, and the manifest-less harness then fails on
/// Windows with STATUS_ENTRYPOINT_NOT_FOUND.
pub struct Coalescer {
    id: String,
    emit: EmitFn,
    buf: Vec<u8>,
    /// How many pushes are held in `buf` (for the log line).
    chunks: u32,
    last_flush: std::time::Instant,
    window: std::time::Duration,
    max: usize,
}

impl Coalescer {
    pub fn new(id: String, emit: impl FnMut(&[u8]) + Send + 'static) -> Self {
        Self::with_window(id, emit, std::time::Duration::from_millis(16))
    }

    pub fn with_window(
        id: String,
        emit: impl FnMut(&[u8]) + Send + 'static,
        window: std::time::Duration,
    ) -> Self {
        Self {
            id,
            emit: Box::new(emit),
            buf: Vec::new(),
            chunks: 0,
            // Start "due" so the first push flushes at once.
            last_flush: std::time::Instant::now() - window,
            window,
            max: 256 * 1024,
        }
    }

    /// Append output; flush now if the buffer hit the size cap, or the window has
    /// elapsed since the last flush. Otherwise it's held for the driver's timer.
    pub fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
        self.chunks += 1;
        if self.buf.len() >= self.max {
            self.flush("size");
        } else if self.last_flush.elapsed() >= self.window {
            self.flush("timer");
        }
    }

    /// Time until a buffered flush is due, or `None` when nothing is pending. The
    /// driver sleeps this long, then calls `flush_timer()`.
    pub fn due_in(&self) -> Option<std::time::Duration> {
        if self.buf.is_empty() {
            None
        } else {
            Some(self.window.saturating_sub(self.last_flush.elapsed()))
        }
    }

    /// Flush because the window elapsed (the driver's timer fired).
    pub fn flush_timer(&mut self) {
        self.flush("timer");
    }

    /// Flush a batch boundary (session closing, or before a hidden-command capture).
    pub fn flush_close(&mut self) {
        self.flush("close");
    }

    fn flush(&mut self, reason: &'static str) {
        if self.buf.is_empty() {
            return;
        }
        tracing::debug!(
            "[charon] coalesce: held={} flushed={} reason={} session={}",
            self.chunks,
            self.buf.len(),
            reason,
            self.id
        );
        (self.emit)(&self.buf);
        self.buf.clear();
        self.chunks = 0;
        self.last_flush = std::time::Instant::now();
    }
}

#[cfg(test)]
mod close_tests {
    #[test]
    fn an_ilo_gets_its_time_to_log_out() {
        for kind in ["ilo", "rdp", "vnc"] {
            assert_eq!(super::close_limit(kind), None, "{kind}");
        }
        for kind in ["ssh", "serial", "local"] {
            assert!(super::close_limit(kind).is_some(), "{kind}");
        }
    }
}

#[cfg(test)]
mod coalescer_tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    type Events = Arc<Mutex<Vec<Vec<u8>>>>;
    fn collector() -> (Events, impl FnMut(&[u8]) + Send + 'static) {
        let events = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let sink = events.clone();
        (events, move |b: &[u8]| {
            sink.lock().unwrap().push(b.to_vec())
        })
    }

    #[test]
    fn a_single_write_emits_once_with_all_bytes() {
        let (events, emit) = collector();
        let mut c = Coalescer::new("t".into(), emit);
        // Fresh coalescer starts "due": one write of N bytes → exactly one event now.
        c.push(b"twelve-bytes");
        let ev = events.lock().unwrap();
        assert_eq!(ev.len(), 1, "exactly one event");
        assert_eq!(ev[0], b"twelve-bytes", "all N bytes in it");
    }

    #[test]
    fn a_buffered_tail_flushes_in_one_event_within_the_window_no_more_traffic() {
        let (events, emit) = collector();
        let mut c = Coalescer::with_window("t".into(), emit, Duration::from_millis(16));
        // Prior traffic flushes immediately (event 0) and resets the window.
        c.push(b"prompt$ ");
        assert_eq!(events.lock().unwrap().len(), 1);
        // The paste echo arrives within the window → held, not emitted yet.
        c.push(b"the-pasted-command");
        assert_eq!(
            events.lock().unwrap().len(),
            1,
            "tail is held, not emitted per-event"
        );
        // A flush is pending and never waits longer than the window.
        let due = c.due_in().expect("a flush is pending");
        assert!(
            due <= Duration::from_millis(16),
            "flush is due within the window"
        );
        // The driver fires the timer with no further traffic: exactly one more event,
        // carrying the whole tail.
        c.flush_timer();
        let ev = events.lock().unwrap();
        assert_eq!(ev.len(), 2, "exactly one more event for the tail");
        assert_eq!(ev[1], b"the-pasted-command", "all tail bytes in one event");
        // Nothing else pending afterwards.
        assert!(c.due_in().is_none());
    }

    #[test]
    fn the_size_cap_flushes_a_flood_without_waiting() {
        let (events, emit) = collector();
        let mut c = Coalescer::with_window("t".into(), emit, Duration::from_millis(16));
        c.push(b"x"); // fresh → flushes (event 0)
        let big = vec![b'y'; 300 * 1024];
        c.push(&big); // exceeds the 256 KiB cap → flushes immediately (reason=size)
        let ev = events.lock().unwrap();
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[1].len(), 300 * 1024);
    }
}

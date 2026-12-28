//! Local HTTP + WebSocket proxy in front of one server's own web console (Round 8):
//! the iLO HTML5 console in a tab. One `Console` per tab, one listener on 127.0.0.1.
//!
//! - **Who may connect:** the listener answers only requests whose `Host` is
//!   `<secret>.localhost:<port>`; the secret is random per tab and compared in constant
//!   time. WebSockets must also come from that page's own origin. Everything else is 403.
//! - **Where it goes:** the route's `Dial` (direct TCP or an SSH jump host) and nowhere
//!   else; the system proxy is never used. The certificate goes to `CertCheck` once (the
//!   usual prompt); later connections must show the same one.
//! - **Login:** done here, not by the page. The page gets a random stand-in for the
//!   session key; the proxy swaps the real one in on the way out (headers, cookies,
//!   bodies, the first socket message) and takes it out of anything coming back. The
//!   password and the real key never reach the webview. `close` ends the session.
//! - **Framing:** the server's framing headers are replaced by a `frame-ancestors` for
//!   Charon's own origins; its other policies stay, and the page can talk to nobody but
//!   this proxy.
//! - **Input:** Charon's own messages (Send text, an agent) go out on the page's open
//!   console socket, between whole messages. Keys, the page's too, go through
//!   `web/keys.rs`, which sends them as short taps (*steady keys*).
//! - **View only:** a server whose console Charon doesn't know (`Model::known`) gets no
//!   input at all, not even "all keys up", until the user allows it for this connection
//!   (`allow_input`). The page may only read. It is never taken over from someone else,
//!   and gets no first message unless its layout is exactly the known one.
//! - **Staying signed in:** while the console is open Rust reads the session every few
//!   minutes, and asks for it before saying why a console ended (`web/keep.rs`).
//! - **Steps:** how far a connection got is reported as it happens (`web/steps.rs`).
//!
//! What is particular to a vendor is in a `Vendor` (`web/ilo.rs`). Nothing here logs
//! headers, bodies, keys or typed text. No Tauri types.

use super::{
    cert_fingerprint, BoxStream, CertCheck, Dial, TofuVerifier, CERT_TIMEOUT, STEP_TIMEOUT,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use async_trait::async_trait;
use bytes::Bytes;
use futures::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::client::conn::http1::SendRequest;
use hyper::header::{HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, watch, Semaphore};
use tokio::time::Instant;
use tokio_rustls::client::TlsStream;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;
use zeroize::Zeroizing;

pub mod hid;
pub mod ilo;
mod keep;
pub mod keys;
pub mod steps;

use keys::{Keyboard, Report, Tap};
use steps::{Model, Step, StepNote, Why};

/// Largest reply taken from the server (its biggest script is about 1 MB).
const MAX_REPLY: usize = 32 * 1024 * 1024;
/// Largest request the page may send.
const MAX_REQUEST: usize = 4 * 1024 * 1024;
const MAX_WS_MESSAGE: usize = 16 * 1024 * 1024;
/// Connections from the page at once, and to the server for plain requests.
const MAX_LOCAL: usize = 32;
const MAX_UPSTREAM: usize = 4;
const MAX_SOCKETS: usize = 6;
/// How long an idle connection to the server is kept for the next request.
const KEEP_IDLE: Duration = Duration::from_secs(8);
const REPLY_TIMEOUT: Duration = Duration::from_secs(45);

const SHIM: &str = include_str!("web/shim.js");
const WORKER: &str = include_str!("web/worker.js");
/// Served by the proxy itself, never asked of the server.
const SHIM_PATH: &str = "/.charon/shim.js";
/// Where the shim says what the browser sees of held keys (`page_signal`).
const KEYS_PATH: &str = "/.charon/keys";

// ------------------------------------------------------------------ what a vendor supplies

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    WrongPassword,
    NoLicence,
    NoPrivilege,
    Disabled,
    InUse,
    TooManySessions,
    /// The console page itself is missing, or is something else.
    PageFailed,
    /// The console speaks in a way Charon doesn't know.
    OtherFormat,
    /// The server ended the sign-in, and the console with it.
    SessionEnded,
    /// The server ended the console: the sign-in or a missing privilege, it can't be told.
    EndedUnclear,
    Other,
}

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WrongPassword => "wrong_password",
            Self::NoLicence => "no_licence",
            Self::NoPrivilege => "no_privilege",
            Self::Disabled => "console_disabled",
            Self::InUse => "in_use",
            Self::TooManySessions => "too_many_sessions",
            Self::PageFailed => "page_failed",
            Self::OtherFormat => "other_format",
            Self::SessionEnded => "session_ended",
            Self::EndedUnclear => "ended_unclear",
            Self::Other => "error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsoleError {
    pub kind: ErrorKind,
    pub message: String,
}

impl ConsoleError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
    pub fn other(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Other, message)
    }
}

impl From<anyhow::Error> for ConsoleError {
    fn from(e: anyhow::Error) -> Self {
        Self::other(format!("{e:#}"))
    }
}

/// A session on the server. The token never leaves Rust.
pub struct Login {
    pub token: Zeroizing<String>,
    pub location: String,
}

/// What the server says about a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    /// It holds. `console` = whether its account may use the console, if that was told.
    Valid {
        console: Option<bool>,
    },
    Gone,
    /// No answer, or none that says.
    Unknown,
}

/// The real session key and what the page has instead (same length).
pub struct Keys {
    pub real: Zeroizing<String>,
    pub stand_in: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocketKind {
    Console,
    Media,
}

/// Which of the console's sockets a connection turned out to be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    /// Picture down, keys and mouse up.
    Input,
    /// Notices about the session.
    Notices,
    Other,
}

pub enum Hello {
    Open,
    Refused(ConsoleError),
}

/// A pointer position in desktop pixels of a `width`×`height` picture.
#[derive(Debug, Clone, Copy)]
pub struct Mouse {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    /// 1 left, 2 right, 4 middle.
    pub buttons: u8,
    pub wheel: i8,
}

/// Everything particular to one make of console.
#[async_trait]
pub trait Vendor: Send + Sync {
    fn name(&self) -> &'static str;
    /// The console page's path.
    fn page(&self) -> &'static str;
    /// What the server says it is, before anyone signs in, and the HTTP status.
    async fn identify(&self, up: &Upstream) -> (Model, u16);
    async fn login(
        &self,
        up: &Upstream,
        user: &str,
        password: &str,
    ) -> std::result::Result<Login, ConsoleError>;
    /// Reasons the console can't work, known before opening it.
    async fn check(&self, up: &Upstream, login: &Login) -> std::result::Result<(), ConsoleError>;
    async fn logout(&self, up: &Upstream, login: &Login) -> Result<()>;
    /// How often an open console's session has to be read for the server to keep it;
    /// None = it needs nothing.
    fn keep_alive(&self) -> Option<Duration>;
    /// One small read of the session, which counts as use.
    async fn session(&self, up: &Upstream, login: &Login) -> SessionState;
    /// The request header that carries the session key.
    fn key_header(&self) -> &'static str;
    /// The Cookie header the server expects.
    fn cookie(&self, token: &str) -> String;
    /// What `document.cookie` holds in the page.
    fn page_cookies(&self, stand_in: &str) -> Vec<(&'static str, String)>;
    /// The id of the canvas the picture is on.
    fn canvas(&self) -> &'static str;
    /// A script the page runs as a worker and that opens the sockets.
    fn is_worker(&self, path: &str) -> bool;
    fn allows(&self, method: &Method, path: &str) -> bool;
    /// A request that only reads, although it isn't a GET.
    fn only_reads(&self, path: &str) -> bool;
    fn socket(&self, path: &str) -> Option<SocketKind>;
    /// Put the real key into a socket's first message; Err = not what the page sends.
    fn page_hello(
        &self,
        kind: SocketKind,
        msg: &mut [u8],
        keys: &Keys,
        take_over: bool,
    ) -> Result<Channel>;
    /// Is this first message laid out exactly as Charon knows it, to the last byte?
    fn sure_of_hello(&self, msg: &[u8], keys: &Keys) -> bool;
    /// Is the server's first answer one Charon knows?
    fn sure_of_answer(&self, msg: &[u8]) -> bool;
    /// A page message the picture needs and that is no input.
    fn for_picture(&self, msg: &[u8]) -> bool;
    fn server_hello(&self, msg: &[u8]) -> Hello;
    /// Something on the notices socket that ends or explains the session.
    fn notice(&self, msg: &[u8]) -> Option<ConsoleError>;
    fn key_message(&self, report: Report) -> Vec<u8>;
    /// The report in a key message from the page; None = another message.
    fn key_report(&self, msg: &[u8]) -> Option<Report>;
    fn mouse_message(&self, m: &Mouse) -> Vec<u8>;
}

// ------------------------------------------------------------------ the way to the server

pub struct ApiReply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Bytes,
}

/// TLS connections to the one server a console belongs to.
pub struct Upstream {
    what: &'static str,
    dial: Arc<dyn Dial>,
    cert: Option<Arc<dyn CertCheck>>,
    /// The fingerprint accepted for this tab.
    pinned: tokio::sync::Mutex<Option<String>>,
    tls: tokio_rustls::TlsConnector,
    server_name: rustls::pki_types::ServerName<'static>,
    /// `host[:port]` as the server sees itself addressed.
    authority: String,
    idle: Mutex<Vec<(Instant, SendRequest<Full<Bytes>>)>>,
    slots: Semaphore,
    events: WebSink,
    /// The first connection's steps have been told.
    met: AtomicBool,
    /// HTTP status of the newest reply.
    status: AtomicU16,
}

impl Upstream {
    fn new(
        what: &'static str,
        host: &str,
        port: u16,
        dial: Arc<dyn Dial>,
        cert: Option<Arc<dyn CertCheck>>,
        events: WebSink,
    ) -> Result<Self> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(TofuVerifier(provider)))
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        let bare = host.trim_matches(['[', ']']);
        let shown = if bare.contains(':') {
            format!("[{bare}]")
        } else {
            bare.to_string()
        };
        Ok(Self {
            what,
            dial,
            cert,
            pinned: Default::default(),
            tls: tokio_rustls::TlsConnector::from(Arc::new(config)),
            server_name: rustls::pki_types::ServerName::try_from(bare.to_string())
                .with_context(|| format!("{bare:?} is not a host name"))?,
            authority: if port == 443 {
                shown
            } else {
                format!("{shown}:{port}")
            },
            idle: Mutex::default(),
            slots: Semaphore::new(MAX_UPSTREAM),
            events,
            met: AtomicBool::new(false),
            status: AtomicU16::new(0),
        })
    }

    fn step(&self, s: StepNote) {
        (self.events)(WebEvent::Step(s));
    }

    /// Connect, with the certificate check, and keep the connection for the first request.
    async fn meet(&self) -> Result<()> {
        let send = self.fresh().await?;
        self.idle.lock().unwrap().push((Instant::now(), send));
        Ok(())
    }

    fn origin(&self) -> String {
        format!("https://{}", self.authority)
    }

    async fn connect(&self) -> Result<TlsStream<BoxStream>> {
        let first = !self.met.swap(true, Ordering::Relaxed);
        let tell = |s: StepNote| {
            if first {
                self.step(s);
            }
        };
        let dialed = self.dial.dial().await;
        let (tcp, _) =
            dialed.inspect_err(|_| tell(StepNote::failed(Step::Tls, Why::NoConnection)))?;
        let tls = tokio::time::timeout(
            STEP_TIMEOUT,
            self.tls.connect(self.server_name.clone(), tcp),
        )
        .await
        .map_err(|_| anyhow!("the TLS handshake with the {} timed out", self.what))
        .and_then(|r| r.with_context(|| format!("TLS handshake with the {}", self.what)))
        .inspect_err(|_| tell(StepNote::failed(Step::Tls, Why::TlsFailed)))?;
        tell(StepNote::ok(Step::Tls));
        let chain: Vec<Vec<u8>> = tls
            .get_ref()
            .1
            .peer_certificates()
            .unwrap_or_default()
            .iter()
            .map(|c| c.as_ref().to_vec())
            .collect();
        let leaf = chain
            .first()
            .ok_or_else(|| anyhow!("the {} presented no certificate", self.what))?;
        let fp = cert_fingerprint(leaf);
        // Held while the user is asked, so a second connection doesn't ask again.
        let mut pinned = self.pinned.lock().await;
        match &*pinned {
            Some(p) => {
                if *p != fp {
                    self.step(StepNote::failed(Step::Certificate, Why::CertificateChanged));
                    bail!(
                        "the {} answered with a different certificate than before",
                        self.what
                    );
                }
            }
            None => {
                if let Some(check) = &self.cert {
                    tokio::time::timeout(CERT_TIMEOUT, check.check(&chain))
                        .await
                        .unwrap_or_else(|_| Err(anyhow!("no answer to the certificate prompt")))
                        .inspect_err(|_| {
                            tell(StepNote::failed(Step::Certificate, Why::CertificateRefused))
                        })?;
                }
                tell(StepNote::ok(Step::Certificate));
                *pinned = Some(fp);
            }
        }
        Ok(tls)
    }

    fn take_idle(&self) -> Option<SendRequest<Full<Bytes>>> {
        let mut idle = self.idle.lock().unwrap();
        idle.retain(|(since, s)| since.elapsed() < KEEP_IDLE && !s.is_closed());
        idle.pop().map(|(_, s)| s)
    }

    async fn fresh(&self) -> Result<SendRequest<Full<Bytes>>> {
        let tls = self.connect().await?;
        let (send, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls)).await?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        Ok(send)
    }

    /// One request, with the whole reply in memory. `headers` are sent as given, plus Host.
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        headers: HeaderMap,
        body: Bytes,
    ) -> Result<ApiReply> {
        let _slot = self.slots.acquire().await?;
        let safe = method == Method::GET || method == Method::HEAD;
        let build = || -> Result<Request<Full<Bytes>>> {
            let mut r = Request::builder()
                .method(method.clone())
                .uri(path)
                .body(Full::new(body.clone()))?;
            *r.headers_mut() = headers.clone();
            r.headers_mut()
                .insert("host", HeaderValue::from_str(&self.authority)?);
            r.headers_mut()
                .insert("accept-encoding", HeaderValue::from_static("identity"));
            Ok(r)
        };
        let mut reused = self.take_idle();
        loop {
            let was_reused = reused.is_some();
            let mut send = match reused.take() {
                Some(s) => s,
                None => self.fresh().await?,
            };
            let sent = tokio::time::timeout(REPLY_TIMEOUT, send.try_send_request(build()?))
                .await
                .map_err(|_| anyhow!("the {} did not answer", self.what))?;
            match sent {
                Ok(resp) => return self.read(resp, send).await,
                Err(mut e) => {
                    // An idle connection the server had closed meanwhile: once more on a
                    // new one, if the request can't have been acted on.
                    if was_reused && (e.take_message().is_some() || safe) {
                        continue;
                    }
                    return Err(e.into_error())
                        .with_context(|| format!("request to the {}", self.what));
                }
            }
        }
    }

    async fn read(
        &self,
        resp: Response<Incoming>,
        mut send: SendRequest<Full<Bytes>>,
    ) -> Result<ApiReply> {
        let (parts, body) = resp.into_parts();
        self.status.store(parts.status.as_u16(), Ordering::Relaxed);
        let header = |n: &str| {
            parts
                .headers
                .get(n)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_ascii_lowercase()
        };
        if header("content-type").starts_with("text/event-stream") {
            // Never ends, so it can't be passed on whole; the console page doesn't use it.
            // 204 tells an EventSource not to try again.
            return Ok(ApiReply {
                status: StatusCode::NO_CONTENT,
                headers: HeaderMap::new(),
                body: Bytes::new(),
            });
        }
        let body = tokio::time::timeout(REPLY_TIMEOUT, Limited::new(body, MAX_REPLY).collect())
            .await
            .map_err(|_| anyhow!("the {}'s reply stopped", self.what))?
            .map_err(|e| anyhow!("the {}'s reply: {e}", self.what))?
            .to_bytes();
        let body = match header("content-encoding").as_str() {
            "" | "identity" => body,
            "gzip" => gunzip(&body)?,
            other => bail!("the {} sent {other:?} encoding", self.what),
        };
        if let Ok(Ok(())) = tokio::time::timeout(Duration::from_millis(100), send.ready()).await {
            let mut idle = self.idle.lock().unwrap();
            if idle.len() < MAX_UPSTREAM {
                idle.push((Instant::now(), send));
            }
        }
        Ok(ApiReply {
            status: parts.status,
            headers: parts.headers,
            body,
        })
    }

    async fn socket(
        &self,
        path: &str,
        cookie: &str,
    ) -> Result<WebSocketStream<TlsStream<BoxStream>>> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let tls = self.connect().await?;
        let mut req = format!("wss://{}{path}", self.authority).into_client_request()?;
        let mut cookie = HeaderValue::from_str(cookie)?;
        cookie.set_sensitive(true);
        req.headers_mut().insert("cookie", cookie);
        req.headers_mut()
            .insert("origin", HeaderValue::from_str(&self.origin())?);
        let (ws, _) = tokio::time::timeout(
            STEP_TIMEOUT,
            tokio_tungstenite::client_async_with_config(req, tls, Some(ws_config())),
        )
        .await
        .map_err(|_| anyhow!("the {} did not open the socket", self.what))?
        .with_context(|| format!("open the {}'s socket", self.what))?;
        Ok(ws)
    }
}

fn gunzip(body: &[u8]) -> Result<Bytes> {
    use std::io::Read;
    let mut out = Vec::new();
    flate2::read::MultiGzDecoder::new(body)
        .take(MAX_REPLY as u64 + 1)
        .read_to_end(&mut out)
        .context("unpack the reply")?;
    ensure!(out.len() <= MAX_REPLY, "the reply is too large");
    Ok(out.into())
}

fn ws_config() -> WebSocketConfig {
    WebSocketConfig::default()
        .max_message_size(Some(MAX_WS_MESSAGE))
        .max_frame_size(Some(MAX_WS_MESSAGE))
}

// ------------------------------------------------------------------ a console tab

/// What happened on the console, for the tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebEvent {
    /// The picture and input socket is open.
    Connected,
    /// The server refused it (in use, no licence, …).
    Refused(ConsoleError),
    /// It was open and ended; the reason when one was given.
    Closed(Option<ConsoleError>),
    /// For the tab's connection list.
    Note(Note),
    /// What the server is, before the sign-in.
    Model(Model),
    /// How a step of the connection went.
    Step(StepNote),
}

/// Something about the connection that can matter to typing. Times only: never which
/// keys, nor any text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// The connection took no data for so many ms.
    Stall(u64),
    /// Nothing came back for so many ms after a key.
    Quiet(u64),
    /// The page passed a key-up on so many ms after the browser had it.
    LateKeyUp(u64),
    /// The page never passed a key-up on.
    LostKeyUp,
    /// Keys were still down when the page went away, and were let go.
    Released,
    /// The page was loaded again on the same login.
    PageLoaded,
    /// View only: a page message of so many bytes was held back (told once per length).
    Held(u64),
}

impl Note {
    pub fn parts(self) -> (&'static str, Option<u64>) {
        match self {
            Self::Stall(ms) => ("stall", Some(ms)),
            Self::Quiet(ms) => ("quiet", Some(ms)),
            Self::LateKeyUp(ms) => ("late_key_up", Some(ms)),
            Self::LostKeyUp => ("lost_key_up", None),
            Self::Released => ("released", None),
            Self::PageLoaded => ("page_loaded", None),
            Self::Held(bytes) => ("held", Some(bytes)),
        }
    }
}

/// Shorter ones are not worth a line.
const NOTE_STALL: Duration = Duration::from_millis(250);
const NOTE_QUIET: Duration = Duration::from_millis(1000);
const NOTE_LATE: Duration = Duration::from_millis(150);
const NOTE_LOST: Duration = Duration::from_secs(2);

pub type WebSink = Arc<dyn Fn(WebEvent) + Send + Sync>;

/// How keys go to the server (per connection).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyOptions {
    /// Send the page's keys as short taps; off = as the page sends them.
    pub steady: bool,
    pub hold: Duration,
}

impl Default for KeyOptions {
    fn default() -> Self {
        Self {
            steady: true,
            hold: keys::HOLD,
        }
    }
}

/// What Charon puts on the console socket.
enum Inject {
    /// A whole message, as it is.
    Raw(Vec<u8>),
    /// A key press; answered when the key is up again.
    Tap(Tap, oneshot::Sender<()>),
    /// Send text starts or ends: the page's own keys are held back meanwhile.
    Typing(bool),
    /// Drop waiting keys and let go of everything.
    Clear,
    Options(KeyOptions),
}

/// What the browser last said about held keys. Only the newest counts.
#[derive(Debug, Clone, Copy, Default)]
struct Signal {
    seq: u64,
    /// A key was still down at that time; None = none is.
    down: Option<Instant>,
    /// The last time a key went up.
    up: Option<Instant>,
    /// How often the page has lost the keyboard.
    blurs: u64,
}

/// How a Send text ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Typed {
    pub sent: usize,
    pub cancelled: bool,
}

pub struct Target {
    pub vendor: Arc<dyn Vendor>,
    pub host: String,
    pub port: u16,
    pub dial: Arc<dyn Dial>,
    /// None = accept any certificate (tests).
    pub cert: Option<Arc<dyn CertCheck>>,
    pub user: String,
    pub password: Zeroizing<String>,
    /// Origins that may show the page in a frame.
    pub parents: Vec<String>,
    pub events: WebSink,
    pub keys: KeyOptions,
}

struct Inner {
    vendor: Arc<dyn Vendor>,
    up: Upstream,
    login: Login,
    keys: Keys,
    /// `<secret>.localhost:<port>`.
    host: String,
    parents: Vec<String>,
    events: WebSink,
    /// The open picture/input socket: (which one, its queue).
    input: Mutex<Option<(u64, mpsc::Sender<Inject>)>>,
    next_id: AtomicU64,
    key_options: Mutex<KeyOptions>,
    signal: watch::Sender<Signal>,
    /// Held by the one Send text that may run.
    typing: tokio::sync::Mutex<()>,
    /// Goes up when typing must stop.
    type_stop: watch::Sender<u64>,
    /// The user chose to take the console from whoever has it; good for one try.
    take_over: AtomicBool,
    notice: Mutex<Option<ConsoleError>>,
    /// The sign-in is over on the server. The picture may still be there.
    gone: AtomicBool,
    /// When the console was last open (at first: when the sign-in was done).
    seen: Mutex<Instant>,
    sockets: Arc<Semaphore>,
    page_loads: AtomicU64,
    stop: watch::Sender<bool>,
    /// Charon knows this console (`Model::known`).
    known: bool,
    /// The user allowed input on one it doesn't know, for this connection.
    allowed: AtomicBool,
}

impl Inner {
    /// May anything but looking reach the server?
    fn input_ok(&self) -> bool {
        self.known || self.allowed.load(Ordering::SeqCst)
    }

    fn step(&self, s: StepNote) {
        (self.events)(WebEvent::Step(s));
    }

    /// The connection can't work: say so now instead of waiting for the page.
    fn give_up(&self, kind: ErrorKind, message: impl Into<String>) {
        (self.events)(WebEvent::Refused(ConsoleError::new(kind, message)));
    }
}

/// What a view-only console answers to input, an agent's too.
const VIEW_ONLY: &str = "this console is view-only: Charon doesn't know this iLO's console yet. Only the user can allow typing, with \"Allow typing\" in the tab";

/// One console tab's proxy and its session on the server.
pub struct Console {
    inner: Arc<Inner>,
    closed: tokio::sync::Mutex<bool>,
}

impl Console {
    /// Log in to the server and start the proxy.
    pub async fn open(t: Target) -> std::result::Result<Arc<Self>, ConsoleError> {
        let keep = t.vendor.keep_alive();
        Self::open_keeping(t, keep).await
    }

    async fn open_keeping(
        t: Target,
        keep: Option<Duration>,
    ) -> std::result::Result<Arc<Self>, ConsoleError> {
        let up = Upstream::new(
            t.vendor.name(),
            &t.host,
            t.port,
            t.dial,
            t.cert,
            t.events.clone(),
        )?;
        up.meet().await?;
        let (model, status) = t.vendor.identify(&up).await;
        let known = model.known;
        up.step(
            match model.name {
                Some(_) => StepNote::ok(Step::Generation),
                None => StepNote::failed(Step::Generation, Why::GenerationUnknown),
            }
            .http(status),
        );
        (t.events)(WebEvent::Model(model));
        up.status.store(0, Ordering::Relaxed);
        let signed_in = |r: Option<&ConsoleError>| {
            let s = match r {
                None => StepNote::ok(Step::SignIn),
                Some(e) => StepNote::failed(Step::SignIn, Why::Told(e.kind)),
            };
            up.step(s.http(up.status.load(Ordering::Relaxed)));
        };
        let login = t
            .vendor
            .login(&up, &t.user, &t.password)
            .await
            .inspect_err(|e| signed_in(Some(e)))?;
        signed_in(None);
        let started = async {
            let checked = t.vendor.check(&up, &login).await;
            checked.inspect_err(|e| up.step(StepNote::failed(Step::SignIn, Why::Told(e.kind))))?;
            let listener = TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|e| ConsoleError::other(format!("start the console proxy: {e}")))?;
            let port = listener
                .local_addr()
                .map_err(|e| ConsoleError::other(e.to_string()))?
                .port();
            Ok::<_, ConsoleError>((listener, port))
        }
        .await;
        let (listener, port) = match started {
            Ok(x) => x,
            Err(e) => {
                let _ = end_session(&*t.vendor, &up, &login).await;
                return Err(e);
            }
        };
        let keys = Keys {
            stand_in: stand_in(login.token.len()),
            real: login.token.clone(),
        };
        let inner = Arc::new(Inner {
            vendor: t.vendor,
            up,
            login,
            keys,
            // 32 hex digits: a DNS label holds 63.
            host: format!("{}.localhost:{port}", uuid::Uuid::new_v4().simple()),
            parents: t.parents,
            events: t.events,
            input: Mutex::default(),
            next_id: AtomicU64::new(1),
            key_options: Mutex::new(t.keys),
            signal: watch::channel(Signal::default()).0,
            typing: Default::default(),
            type_stop: watch::channel(0).0,
            take_over: AtomicBool::new(false),
            notice: Mutex::default(),
            gone: AtomicBool::new(false),
            seen: Mutex::new(Instant::now()),
            sockets: Arc::new(Semaphore::new(MAX_SOCKETS)),
            page_loads: AtomicU64::new(0),
            stop: watch::channel(false).0,
            known,
            allowed: AtomicBool::new(false),
        });
        tokio::spawn(accept(listener, inner.clone()));
        if let Some(every) = keep {
            tokio::spawn(keep::run(inner.clone(), every, SystemTime::now));
        }
        Ok(Arc::new(Self {
            inner,
            closed: Default::default(),
        }))
    }

    /// The page to show in the tab's frame.
    pub fn url(&self) -> String {
        format!("http://{}{}", self.inner.host, self.inner.vendor.page())
    }

    /// The page's origin (`postMessage` checks).
    pub fn origin(&self) -> String {
        format!("http://{}", self.inner.host)
    }

    pub fn connected(&self) -> bool {
        self.inner.input.lock().unwrap().is_some()
    }

    /// The next console socket the page opens takes the console from its current user.
    pub fn allow_take_over(&self) -> Result<()> {
        ensure!(
            self.inner.known,
            "Charon doesn't take over a console it doesn't know"
        );
        self.inner.take_over.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// The user allowed typing on a console Charon doesn't know, until it closes.
    pub fn allow_input(&self) -> Result<()> {
        ensure!(self.connected(), "the console is not connected");
        self.inner.allowed.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn may_type(&self) -> Result<()> {
        ensure!(self.inner.input_ok(), VIEW_ONLY);
        Ok(())
    }

    async fn send(&self, msg: Inject) -> Result<()> {
        let tx = self
            .inner
            .input
            .lock()
            .unwrap()
            .as_ref()
            .map(|i| i.1.clone());
        tx.ok_or_else(|| anyhow!("the console is not connected"))?
            .send(msg)
            .await
            .map_err(|_| anyhow!("the console is not connected"))
    }

    pub async fn mouse(&self, m: &Mouse) -> Result<()> {
        self.may_type()?;
        self.send(Inject::Raw(self.inner.vendor.mouse_message(m)))
            .await
    }

    /// Press a key and wait until it is up again.
    pub async fn press(&self, tap: Tap) -> Result<()> {
        self.may_type()?;
        let (tx, rx) = oneshot::channel();
        self.send(Inject::Tap(tap, tx)).await?;
        rx.await
            .map_err(|_| anyhow!("the key was not sent: stopped, or the console closed"))
    }

    /// Type, one key at a time with `gap` between them. `progress` hears how many are
    /// done. One text at a time; the page's own keys are held back meanwhile.
    pub async fn type_taps(
        &self,
        taps: &[Tap],
        gap: Duration,
        progress: impl Fn(usize),
    ) -> Result<Typed> {
        self.may_type()?;
        let _one = self
            .inner
            .typing
            .try_lock()
            .map_err(|_| anyhow!("Charon is already typing in this console"))?;
        let mut stop = self.inner.type_stop.subscribe();
        self.send(Inject::Typing(true)).await?;
        let mut sent = 0;
        let work = async {
            for t in taps {
                self.press(*t).await?;
                sent += 1;
                progress(sent);
                tokio::time::sleep(gap).await;
            }
            anyhow::Ok(())
        };
        let end = tokio::select! {
            biased;
            _ = stop.changed() => None,
            r = work => Some(r),
        };
        // Whatever happened, nothing stays down. (Fails only when the console is gone.)
        let _ = self.send(Inject::Clear).await;
        let _ = self.send(Inject::Typing(false)).await;
        match end {
            Some(Err(e)) => Err(e.context(format!("stopped after {sent} of {}", taps.len()))),
            end => Ok(Typed {
                sent,
                cancelled: end.is_none(),
            }),
        }
    }

    /// Stop typing, drop waiting keys and let go of every key.
    pub async fn stop_keys(&self) {
        self.inner.type_stop.send_modify(|n| *n += 1);
        let _ = self.send(Inject::Clear).await;
    }

    pub async fn set_keys(&self, o: KeyOptions) {
        *self.inner.key_options.lock().unwrap() = o;
        let _ = self.send(Inject::Options(o)).await;
    }

    pub fn keys(&self) -> KeyOptions {
        *self.inner.key_options.lock().unwrap()
    }

    /// Stop the proxy and end the session on the server. Safe to call twice.
    pub async fn close(&self) {
        let _ = self.end().await;
    }

    /// `close`, saying whether the server ended the session. The second time does
    /// nothing.
    pub async fn end(&self) -> Result<()> {
        let mut closed = self.closed.lock().await;
        if std::mem::replace(&mut *closed, true) {
            return Ok(());
        }
        self.inner.type_stop.send_modify(|n| *n += 1);
        if self.connected() {
            let _ = tokio::time::timeout(Duration::from_millis(200), async {
                self.stop_keys().await;
                // Let the message leave before the socket goes.
                tokio::time::sleep(Duration::from_millis(30)).await;
            })
            .await;
        }
        let i = &self.inner;
        i.stop.send_replace(true);
        end_session(&*i.vendor, &i.up, &i.login).await
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // `close` ends the session; this only makes sure no listener outlives the tab.
        self.inner.stop.send_replace(true);
    }
}

async fn end_session(vendor: &dyn Vendor, up: &Upstream, login: &Login) -> Result<()> {
    up.status.store(0, Ordering::Relaxed);
    let r = tokio::time::timeout(Duration::from_secs(8), vendor.logout(up, login))
        .await
        .unwrap_or_else(|_| Err(anyhow!("no answer")));
    match &r {
        Ok(()) => tracing::info!("{} session ended", vendor.name()),
        Err(e) => tracing::warn!("{} session not ended: {e:#}", vendor.name()),
    }
    let status = up.status.load(Ordering::Relaxed);
    up.step(
        match &r {
            Ok(()) => StepNote::ok(Step::SignOut),
            Err(_) if status == 0 => StepNote::failed(Step::SignOut, Why::NoAnswer),
            Err(_) => StepNote::failed(Step::SignOut, Why::HttpError),
        }
        .http(status),
    );
    r
}

/// A random key as long as the real one. Starts with a letter: the page parses cookie
/// values as JSON first, and digits would come back as a number.
fn stand_in(len: usize) -> String {
    let mut s = String::from("c");
    while s.len() < len {
        s.push_str(&uuid::Uuid::new_v4().simple().to_string());
    }
    s.truncate(len.max(1));
    s
}

/// `from` → `to` everywhere in `data` (same length); None = nothing to change.
fn swap(data: &[u8], from: &str, to: &str) -> Option<Vec<u8>> {
    let (f, t) = (from.as_bytes(), to.as_bytes());
    if f.is_empty() || f.len() != t.len() || data.len() < f.len() {
        return None;
    }
    let mut out: Option<Vec<u8>> = None;
    let mut i = 0;
    while i + f.len() <= data.len() {
        if data[i] == f[0] && &data[i..i + f.len()] == f {
            out.get_or_insert_with(|| data.to_vec())[i..i + f.len()].copy_from_slice(t);
            i += f.len();
        } else {
            i += 1;
        }
    }
    out
}

async fn stopped(mut rx: watch::Receiver<bool>) {
    let _ = rx.wait_for(|s| *s).await;
}

async fn accept(listener: TcpListener, inner: Arc<Inner>) {
    let room = Arc::new(Semaphore::new(MAX_LOCAL));
    let stop = inner.stop.subscribe();
    loop {
        let sock = tokio::select! {
            _ = stopped(stop.clone()) => return,
            r = listener.accept() => match r {
                Ok((s, _)) => s,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            },
        };
        let Ok(permit) = room.clone().try_acquire_owned() else {
            continue; // dropped: too many connections
        };
        sock.set_nodelay(true).ok();
        let (inner, stop) = (inner.clone(), stop.clone());
        tokio::spawn(async move {
            let _permit = permit;
            let service = hyper::service::service_fn(move |req| {
                let inner = inner.clone();
                async move { Ok::<_, Infallible>(handle(inner, req).await) }
            });
            let conn = hyper::server::conn::http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(STEP_TIMEOUT)
                .max_buf_size(64 * 1024)
                .serve_connection(TokioIo::new(sock), service)
                .with_upgrades();
            tokio::select! {
                _ = conn => {}
                _ = stopped(stop) => {}
            }
        });
    }
}

type Reply = Response<Full<Bytes>>;

fn plain(status: StatusCode, text: &str) -> Reply {
    let mut r = Response::new(Full::new(Bytes::copy_from_slice(text.as_bytes())));
    *r.status_mut() = status;
    r.headers_mut()
        .insert("content-type", HeaderValue::from_static("text/plain"));
    r
}

async fn handle(inner: Arc<Inner>, req: Request<Incoming>) -> Reply {
    let host = req
        .headers()
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !crate::mcp::token_matches(&host, &inner.host)
        || req.headers().get_all("host").iter().count() != 1
        || req.uri().authority().is_some()
        || !req.uri().path().starts_with('/')
    {
        return plain(StatusCode::FORBIDDEN, "not allowed");
    }
    let path = req.uri().path().to_string();
    if path == SHIM_PATH {
        return shim(&inner);
    }
    if path == KEYS_PATH {
        return page_signal(&inner, req).await;
    }
    if req.headers().contains_key("upgrade") {
        return match upgrade(inner, req, &path).await {
            Ok(r) => r,
            Err((status, why)) => plain(status, why),
        };
    }
    // Compared decoded, so an escaped path doesn't slip past.
    if !inner.vendor.allows(req.method(), &unescape(&path)) {
        return plain(StatusCode::FORBIDDEN, "Charon handles this itself");
    }
    // View only: the page's own power buttons and settings are input too.
    let reads = matches!(*req.method(), Method::GET | Method::HEAD);
    if !reads && !inner.input_ok() && !inner.vendor.only_reads(&unescape(&path)) {
        return plain(StatusCode::FORBIDDEN, "view only");
    }
    let worker = req
        .headers()
        .get("sec-fetch-dest")
        .is_some_and(|d| d == "worker");
    if !inner.known && worker && !inner.vendor.is_worker(&path) {
        inner.step(StepNote::failed(Step::Scripts, Why::DecoderOtherName));
    }
    let is_page = path == inner.vendor.page();
    match forward(&inner, req, &path).await {
        Ok(r) => r,
        Err(e) => {
            // The reason has no request data in it: dial, TLS and size errors only.
            tracing::info!("console request failed: {e:#}");
            if is_page {
                page_failed(&inner, Why::NoConnection, 0);
            }
            plain(StatusCode::BAD_GATEWAY, "Charon could not reach the server")
        }
    }
}

/// The console page can't be shown. On its first load that ends the attempt; a page that
/// is loaded again has lost its socket, which the tab hears of anyway.
fn page_failed(inner: &Inner, why: Why, status: u16) {
    inner.step(StepNote::failed(Step::Page, why).http(status));
    if inner.page_loads.load(Ordering::Relaxed) == 0 {
        let what = match why {
            Why::PageNotFound => "the iLO has no console page where Charon looks for it",
            Why::Redirected => "the iLO sent the console page somewhere else",
            Why::NotAPage => "the iLO sent something else than its console page",
            Why::NoConnection => "the iLO's console page could not be loaded",
            _ => "the iLO did not give its console page",
        };
        let http = match status {
            0 => String::new(),
            n => format!(" (HTTP {n})"),
        };
        inner.give_up(ErrorKind::PageFailed, format!("{what}{http}"));
    }
}

fn unescape(path: &str) -> String {
    let b = path.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| path.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn shim(inner: &Inner) -> Reply {
    let cookies: serde_json::Map<String, serde_json::Value> = inner
        .vendor
        .page_cookies(&inner.keys.stand_in)
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.into()))
        .collect();
    let config = serde_json::json!({
        "cookies": cookies,
        "parents": inner.parents,
        "canvas": inner.vendor.canvas(),
        "keys": KEYS_PATH,
        "watchLogin": !inner.known,
    });
    let mut r = plain(StatusCode::OK, &format!("{WORKER}{SHIM}({config});\n"));
    let h = r.headers_mut();
    h.insert(
        "content-type",
        HeaderValue::from_static("text/javascript; charset=utf-8"),
    );
    h.insert("cache-control", HeaderValue::from_static("no-store"));
    r
}

/// The shim's word on held keys: a letter and a counter. `h12` a key is still down,
/// `u13` one went up, `b14` the page lost the keyboard.
async fn page_signal(inner: &Inner, req: Request<Incoming>) -> Reply {
    let ours = req
        .headers()
        .get("origin")
        .is_some_and(|o| o.as_bytes() == format!("http://{}", inner.host).as_bytes());
    if !ours || req.method() != Method::POST {
        return plain(StatusCode::FORBIDDEN, "not allowed");
    }
    let Ok(body) = Limited::new(req.into_body(), 32).collect().await else {
        return plain(StatusCode::PAYLOAD_TOO_LARGE, "too large");
    };
    let body = body.to_bytes();
    let seq = std::str::from_utf8(&body)
        .ok()
        .and_then(|s| s.get(1..)?.parse::<u64>().ok());
    let (Some(seq), Some(what @ (b'h' | b'u' | b'b'))) = (seq, body.first()) else {
        return plain(StatusCode::BAD_REQUEST, "bad signal");
    };
    inner.signal.send_modify(|s| {
        if *what == b'b' {
            s.blurs += 1;
        }
        if *what == b'u' {
            s.up = Some(Instant::now());
        }
        // They may overtake each other.
        if seq > s.seq {
            s.seq = seq;
            s.down = (*what == b'h').then(Instant::now);
        }
    });
    let mut r = plain(StatusCode::NO_CONTENT, "");
    r.headers_mut().remove("content-type");
    r
}

/// Request headers passed on to the server. Everything else stays here (the page's
/// address holds the tab's secret, and the browser's own headers name this machine).
const PASS_UP: &[&str] = &[
    "accept",
    "accept-language",
    "content-type",
    "if-match",
    "odata-version",
    "user-agent",
    "x-client-type",
    "x-requested-with",
];
/// Reply headers passed on to the page. Cookies, session keys and login challenges
/// (`WWW-Authenticate` opens a password box) are not among them.
const PASS_DOWN: &[&str] = &[
    "allow",
    "content-disposition",
    "content-language",
    "content-type",
    "odata-version",
    "retry-after",
    "x-content-type-options",
];

async fn forward(inner: &Inner, req: Request<Incoming>, path: &str) -> Result<Reply> {
    let (v, keys) = (&inner.vendor, &inner.keys);
    let (parts, body) = req.into_parts();
    let mut up = HeaderMap::new();
    for name in PASS_UP {
        if let Some(val) = parts.headers.get(*name) {
            up.insert(HeaderName::from_static(name), val.clone());
        }
    }
    let mut secret = |name: &'static str, value: &str| -> Result<()> {
        let mut val = HeaderValue::from_str(value)?;
        val.set_sensitive(true);
        up.insert(HeaderName::from_static(name), val);
        Ok(())
    };
    // The stand-in, and only it, becomes the real key.
    if parts
        .headers
        .get(v.key_header())
        .is_some_and(|k| k.as_bytes() == keys.stand_in.as_bytes())
    {
        secret(v.key_header(), &keys.real)?;
    }
    secret("cookie", &v.cookie(&keys.real))?;
    if parts.headers.contains_key("origin") {
        up.insert("origin", HeaderValue::from_str(&inner.up.origin())?);
    }
    if let Some(r) = parts.headers.get("referer").and_then(|r| r.to_str().ok()) {
        if let Some(rest) = r.strip_prefix(&format!("http://{}", inner.host)) {
            up.insert(
                "referer",
                HeaderValue::from_str(&format!("{}{rest}", inner.up.origin()))?,
            );
        }
    }
    let body = match Limited::new(body, MAX_REQUEST).collect().await {
        Ok(b) => b.to_bytes(),
        Err(_) => return Ok(plain(StatusCode::PAYLOAD_TOO_LARGE, "too large")),
    };
    let body = swap(&body, &keys.stand_in, &keys.real).map_or(body, Bytes::from);
    let target = parts.uri.path_and_query().map_or(path, |p| p.as_str());
    let reply = inner
        .up
        .request(parts.method.clone(), target, up, body)
        .await?;

    let status = reply.status.as_u16();
    if path == v.page() {
        let html = reply
            .headers
            .get("content-type")
            .and_then(|t| t.to_str().ok())
            .is_none_or(|t| t.to_ascii_lowercase().contains("html"));
        match status {
            200..=299 if html => inner.step(StepNote::ok(Step::Page).http(status)),
            200..=299 => page_failed(inner, Why::NotAPage, status),
            300..=399 => page_failed(inner, Why::Redirected, status),
            404 | 410 => page_failed(inner, Why::PageNotFound, status),
            _ => page_failed(inner, Why::HttpError, status),
        }
    } else if v.is_worker(path) {
        if reply.status.is_success() {
            inner.step(StepNote::ok(Step::Scripts).http(status));
        } else {
            inner.step(StepNote::failed(Step::Scripts, Why::DecoderNotFound).http(status));
            if !inner.known {
                inner.give_up(
                    ErrorKind::PageFailed,
                    format!("the iLO's decoder script was not found (HTTP {status})"),
                );
            }
        }
    }

    let mut out = Response::new(Full::default());
    *out.status_mut() = reply.status;
    let h = out.headers_mut();
    let clean = |val: &HeaderValue| {
        !val.as_bytes()
            .windows(keys.real.len().max(1))
            .any(|w| w == keys.real.as_bytes())
    };
    for name in PASS_DOWN {
        if let Some(val) = reply.headers.get(*name).filter(|v| clean(v)) {
            h.insert(HeaderName::from_static(name), val.clone());
        }
    }
    if let Some(loc) = reply.headers.get("location").filter(|v| clean(v)) {
        match local_location(loc.to_str().unwrap_or(""), &inner.up.authority) {
            Some(l) => {
                h.insert("location", HeaderValue::from_str(&l)?);
            }
            None if reply.status.is_redirection() => {
                return Ok(plain(
                    StatusCode::BAD_GATEWAY,
                    "the server tried to send this tab to another address",
                ))
            }
            None => {}
        }
    }
    for csp in reply.headers.get_all("content-security-policy") {
        let kept = without_frame_ancestors(csp.to_str().unwrap_or(""));
        if !kept.is_empty() {
            h.append("content-security-policy", HeaderValue::from_str(&kept)?);
        }
    }
    // A second policy: the browser enforces both.
    h.append(
        "content-security-policy",
        HeaderValue::from_str(&format!(
            "frame-ancestors {}; connect-src 'self' ws://{}; form-action 'self'; base-uri 'self'; object-src 'none'",
            inner.parents.join(" "),
            inner.host
        ))?,
    );
    h.insert("cache-control", HeaderValue::from_static("no-store"));
    h.insert("referrer-policy", HeaderValue::from_static("same-origin"));

    let mut body = swap(&reply.body, &keys.real, &keys.stand_in).map_or(reply.body, Bytes::from);
    if path == v.page() && reply.status.is_success() {
        if inner.page_loads.fetch_add(1, Ordering::Relaxed) > 0 {
            (inner.events)(WebEvent::Note(Note::PageLoaded));
        }
        body = with_shim(&body);
    } else if v.is_worker(path) && reply.status.is_success() {
        body = [WORKER.as_bytes(), b"\n", &body].concat().into();
    }
    if parts.method != Method::HEAD {
        *out.body_mut() = Full::new(body);
    }
    Ok(out)
}

/// Where a Location header leads through the proxy; None = another host.
fn local_location(loc: &str, authority: &str) -> Option<String> {
    let lower = loc.to_ascii_lowercase();
    if lower.starts_with("https://") || lower.starts_with("http://") {
        let rest = &loc[loc.find("://")? + 3..];
        let (host, path) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => (rest, "/"),
        };
        let bare = |h: &str| h.to_ascii_lowercase().trim_end_matches(":443").to_string();
        return (bare(host) == bare(authority)).then(|| path.to_string());
    }
    // A path or a relative one; not "//host", "\\host" or another scheme.
    let first = loc.split(['/', '?', '#']).next().unwrap_or("");
    (!loc.is_empty() && !loc.starts_with("//") && !loc.contains('\\') && !first.contains(':'))
        .then(|| loc.to_string())
}

fn without_frame_ancestors(csp: &str) -> String {
    csp.split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty() && !d.to_ascii_lowercase().starts_with("frame-ancestors"))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The page with Charon's script ahead of every other one.
fn with_shim(html: &[u8]) -> Bytes {
    let tag = format!("<script src=\"{SHIM_PATH}\"></script>");
    let lower = html.to_ascii_lowercase();
    let at = (0..lower.len())
        .find(|&i| {
            lower[i..].starts_with(b"<head")
                && matches!(lower.get(i + 5), Some(b'>' | b' ' | b'\r' | b'\n' | b'\t'))
        })
        .and_then(|i| Some(i + lower[i..].iter().position(|c| *c == b'>')? + 1))
        .unwrap_or(0);
    [&html[..at], tag.as_bytes(), &html[at..]].concat().into()
}

// ------------------------------------------------------------------ sockets

async fn upgrade(
    inner: Arc<Inner>,
    mut req: Request<Incoming>,
    path: &str,
) -> std::result::Result<Reply, (StatusCode, &'static str)> {
    let kind = inner.vendor.socket(path);
    let header = |n: &str| {
        req.headers()
            .get(n)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
    };
    if header("origin") != format!("http://{}", inner.host) {
        return Err((StatusCode::FORBIDDEN, "not allowed"));
    }
    let Some(kind) = kind else {
        if !inner.known {
            inner.step(StepNote::failed(Step::Socket, Why::OtherSocket));
        }
        return Err((StatusCode::NOT_FOUND, "no such socket"));
    };
    if kind == SocketKind::Media && !inner.input_ok() {
        return Err((StatusCode::FORBIDDEN, "view only"));
    }
    if !header("upgrade").eq_ignore_ascii_case("websocket")
        || header("sec-websocket-version") != "13"
        || header("sec-websocket-key").is_empty()
    {
        return Err((StatusCode::BAD_REQUEST, "not a WebSocket request"));
    }
    let accept = derive_accept_key(header("sec-websocket-key").as_bytes());
    let permit = inner
        .sockets
        .clone()
        .try_acquire_owned()
        .map_err(|_| (StatusCode::TOO_MANY_REQUESTS, "too many sockets"))?;
    // The server first, so the page sees a failure as a failed socket.
    let up = match inner
        .up
        .socket(path, &inner.vendor.cookie(&inner.keys.real))
        .await
    {
        Ok(up) => {
            if kind == SocketKind::Console {
                inner.step(StepNote::ok(Step::Socket).http(101));
            }
            up
        }
        Err(e) => {
            tracing::info!("console socket failed: {e:#}");
            if kind == SocketKind::Console {
                use tokio_tungstenite::tungstenite::Error;
                let status = e.chain().find_map(|c| match c.downcast_ref::<Error>() {
                    Some(Error::Http(r)) => Some(r.status().as_u16()),
                    _ => None,
                });
                let why = match status {
                    Some(_) => Why::SocketRefused,
                    None => Why::NoConnection,
                };
                inner.step(StepNote::failed(Step::Socket, why).http(status.unwrap_or(0)));
                refused(&inner, ConsoleError::other(format!("{e:#}")));
            }
            return Err((StatusCode::BAD_GATEWAY, "Charon could not reach the server"));
        }
    };
    let on = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let _permit = permit;
        let Ok(io) = on.await else { return };
        let page =
            WebSocketStream::from_raw_socket(TokioIo::new(io), Role::Server, Some(ws_config()))
                .await;
        let stop = inner.stop.subscribe();
        tokio::select! {
            r = relay(&inner, kind, page, up) => if let Err(e) = r {
                tracing::debug!("console socket ended: {e:#}");
            },
            _ = stopped(stop) => {}
        }
    });
    let mut r = Response::new(Full::default());
    *r.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let h = r.headers_mut();
    h.insert("connection", HeaderValue::from_static("Upgrade"));
    h.insert("upgrade", HeaderValue::from_static("websocket"));
    h.insert(
        "sec-websocket-accept",
        HeaderValue::from_str(&accept).map_err(|_| (StatusCode::BAD_REQUEST, "bad key"))?,
    );
    Ok(r)
}

/// Was a key-up slow to come through the page, or lost in it? `up` = the browser's own
/// word, which doesn't pass through the page's code.
fn key_up_note(
    up: Option<Instant>,
    last_report: Instant,
    now: Instant,
    old: Report,
    new: Report,
) -> Option<Note> {
    // The word and the report of the same key-up may swap places by a few ms.
    let up = up.filter(|u| *u > last_report + Duration::from_millis(20))?;
    let late = now.duration_since(up);
    if new == [0; 8] && old != new && late >= NOTE_LATE {
        return Some(Note::LateKeyUp(late.as_millis() as u64));
    }
    let mut keys = old[2..].iter().filter(|k| **k > 3).peekable();
    let kept = keys.peek().is_some() && keys.all(|k| new[2..].contains(k));
    (kept && late >= NOTE_LOST).then_some(Note::LostKeyUp)
}

/// Clears the tab's input socket and reports its end, however the relay ends.
struct InputOpen {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for InputOpen {
    fn drop(&mut self) {
        let mut input = self.inner.input.lock().unwrap();
        if input.as_ref().is_some_and(|i| i.0 == self.id) {
            *input = None;
            drop(input);
            *self.inner.seen.lock().unwrap() = Instant::now();
            // Not when Charon itself is ending.
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn(tell_closed(self.inner.clone()));
            }
        }
    }
}

async fn tell_closed(inner: Arc<Inner>) {
    if *inner.stop.borrow() {
        return;
    }
    let Some(why) = keep::why(
        &inner,
        || inner.notice.lock().unwrap().clone(),
        |k| k == ErrorKind::EndedUnclear,
    )
    .await
    else {
        return;
    };
    // The page may have connected again while the server was asked.
    if inner.input.lock().unwrap().is_none() && !*inner.stop.borrow() {
        (inner.events)(WebEvent::Closed(why));
    }
}

/// The server refused the console socket: tell the tab, after a look whether the sign-in
/// is what failed.
fn refused(inner: &Arc<Inner>, e: ConsoleError) {
    let open = |k| matches!(k, ErrorKind::Other | ErrorKind::TooManySessions);
    if !open(e.kind) {
        (inner.events)(WebEvent::Refused(e));
        return;
    }
    let inner = inner.clone();
    tokio::spawn(async move {
        if let Some(Some(e)) = keep::why(&inner, || Some(e.clone()), open).await {
            if !*inner.stop.borrow() {
                (inner.events)(WebEvent::Refused(e));
            }
        }
    });
}

async fn relay<P, U>(
    inner: &Arc<Inner>,
    kind: SocketKind,
    page: WebSocketStream<P>,
    up: WebSocketStream<U>,
) -> Result<()>
where
    P: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    U: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (mut page_tx, mut page_rx) = page.split();
    let (mut up_tx, mut up_rx) = up.split();
    let v = &inner.vendor;

    // The page speaks first; nothing goes on before its key is swapped.
    let first = tokio::time::timeout(STEP_TIMEOUT, async {
        loop {
            match page_rx.next().await {
                Some(Ok(Message::Binary(b))) => return Ok(b),
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                _ => bail!("the page closed before its first message"),
            }
        }
    })
    .await
    .map_err(|_| {
        if kind == SocketKind::Console {
            inner.step(StepNote::failed(Step::FirstMessage, Why::NoMessage));
        }
        anyhow!("the page sent no first message")
    })??;
    let other_format = |from, len| {
        inner.step(StepNote::failed(Step::FirstMessage, Why::OtherFormat).message(from, len));
    };
    // Unknown console: not one byte goes out unless every byte is where it should be.
    if !inner.known && !v.sure_of_hello(&first, &inner.keys) {
        other_format(steps::From::Page, first.len());
        inner.give_up(
            ErrorKind::OtherFormat,
            "the console's first message has another format than Charon knows; nothing was sent",
        );
        bail!("the first message has another format");
    }
    let mut hello = Zeroizing::new(first.to_vec());
    // Used up only by an input socket: the page opens the others first or last.
    let wanted = inner.known && inner.take_over.load(Ordering::SeqCst);
    let channel = v
        .page_hello(kind, &mut hello, &inner.keys, wanted)
        .inspect_err(|_| other_format(steps::From::Page, first.len()))?;
    if channel == Channel::Input {
        inner.take_over.store(false, Ordering::SeqCst);
        *inner.notice.lock().unwrap() = None;
        // What the user allowed was for the connection before.
        inner.allowed.store(false, Ordering::SeqCst);
    }
    let mut held: Vec<usize> = Vec::new();
    up_tx.send(Message::binary(hello.to_vec())).await?;

    let (inject_tx, mut inject_rx) = mpsc::channel::<Inject>(64);
    let started = Instant::now();
    let ms = |d: Duration| d.as_millis() as u64;
    let note = |n: Note| (inner.events)(WebEvent::Note(n));
    // When the first key went out that nothing has come back for, in ms since `started`
    // plus 1; 0 = none.
    let asked = AtomicU64::new(0);
    let ask = || {
        let now = ms(started.elapsed()) + 1;
        let _ = asked.compare_exchange(0, now, Ordering::Relaxed, Ordering::Relaxed);
    };
    let answered = || {
        let waited = match asked.swap(0, Ordering::Relaxed) {
            0 => return,
            since => (ms(started.elapsed()) + 1).saturating_sub(since),
        };
        if waited >= ms(NOTE_QUIET) {
            note(Note::Quiet(waited));
        }
    };
    let stalled = |since: Instant| {
        if since.elapsed() >= NOTE_STALL {
            note(Note::Stall(ms(since.elapsed())));
        }
    };
    let opened = AtomicBool::new(false);
    // When the server last sent something, in ms since `started`.
    let heard = AtomicU64::new(0);
    let to_up =
        async {
            let mut signals = inner.signal.subscribe();
            let mut blurs = signals.borrow_and_update().blurs;
            let options = *inner.key_options.lock().unwrap();
            let mut keyboard = Keyboard::new(options.steady, options.hold, started);
            let mut last_report = started;
            let r = async { loop {
            // Keys that are due go before anything else, and a down with its up in one
            // write when there is no hold.
            keyboard.server_alive(started + Duration::from_millis(heard.load(Ordering::Relaxed)));
            let mut done = Vec::new();
            let (mut wrote, mut pressed) = (false, false);
            while let Some(out) = keyboard.poll(Instant::now()) {
                up_tx
                    .feed(Message::binary(v.key_message(out.report)))
                    .await?;
                wrote = true;
                pressed |= out.report != [0; 8];
                done.extend(out.done);
            }
            if wrote {
                let since = Instant::now();
                up_tx.flush().await?;
                stalled(since);
                if pressed {
                    ask();
                }
                for d in done {
                    let _ = d.send(());
                }
            }
            let due = keyboard.due(Instant::now());
            // One sender, so an injected message never lands inside one of the page's.
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(due.unwrap_or(started)), if due.is_some() => {}
                Ok(()) = signals.changed() => {
                    let s = *signals.borrow_and_update();
                    match s.down {
                        Some(at) => keyboard.beat(s.seq, at),
                        None => keyboard.key_up(s.seq),
                    }
                    if std::mem::replace(&mut blurs, s.blurs) != s.blurs {
                        keyboard.blur();
                    }
                }
                Some(i) = inject_rx.recv() => match i {
                    // Not even "all keys up".
                    Inject::Raw(_) | Inject::Tap(..) | Inject::Clear if !inner.input_ok() => {}
                    Inject::Raw(m) => up_tx.send(Message::binary(m)).await?,
                    Inject::Tap(t, done) => keyboard.tap(t, Some(done)),
                    Inject::Typing(on) => keyboard.typing = on,
                    Inject::Clear => keyboard.clear(),
                    Inject::Options(o) => {
                        if keyboard.steady != o.steady {
                            keyboard.clear();
                        }
                        (keyboard.steady, keyboard.hold) = (o.steady, o.hold);
                    }
                },
                m = page_rx.next() => match m {
                    Some(Ok(m @ (Message::Binary(_) | Message::Text(_))))
                        if !inner.input_ok()
                            && !(channel == Channel::Input
                                && m.is_binary()
                                && v.for_picture(&m.clone().into_data())) =>
                    {
                        if !held.contains(&m.len()) && held.len() < 20 {
                            held.push(m.len());
                            note(Note::Held(m.len() as u64));
                        }
                    }
                    Some(Ok(Message::Binary(b))) => {
                        let report = v.key_report(&b).filter(|_| channel == Channel::Input);
                        if let Some(r) = report {
                            let now = Instant::now();
                            let up = signals.borrow().up;
                            let slow = key_up_note(up, last_report, now, keyboard.page(), r);
                            slow.into_iter().for_each(&note);
                            last_report = now;
                            keyboard.page_report(r, Instant::now());
                        } else {
                            keyboard.page_alive(Instant::now());
                        }
                        if report.is_none() || !(keyboard.steady || keyboard.typing) {
                            let since = Instant::now();
                            up_tx.send(Message::Binary(b)).await?;
                            stalled(since);
                            if report.is_some() {
                                ask();
                            }
                        }
                    }
                    Some(Ok(Message::Text(t))) => up_tx.send(Message::Text(t)).await?,
                    Some(Ok(Message::Close(_))) | None => return Ok(()),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => return Err(e.into()),
                },
            }
        } }
        .await;
            // The page went away (closed, reloaded, connecting again) and says nothing about
            // the keys it had down, so they are let go here. Keys that wait are dropped.
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                if opened.load(Ordering::Relaxed) && inner.input_ok() {
                    up_tx.send(Message::binary(v.key_message([0; 8]))).await?;
                    if keyboard.anything_down() {
                        note(Note::Released);
                    }
                }
                up_tx.close().await
            })
            .await;
            r
        };
    let to_page = async {
        let mut open: Option<InputOpen> = None;
        let mut greeted = false;
        let mut inject_tx = Some(inject_tx);
        while let Some(m) = up_rx.next().await {
            heard.store(ms(started.elapsed()), Ordering::Relaxed);
            answered();
            let b = match m? {
                Message::Binary(b) => b,
                Message::Text(t) => {
                    let t = match swap(t.as_bytes(), &inner.keys.real, &inner.keys.stand_in) {
                        Some(x) => String::from_utf8(x)?.into(),
                        None => t,
                    };
                    page_tx.send(Message::Text(t)).await?;
                    continue;
                }
                Message::Close(_) => break,
                _ => continue,
            };
            match channel {
                Channel::Input if !greeted && !inner.known && !v.sure_of_answer(&b) => {
                    other_format(steps::From::Server, b.len());
                    inner.give_up(
                        ErrorKind::OtherFormat,
                        "the iLO's first answer has another format than Charon knows",
                    );
                    return Ok(());
                }
                Channel::Input if !greeted => match v.server_hello(&b) {
                    Hello::Open => {
                        inner.step(StepNote::ok(Step::FirstMessage));
                        let id = inner.next_id.fetch_add(1, Ordering::SeqCst);
                        if let Some(tx) = inject_tx.take() {
                            // A key may still be down from a connection that broke.
                            let _ = tx.try_send(Inject::Clear);
                            opened.store(true, Ordering::Relaxed);
                            *inner.input.lock().unwrap() = Some((id, tx));
                        }
                        open = Some(InputOpen {
                            inner: inner.clone(),
                            id,
                        });
                        (inner.events)(WebEvent::Connected);
                    }
                    Hello::Refused(e) => {
                        inner.step(StepNote::failed(Step::FirstMessage, Why::Told(e.kind)));
                        refused(inner, e);
                    }
                },
                Channel::Notices if greeted => {
                    if let Some(e) = v.notice(&b) {
                        *inner.notice.lock().unwrap() = Some(e);
                    }
                }
                _ => {}
            }
            greeted = true;
            let b = swap(&b, &inner.keys.real, &inner.keys.stand_in).map_or(b, Bytes::from);
            page_tx.send(Message::Binary(b)).await?;
        }
        answered();
        let _ = page_tx.close().await;
        drop(open);
        anyhow::Ok(())
    };
    // Whichever side ends first ends the socket.
    tokio::select! {
        r = to_up => r,
        r = to_page => r,
    }
}

#[cfg(test)]
mod tests;

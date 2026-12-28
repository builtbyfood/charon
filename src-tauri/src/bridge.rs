//! Local WebSocket ⇄ TCP bridge for the in-tab RDP and VNC clients (Round 4, R4-1).
//!
//! The desktop clients run in the webview (IronRDP's wasm client, noVNC) and can only
//! open WebSockets, so each RDP/VNC tab gets a route on one listener bound to
//! 127.0.0.1: `ws://127.0.0.1:<port>/<rdp|vnc>/<token>`.
//!
//! - **Who may connect:** the token is random, single use (taken at the handshake) and
//!   compared in constant time; the path kind must match the route; the `Origin` header
//!   must be one of the app's own origins. A page elsewhere on the machine can't guess
//!   the token, and a browser tab can't present our origin.
//! - **Where it goes:** the route's `Dial`, fixed when the route is made (direct TCP, or
//!   a channel through an SSH jump host). What the client asks for (RDCleanPath's
//!   `destination`) is ignored, so the webview can't point the bridge anywhere else.
//! - **VNC** is a plain byte relay (websockify semantics: binary messages both ways).
//! - **RDP** speaks RDCleanPath, because a browser client can't do TLS on a raw socket:
//!   the bridge takes the client's X.224 connection request, sends it to the server,
//!   reads the reply, does the TLS handshake with the server, checks the certificate
//!   (`CertCheck`, the TOFU prompt), hands the X.224 reply and the certificate chain back
//!   (the client needs the server's public key for CredSSP), then relays plaintext ⇄ TLS.
//!
//! The iLO console tabs don't use this listener: each has its own (`bridge/web.rs`).
//!
//! No Tauri types here (unit tests construct this module).

use anyhow::{anyhow, bail, Context, Result};
use async_trait::async_trait;
use futures::{SinkExt, StreamExt};
use ironrdp_rdcleanpath::{DetectionResult, RDCleanPath, RDCleanPathPdu};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

/// A byte stream to the desktop server (TCP, or an SSH channel).
pub trait Upstream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Upstream for T {}
pub type BoxStream = Box<dyn Upstream>;

/// Opens the connection to the desktop server. Returns the stream and the address to
/// report (RDCleanPath's `server_addr`).
#[async_trait]
pub trait Dial: Send + Sync {
    async fn dial(&self) -> Result<(BoxStream, String)>;
}

/// Direct TCP.
#[derive(Default)]
pub struct TcpDial {
    pub host: String,
    pub port: u16,
    /// Connect from this local address (a machine with several networks); None = the
    /// system chooses.
    pub source: Option<std::net::IpAddr>,
}

impl TcpDial {
    async fn connect(&self) -> std::io::Result<TcpStream> {
        let Some(source) = self.source else {
            return TcpStream::connect((self.host.as_str(), self.port)).await;
        };
        let mut last = None;
        for addr in tokio::net::lookup_host((self.host.as_str(), self.port)).await? {
            if addr.is_ipv4() != source.is_ipv4() {
                continue;
            }
            let sock = if addr.is_ipv4() {
                tokio::net::TcpSocket::new_v4()?
            } else {
                tokio::net::TcpSocket::new_v6()?
            };
            sock.bind((source, 0).into())?;
            match sock.connect(addr).await {
                Ok(s) => return Ok(s),
                Err(e) => last = Some(e),
            }
        }
        Err(last.unwrap_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                format!("no address of the host can be reached from {source}"),
            )
        }))
    }
}

#[async_trait]
impl Dial for TcpDial {
    async fn dial(&self) -> Result<(BoxStream, String)> {
        let s = tokio::time::timeout(STEP_TIMEOUT, self.connect())
            .await
            .map_err(|_| anyhow!("{}:{} did not answer", self.host, self.port))?
            .with_context(|| format!("connect {}:{}", self.host, self.port))?;
        s.set_nodelay(true).ok();
        let addr = s
            .peer_addr()
            .map(|a| a.to_string())
            .unwrap_or_else(|_| format!("{}:{}", self.host, self.port));
        Ok((Box::new(s), addr))
    }
}

/// The RDP server's certificate decision. `chain[0]` is the leaf (DER). Err = refuse.
#[async_trait]
pub trait CertCheck: Send + Sync {
    async fn check(&self, chain: &[Vec<u8>]) -> Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Rdp,
    Vnc,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Rdp => "rdp",
            Kind::Vnc => "vnc",
        }
    }
}

/// What happened on a route, for the tab's status line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The upstream is connected (RDP: after TLS and the certificate check).
    Connected { addr: String },
    /// The relay ended; `error` when it ended badly.
    Closed { error: Option<String> },
    /// RDP drive redirection: shared (`ok`) or why not.
    Drives { ok: bool, message: String },
}

pub type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

pub struct Route {
    pub kind: Kind,
    pub dial: Arc<dyn Dial>,
    /// RDP, and VeNCrypt's TLS on VNC. None = accept any certificate (tests).
    pub cert: Option<Arc<dyn CertCheck>>,
    /// VNC only: Some = the bridge does the RFB security handshake with these
    /// credentials and the browser client sees "None" (`bridge/vnc.rs`); None = relay.
    pub vnc: Option<vnc::VncAuth>,
    /// RDP only: folders to share as drives (`bridge/rdpdr.rs`). None = no drives.
    pub drives: Option<Arc<dyn rdpdr::MakeChannel>>,
    pub events: EventSink,
}

/// Connect, X.224, TLS and the first client message each get this long.
const STEP_TIMEOUT: Duration = Duration::from_secs(20);
/// Largest RDCleanPath request or X.224 PDU accepted (both are a few hundred bytes).
const MAX_HANDSHAKE: usize = 64 * 1024;
/// How long the user has to answer the certificate prompt.
const CERT_TIMEOUT: Duration = Duration::from_secs(120);

pub struct Bridge {
    port: u16,
    routes: Arc<Mutex<HashMap<String, Route>>>,
}

impl Bridge {
    /// Bind 127.0.0.1 on a free port and serve. `origins`: the `Origin` values accepted.
    pub async fn start(origins: Vec<String>) -> Result<Arc<Self>> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .context("bind the desktop bridge")?;
        let port = listener.local_addr()?.port();
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let origins = Arc::new(origins);
        let r = routes.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else {
                    continue;
                };
                sock.set_nodelay(true).ok();
                let (routes, origins) = (r.clone(), origins.clone());
                tokio::spawn(async move {
                    if let Err(e) = serve(sock, routes, origins).await {
                        tracing::debug!("bridge connection refused: {e:#}");
                    }
                });
            }
        });
        Ok(Arc::new(Self { port, routes }))
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Register a route; returns its token (use `url`).
    pub fn add(&self, route: Route) -> String {
        let token = new_token();
        self.routes.lock().unwrap().insert(token.clone(), route);
        token
    }

    /// Drop a route that was never used (tab closed before it connected).
    pub fn remove(&self, token: &str) {
        self.routes.lock().unwrap().remove(token);
    }

    pub fn url(&self, kind: Kind, token: &str) -> String {
        format!("ws://127.0.0.1:{}/{}/{}", self.port, kind.as_str(), token)
    }
}

fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// `/<kind>/<token>` → (kind, token).
fn parse_path(path: &str) -> Option<(Kind, &str)> {
    let rest = path.strip_prefix('/')?;
    let (kind, token) = rest.split_once('/')?;
    let kind = match kind {
        "rdp" => Kind::Rdp,
        "vnc" => Kind::Vnc,
        _ => return None,
    };
    let token = token.split(['?', '#']).next()?;
    (!token.is_empty() && !token.contains('/')).then_some((kind, token))
}

/// Take the route the request names, if the request may have it.
fn claim(
    routes: &Mutex<HashMap<String, Route>>,
    origins: &[String],
    req: &Request,
) -> std::result::Result<Route, (StatusCode, &'static str)> {
    let origin = req
        .headers()
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !origins.iter().any(|o| o == origin) {
        return Err((StatusCode::FORBIDDEN, "origin not allowed"));
    }
    let (kind, token) =
        parse_path(req.uri().path()).ok_or((StatusCode::NOT_FOUND, "no such route"))?;
    let mut map = routes.lock().unwrap();
    // Constant-time compare against every live token (there are only a few).
    let key = map
        .keys()
        .find(|k| crate::mcp::token_matches(token, k))
        .cloned()
        .ok_or((StatusCode::NOT_FOUND, "no such route"))?;
    if map[&key].kind != kind {
        return Err((StatusCode::NOT_FOUND, "no such route"));
    }
    Ok(map.remove(&key).expect("key just found"))
}

// The handshake callback's error type is tungstenite's, not ours to shrink.
#[allow(clippy::result_large_err)]
async fn serve(
    sock: TcpStream,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    origins: Arc<Vec<String>>,
) -> Result<()> {
    let mut claimed: Option<Route> = None;
    let cb = |req: &Request, resp: Response| -> std::result::Result<Response, ErrorResponse> {
        match claim(&routes, &origins, req) {
            Ok(r) => {
                claimed = Some(r);
                Ok(resp)
            }
            Err((status, why)) => {
                let mut e = ErrorResponse::new(Some(why.to_string()));
                *e.status_mut() = status;
                Err(e)
            }
        }
    };
    let ws = tokio::time::timeout(STEP_TIMEOUT, tokio_tungstenite::accept_hdr_async(sock, cb))
        .await
        .map_err(|_| anyhow!("websocket handshake timed out"))??;
    let route = claimed.ok_or_else(|| anyhow!("no route"))?;
    let events = route.events.clone();
    let r = match route.kind {
        Kind::Vnc => vnc(ws, &route).await,
        Kind::Rdp => rdp(ws, &route).await,
    };
    events(Event::Closed {
        error: r.as_ref().err().map(|e| format!("{e:#}")),
    });
    r
}

async fn vnc(ws: WebSocketStream<TcpStream>, route: &Route) -> Result<()> {
    let Some(auth) = &route.vnc else {
        // Plain relay: the browser client does the RFB handshake itself.
        let (up, addr) = route.dial.dial().await?;
        (route.events)(Event::Connected { addr });
        return pump(ws, up, Vec::new()).await;
    };
    // The bridge logs in (see bridge/vnc.rs), the client is told "security None".
    let mut client = vnc::WsReader {
        ws,
        buf: Vec::new(),
    };
    let (up, addr) = match route.dial.dial().await {
        Ok(x) => x,
        Err(e) => {
            vnc::client_refuse(&mut client, &format!("{e:#}")).await;
            return Err(e);
        }
    };
    let up = match tokio::time::timeout(
        STEP_TIMEOUT + CERT_TIMEOUT,
        vnc::server_handshake(up, auth, route.cert.as_ref()),
    )
    .await
    {
        Ok(Ok(up)) => up,
        r => {
            let e = match r {
                Ok(Err(e)) => e,
                _ => anyhow!("the VNC server's handshake timed out"),
            };
            vnc::client_refuse(&mut client, &format!("{e:#}")).await;
            return Err(e);
        }
    };
    vnc::client_handshake(&mut client).await?;
    (route.events)(Event::Connected { addr });
    let vnc::WsReader { ws, buf } = client;
    pump(ws, up, buf).await
}

/// Relay until either side ends: binary messages ⇄ bytes. `first` = client bytes
/// already read (sent upstream before anything else).
async fn pump<S: AsyncRead + AsyncWrite + Unpin + Send>(
    ws: WebSocketStream<TcpStream>,
    up: S,
    first: Vec<u8>,
) -> Result<()> {
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (mut up_rx, mut up_tx) = tokio::io::split(up);
    let to_up = async {
        if !first.is_empty() {
            up_tx.write_all(&first).await?;
        }
        while let Some(msg) = ws_rx.next().await {
            match msg? {
                Message::Binary(b) => up_tx.write_all(&b).await?,
                Message::Close(_) => break,
                // Text isn't part of either protocol; pings are answered by tungstenite.
                _ => {}
            }
        }
        let _ = up_tx.shutdown().await;
        anyhow::Ok(())
    };
    let to_ws = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = up_rx.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            ws_tx.send(Message::binary(buf[..n].to_vec())).await?;
        }
        let _ = ws_tx.close().await;
        anyhow::Ok(())
    };
    // Whichever side finishes first ends the session.
    tokio::select! {
        r = to_up => r,
        r = to_ws => r,
    }
}

// ── RDP: the RDCleanPath proxy ──────────────────────────────────────────────

/// Implementation-specific RDCleanPath codes (0x4000..=0x7FFF, ours).
const ERR_CERT_REFUSED: u16 = 0x4001;
const ERR_UNSUPPORTED: u16 = 0x4002;

async fn rdp(mut ws: WebSocketStream<TcpStream>, route: &Route) -> Result<()> {
    let req = tokio::time::timeout(STEP_TIMEOUT, read_cleanpath(&mut ws))
        .await
        .map_err(|_| anyhow!("the RDP client sent no RDCleanPath request"))??;
    let (x224_req, pcb) = match req.into_enum() {
        Ok(RDCleanPath::Request {
            x224_connection_request,
            preconnection_blob,
            ..
        }) => (
            x224_connection_request.as_bytes().to_vec(),
            preconnection_blob,
        ),
        _ => bail!("expected an RDCleanPath request"),
    };
    if pcb.is_some() {
        // Hyper-V console connections (pre-connection blobs) are out of scope.
        send_err(&mut ws, ERR_UNSUPPORTED, None, None).await;
        bail!("pre-connection blobs (Hyper-V consoles) are not supported");
    }

    let (mut up, addr) = match route.dial.dial().await {
        Ok(x) => x,
        Err(e) => {
            send_err(
                &mut ws,
                ironrdp_rdcleanpath::TARGET_UNREACHABLE_ERROR_CODE,
                None,
                None,
            )
            .await;
            return Err(e);
        }
    };
    let x224_resp = tokio::time::timeout(STEP_TIMEOUT, async {
        up.write_all(&x224_req).await?;
        read_tpkt(&mut up).await
    })
    .await
    .map_err(|_| anyhow!("the RDP server did not answer the connection request"))??;
    if negotiation_failed(&x224_resp) {
        if let Ok(pdu) = RDCleanPathPdu::new_negotiation_error(x224_resp) {
            send_pdu(&mut ws, &pdu).await;
        }
        bail!("the RDP server refused the security negotiation");
    }

    let tls = match tokio::time::timeout(STEP_TIMEOUT, tls_connect(up)).await {
        Ok(Ok(t)) => t,
        r => {
            send_err(
                &mut ws,
                ironrdp_rdcleanpath::TLS_HANDSHAKE_FAILED_ERROR_CODE,
                None,
                None,
            )
            .await;
            return Err(match r {
                Ok(Err(e)) => e,
                _ => anyhow!("TLS handshake with the RDP server timed out"),
            });
        }
    };
    let chain: Vec<Vec<u8>> = tls
        .get_ref()
        .1
        .peer_certificates()
        .unwrap_or_default()
        .iter()
        .map(|c| c.as_ref().to_vec())
        .collect();
    if chain.is_empty() {
        send_err(&mut ws, ERR_CERT_REFUSED, Some(403), None).await;
        bail!("the RDP server presented no certificate");
    }
    if let Some(check) = &route.cert {
        let verdict = tokio::time::timeout(CERT_TIMEOUT, check.check(&chain))
            .await
            .unwrap_or_else(|_| Err(anyhow!("no answer to the certificate prompt")));
        if let Err(e) = verdict {
            send_err(&mut ws, ERR_CERT_REFUSED, Some(403), None).await;
            return Err(e);
        }
    }
    let resp = RDCleanPathPdu::new_response(addr.clone(), x224_resp, chain)
        .map_err(|e| anyhow!("encode RDCleanPath response: {e}"))?;
    ws.send(Message::binary(
        resp.to_der()
            .map_err(|e| anyhow!("encode RDCleanPath response: {e}"))?,
    ))
    .await?;
    (route.events)(Event::Connected { addr });
    match &route.drives {
        Some(make) => pump_drives(ws, tls, make.clone(), route.events.clone()).await,
        None => pump(ws, tls, Vec::new()).await,
    }
}

/// The RDP relay with drive redirection: every byte goes through the injector
/// (`rdpdr::Injector`), which adds the rdpdr channel and serves it with a
/// `DriveWorker`. Writes to the server come from one task, whole PDUs at a time.
async fn pump_drives<S: AsyncRead + AsyncWrite + Unpin + Send>(
    ws: WebSocketStream<TcpStream>,
    up: S,
    make: Arc<dyn rdpdr::MakeChannel>,
    events: EventSink,
) -> Result<()> {
    use ironrdp_pdu::gcc::ChannelOptions;
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (mut up_rx, mut up_tx) = tokio::io::split(up);
    // No COMPRESS_RDP: the bridge has no bulk decompressor, so the server must not
    // compress this channel.
    let mut inj = rdpdr::Injector::new(ChannelOptions::INITIALIZED | ChannelOptions::ENCRYPT_RDP);
    let (wtx, mut wrx) = tokio::sync::mpsc::unbounded_channel::<Result<Vec<u8>, String>>();
    let mut worker: Option<rdpdr::DriveWorker> = None;
    let mut worker_dead = false;
    let mut announced = false;
    let mut buf = vec![0u8; 64 * 1024];
    let result: Result<()> = loop {
        tokio::select! {
            msg = ws_rx.next() => match msg {
                Some(Ok(Message::Binary(b))) => {
                    for o in inj.from_client(&b) {
                        if let rdpdr::Out::Server(x) = o {
                            up_tx.write_all(&x).await?;
                        }
                    }
                }
                Some(Ok(Message::Close(_))) | None => break Ok(()),
                Some(Ok(_)) => {}
                Some(Err(e)) => break Err(e.into()),
            },
            n = up_rx.read(&mut buf) => {
                let n = n?;
                if n == 0 {
                    break Ok(());
                }
                for o in inj.from_server(&buf[..n])? {
                    match o {
                        rdpdr::Out::Client(x) => ws_tx.send(Message::binary(x)).await?,
                        rdpdr::Out::Channel(d) => {
                            if worker.is_none() && !worker_dead {
                                if let Some((ch, user)) = inj.ready() {
                                    worker = Some(rdpdr::DriveWorker::spawn(make.clone(), ch, user, wtx.clone()));
                                }
                            }
                            if let Some(w) = &worker {
                                if !w.feed(d) {
                                    worker = None;
                                    worker_dead = true;
                                }
                            }
                        }
                        rdpdr::Out::Server(x) => up_tx.write_all(&x).await?,
                    }
                }
                if !announced {
                    if let Some(why) = inj.off_reason() {
                        announced = true;
                        events(Event::Drives { ok: false, message: why.to_string() });
                    } else if inj.ready().is_some() {
                        announced = true;
                        events(Event::Drives { ok: true, message: make.describe() });
                    }
                }
            }
            Some(r) = wrx.recv() => match r {
                Ok(bytes) => up_tx.write_all(&bytes).await?,
                Err(e) => {
                    // The drive channel failed; the desktop goes on without it.
                    tracing::info!("rdp drives: {e}");
                    events(Event::Drives { ok: false, message: e });
                    worker = None;
                    worker_dead = true;
                }
            },
        }
    };
    let _ = up_tx.shutdown().await;
    let _ = ws_tx.close().await;
    result
}

/// The first client message(s) up to one whole RDCleanPath PDU.
async fn read_cleanpath(ws: &mut WebSocketStream<TcpStream>) -> Result<RDCleanPathPdu> {
    let mut buf = Vec::new();
    loop {
        match ws.next().await {
            Some(Ok(Message::Binary(b))) => buf.extend_from_slice(&b),
            Some(Ok(Message::Close(_))) | None => bail!("the RDP client closed"),
            Some(Ok(_)) => continue,
            Some(Err(e)) => return Err(e.into()),
        }
        if buf.len() > MAX_HANDSHAKE {
            bail!("RDCleanPath request too large");
        }
        match RDCleanPathPdu::detect(&buf) {
            DetectionResult::Detected { total_length, .. } if buf.len() >= total_length => {
                return RDCleanPathPdu::from_der(&buf[..total_length])
                    .map_err(|e| anyhow!("bad RDCleanPath request: {e}"));
            }
            DetectionResult::Failed => bail!("not an RDCleanPath request"),
            _ => {}
        }
    }
}

/// One TPKT-framed PDU (the X.224 connection confirm).
async fn read_tpkt<R: AsyncRead + Unpin>(r: &mut R) -> Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    r.read_exact(&mut hdr).await.context("read X.224 reply")?;
    if hdr[0] != 3 {
        bail!("the server did not answer with RDP (no TPKT header)");
    }
    let len = u16::from_be_bytes([hdr[2], hdr[3]]) as usize;
    if !(4..=MAX_HANDSHAKE).contains(&len) {
        bail!("bad TPKT length {len}");
    }
    let mut pdu = hdr.to_vec();
    pdu.resize(len, 0);
    r.read_exact(&mut pdu[4..])
        .await
        .context("read X.224 reply")?;
    Ok(pdu)
}

/// X.224 connection confirm carrying RDP_NEG_FAILURE (type 3) after TPKT(4) + CC(7).
fn negotiation_failed(pdu: &[u8]) -> bool {
    pdu.len() >= 12 && pdu[5] & 0xF0 == 0xD0 && pdu[11] == 0x03
}

async fn send_pdu(ws: &mut WebSocketStream<TcpStream>, pdu: &RDCleanPathPdu) {
    if let Ok(der) = pdu.to_der() {
        let _ = ws.send(Message::binary(der)).await;
    }
    let _ = ws.close(None).await;
}

async fn send_err(
    ws: &mut WebSocketStream<TcpStream>,
    code: u16,
    http: Option<u16>,
    tls_alert: Option<u8>,
) {
    let pdu = RDCleanPathPdu {
        error: Some(ironrdp_rdcleanpath::RDCleanPathErr {
            error_code: code,
            http_status_code: http,
            wsa_last_error: None,
            tls_alert_code: tls_alert,
        }),
        ..RDCleanPathPdu::default()
    };
    send_pdu(ws, &pdu).await;
}

/// TLS to the RDP server. RDP servers almost always use a self-signed certificate, so
/// the chain isn't validated here: the leaf goes to `CertCheck` (TOFU). The handshake
/// signatures are still verified against that certificate, so a peer can't present
/// someone else's certificate without its key.
async fn tls_connect(up: BoxStream) -> Result<tokio_rustls::client::TlsStream<BoxStream>> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(TofuVerifier(provider)))
        .with_no_client_auth();
    // The name only feeds SNI, which RDP servers ignore; a fixed one keeps the target's
    // name out of the handshake.
    let name = rustls::pki_types::ServerName::try_from("rdp.invalid")?;
    tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, up)
        .await
        .context("TLS handshake with the RDP server")
}

#[derive(Debug)]
struct TofuVerifier(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for TofuVerifier {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        // Decided after the handshake by CertCheck (trust on first use).
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// SHA-256 of a DER certificate, `AA:BB:…` (what the TOFU prompt shows and stores).
pub fn cert_fingerprint(der: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

pub mod rdpdr;
pub mod vnc;
pub mod web;

#[cfg(test)]
mod tests;

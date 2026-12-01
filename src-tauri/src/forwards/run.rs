//! Running forwards. Each SSH session gets an entry in `Forwards` (AppState)
//! holding its forwards: the node's (auto ones started at connect), quick-connect
//! ones, and ad-hoc ones added from the tab. A session's forwards end with it;
//! a reconnect is a new session, so auto forwards start again and ad-hoc ones
//! are gone.
//!
//! Everything runs over `Tunnels` (the SSH connection: `ssh/forward.rs`), so the
//! tests below drive it with a fake.

use super::{
    browser_url, exposes, is_loopback, label, listen_addr, listen_error, open_error, remote_error,
    socks, Forward, Kind,
};
use serde::Serialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};

pub trait Duplex: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Duplex for T {}
pub type Stream = Box<dyn Duplex>;

/// What a forward needs from the SSH connection.
#[async_trait::async_trait]
pub trait Tunnels: Send + Sync + 'static {
    /// A `direct-tcpip` channel to `host:port`, opened by the server.
    async fn direct(
        &self,
        host: &str,
        port: u16,
        origin: SocketAddr,
    ) -> Result<Stream, russh::Error>;
    /// Ask the server to listen (`tcpip-forward`); the port it bound (the one
    /// asked for, or the one it picked for 0) and its connections.
    async fn listen_remote(
        &self,
        bind: &str,
        port: u16,
    ) -> Result<(u16, mpsc::UnboundedReceiver<Stream>), russh::Error>;
    async fn cancel_remote(&self, bind: &str, port: u16);
    /// False once the connection is gone.
    fn alive(&self) -> bool {
        true
    }
    /// After a non-loopback remote listen: a note when the server bound it to
    /// loopback only (sshd GatewayPorts no does that without an error).
    async fn remote_bind_note(&self, _port: u16) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Stopped,
    Starting,
    Up,
    Error,
}

/// (state, error, note, last connection error)
type Shown = (
    Option<State>,
    Option<String>,
    Option<String>,
    Option<String>,
);

#[derive(Default)]
struct Stats {
    conns: AtomicU64,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    bound: AtomicU32,
    st: Mutex<Shown>,
}

impl Stats {
    fn set(&self, s: State, error: Option<String>) {
        let mut g = self.st.lock().unwrap();
        g.0 = Some(s);
        g.1 = error;
        if s != State::Up {
            g.2 = None;
        }
    }
    fn note(&self, n: Option<String>) {
        self.st.lock().unwrap().2 = n;
    }
    fn conn_error(&self, e: String) {
        self.st.lock().unwrap().3 = Some(e);
    }
}

/// One forward's row in the tab's ⇄ popover.
#[derive(Debug, Clone, Serialize)]
pub struct Status {
    #[serde(flatten)]
    pub forward: Forward,
    /// Added from the tab (not saved, not restarted after a reconnect).
    pub adhoc: bool,
    pub state: State,
    pub error: Option<String>,
    /// Up, with a caveat (a remote bind the server narrowed to loopback).
    pub note: Option<String>,
    /// The last connection through it that failed (the listener stays up).
    pub last_error: Option<String>,
    pub connections: u64,
    /// Towards this machine / towards the server.
    pub bytes_in: u64,
    pub bytes_out: u64,
    /// The port actually listened on (differs from `port` when that was 0).
    pub bound_port: Option<u16>,
    pub label: String,
    pub url: Option<String>,
    pub exposes: bool,
}

struct Entry {
    fwd: Forward,
    adhoc: bool,
    stats: Arc<Stats>,
    stop: Option<watch::Sender<bool>>,
}

struct Sess {
    tunnels: Arc<dyn Tunnels>,
    entries: Vec<Entry>,
}

#[derive(Default)]
pub struct Forwards {
    inner: Mutex<HashMap<String, Sess>>,
}

impl Forwards {
    /// A session connected: register its forwards and start the auto ones
    /// (`quick` = from the quick-connect line, all started).
    pub fn open_session(
        &self,
        session: &str,
        tunnels: Arc<dyn Tunnels>,
        configured: Vec<Forward>,
        quick: Vec<Forward>,
    ) {
        let mut entries: Vec<Entry> = Vec::new();
        for (f, start) in configured
            .into_iter()
            .map(|f| {
                let a = f.auto;
                (f, a)
            })
            .chain(quick.into_iter().map(|mut f| {
                f.auto = true;
                (f, true)
            }))
        {
            if entries.iter().any(|e| e.fwd.id == f.id) {
                continue;
            }
            let mut e = Entry {
                fwd: f,
                adhoc: false,
                stats: Arc::default(),
                stop: None,
            };
            if start {
                start_entry(&mut e, &tunnels);
            }
            entries.push(e);
        }
        if let Some(old) = self
            .inner
            .lock()
            .unwrap()
            .insert(session.to_string(), Sess { tunnels, entries })
        {
            stop_all(old);
        }
    }

    pub fn has(&self, session: &str) -> bool {
        self.inner.lock().unwrap().contains_key(session)
    }

    pub fn list(&self, session: &str) -> Vec<Status> {
        let g = self.inner.lock().unwrap();
        let Some(s) = g.get(session) else {
            return Vec::new();
        };
        s.entries.iter().map(status).collect()
    }

    pub fn start(&self, session: &str, id: &str) -> Result<Status, String> {
        self.with(session, id, |e, t| {
            if e.stop.is_none() {
                start_entry(e, t);
            }
        })
    }

    pub fn stop(&self, session: &str, id: &str) -> Result<Status, String> {
        self.with(session, id, |e, _| stop_entry(e))
    }

    /// A one-off forward on this session (not saved), started at once.
    pub fn add_adhoc(&self, session: &str, mut f: Forward) -> Result<Status, String> {
        super::check(&f)?;
        let mut g = self.inner.lock().unwrap();
        let s = g.get_mut(session).ok_or(NO_FORWARDS)?;
        if f.id.trim().is_empty() || s.entries.iter().any(|e| e.fwd.id == f.id) {
            f.id = super::new_id();
        }
        let mut e = Entry {
            fwd: f,
            adhoc: true,
            stats: Arc::default(),
            stop: None,
        };
        start_entry(&mut e, &s.tunnels);
        let st = status(&e);
        s.entries.push(e);
        Ok(st)
    }

    /// Drop an ad-hoc forward (a saved one can only be stopped).
    pub fn remove(&self, session: &str, id: &str) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap();
        let s = g.get_mut(session).ok_or(NO_FORWARDS)?;
        let i = s
            .entries
            .iter()
            .position(|e| e.fwd.id == id)
            .ok_or_else(|| format!("no forward {id}"))?;
        if !s.entries[i].adhoc {
            return Err("a saved forward can be stopped, not removed (edit the connection)".into());
        }
        let mut e = s.entries.remove(i);
        stop_entry(&mut e);
        Ok(())
    }

    /// The session ended (closed, or replaced by a reconnect).
    pub fn close_session(&self, session: &str) {
        let old = self.inner.lock().unwrap().remove(session);
        if let Some(s) = old {
            stop_all(s);
        }
    }

    fn with(
        &self,
        session: &str,
        id: &str,
        f: impl FnOnce(&mut Entry, &Arc<dyn Tunnels>),
    ) -> Result<Status, String> {
        let mut g = self.inner.lock().unwrap();
        let s = g.get_mut(session).ok_or(NO_FORWARDS)?;
        let t = s.tunnels.clone();
        let e = s
            .entries
            .iter_mut()
            .find(|e| e.fwd.id == id)
            .ok_or_else(|| format!("no forward {id}"))?;
        f(e, &t);
        Ok(status(e))
    }
}

const NO_FORWARDS: &str = "this session has no forwards (only SSH sessions do)";

fn stop_all(mut s: Sess) {
    for e in &mut s.entries {
        stop_entry(e);
    }
}

fn status(e: &Entry) -> Status {
    let g = e.stats.st.lock().unwrap();
    let bound = e.stats.bound.load(Ordering::Relaxed) as u16;
    Status {
        forward: e.fwd.clone(),
        adhoc: e.adhoc,
        state: g.0.unwrap_or(State::Stopped),
        error: g.1.clone(),
        note: g.2.clone(),
        last_error: g.3.clone(),
        connections: e.stats.conns.load(Ordering::Relaxed),
        bytes_in: e.stats.bytes_in.load(Ordering::Relaxed),
        bytes_out: e.stats.bytes_out.load(Ordering::Relaxed),
        bound_port: (bound != 0).then_some(bound),
        label: label(&e.fwd),
        url: browser_url(&e.fwd).map(|u| {
            if e.fwd.port == 0 && bound != 0 {
                u.replace(":0", &format!(":{bound}"))
            } else {
                u
            }
        }),
        exposes: exposes(&e.fwd),
    }
}

fn stop_entry(e: &mut Entry) {
    if let Some(tx) = e.stop.take() {
        let _ = tx.send(true);
    }
    e.stats.set(State::Stopped, None);
    e.stats.bound.store(0, Ordering::Relaxed);
}

fn start_entry(e: &mut Entry, tunnels: &Arc<dyn Tunnels>) {
    let (tx, rx) = watch::channel(false);
    e.stop = Some(tx);
    e.stats.set(State::Starting, None);
    let (f, st, t) = (e.fwd.clone(), e.stats.clone(), tunnels.clone());
    tokio::spawn(async move {
        match f.kind {
            Kind::Local | Kind::Dynamic => serve_local(f, st, t, rx).await,
            Kind::Remote => serve_remote(f, st, t, rx).await,
        }
    });
}

/// Resolves when the forward is stopped.
async fn stopped(rx: &mut watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            return;
        }
    }
}

/// Bind, retrying a port that is in use for a moment (a reconnect's old
/// session may still be letting go of it).
async fn bind(f: &Forward) -> Result<TcpListener, String> {
    let addr = listen_addr(&f.bind);
    let mut last = None;
    for i in 0..6 {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        match TcpListener::bind((addr.as_str(), f.port)).await {
            Ok(l) => return Ok(l),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => last = Some(e),
            Err(e) => return Err(listen_error(&f.bind, f.port, &e)),
        }
    }
    Err(listen_error(&f.bind, f.port, &last.unwrap()))
}

async fn serve_local(
    f: Forward,
    st: Arc<Stats>,
    t: Arc<dyn Tunnels>,
    mut rx: watch::Receiver<bool>,
) {
    let l = match bind(&f).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!("[charon] forward: {} listen failed: {e}", label(&f));
            if !*rx.borrow() {
                st.set(State::Error, Some(e));
            }
            return;
        }
    };
    if *rx.borrow() {
        return;
    }
    if let Ok(a) = l.local_addr() {
        st.bound.store(a.port() as u32, Ordering::Relaxed);
        tracing::info!("[charon] forward: {} listening on {a}", label(&f));
    }
    st.set(State::Up, None);
    let mut check = tokio::time::interval(Duration::from_secs(2));
    loop {
        tokio::select! {
            _ = stopped(&mut rx) => return,
            _ = check.tick() => {
                if !t.alive() {
                    tracing::info!("[charon] forward: {} stopped, the SSH connection is gone", label(&f));
                    st.set(State::Error, Some("the SSH connection is gone".into()));
                    return;
                }
            }
            a = l.accept() => {
                let Ok((sock, peer)) = a else { continue };
                let (f, st, t, rx) = (f.clone(), st.clone(), t.clone(), rx.clone());
                tokio::spawn(async move { local_conn(f, st, t, sock, peer, rx).await });
            }
        }
    }
}

async fn local_conn(
    f: Forward,
    st: Arc<Stats>,
    t: Arc<dyn Tunnels>,
    mut sock: TcpStream,
    peer: SocketAddr,
    mut rx: watch::Receiver<bool>,
) {
    let _ = sock.set_nodelay(true);
    let (host, port) = if f.kind == Kind::Dynamic {
        match socks::accept(&mut sock).await {
            Ok(target) => (target.host, target.port),
            Err(e) => {
                tracing::info!("[charon] forward: {} SOCKS from {peer}: {e:#}", label(&f));
                st.conn_error(format!("SOCKS: {e:#}"));
                return;
            }
        }
    } else {
        (f.host.clone(), f.host_port)
    };
    let up = match t.direct(&host, port, peer).await {
        Ok(s) => s,
        Err(e) => {
            if f.kind == Kind::Dynamic {
                let _ = socks::reply(&mut sock, socks::code_for(&e)).await;
            }
            let msg = open_error(&host, port, &e);
            tracing::info!(
                "[charon] forward: {} channel to {host}:{port} for {peer} failed: {msg}",
                label(&f)
            );
            st.conn_error(msg);
            return;
        }
    };
    tracing::info!(
        "[charon] forward: {} channel open to {host}:{port} for {peer}",
        label(&f)
    );
    if f.kind == Kind::Dynamic && socks::reply(&mut sock, socks::OK).await.is_err() {
        return;
    }
    tokio::select! {
        _ = relay(sock, up, &st) => {}
        _ = stopped(&mut rx) => {}
    }
}

async fn serve_remote(
    f: Forward,
    st: Arc<Stats>,
    t: Arc<dyn Tunnels>,
    mut rx: watch::Receiver<bool>,
) {
    let bind = if f.bind.trim().is_empty() {
        "127.0.0.1"
    } else {
        f.bind.trim()
    };
    let (port, mut conns) = match t.listen_remote(bind, f.port).await {
        Ok(v) => v,
        Err(e) => {
            let msg = remote_error(bind, f.port, &e);
            tracing::warn!(
                "[charon] forward: {} remote listen failed: {msg}",
                label(&f)
            );
            if !*rx.borrow() {
                st.set(State::Error, Some(msg));
            }
            return;
        }
    };
    tracing::info!(
        "[charon] forward: {} server listening on {bind}:{port}",
        label(&f)
    );
    st.bound.store(port as u32, Ordering::Relaxed);
    st.set(State::Up, None);
    if !is_loopback(bind) {
        st.note(t.remote_bind_note(port).await);
    }
    loop {
        tokio::select! {
            _ = stopped(&mut rx) => break,
            c = conns.recv() => {
                let Some(chan) = c else {
                    st.set(State::Error, Some("the SSH connection is gone".into()));
                    return;
                };
                let (f, st, rx) = (f.clone(), st.clone(), rx.clone());
                tokio::spawn(async move { remote_conn(f, st, chan, rx).await });
            }
        }
    }
    t.cancel_remote(bind, port).await;
}

async fn remote_conn(f: Forward, st: Arc<Stats>, chan: Stream, mut rx: watch::Receiver<bool>) {
    let target = (listen_addr(&f.host), f.host_port);
    let local =
        match tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(target.clone()))
            .await
        {
            Ok(Ok(s)) => {
                tracing::info!(
                    "[charon] forward: {} connected to {}:{}",
                    label(&f),
                    f.host,
                    f.host_port
                );
                s
            }
            Ok(Err(e)) => {
                tracing::info!(
                    "[charon] forward: {} connect to {}:{} failed: {e}",
                    label(&f),
                    f.host,
                    f.host_port
                );
                st.conn_error(format!("{}:{} (on this machine): {e}", f.host, f.host_port));
                return;
            }
            Err(_) => {
                st.conn_error(format!(
                    "{}:{} (on this machine): no answer",
                    f.host, f.host_port
                ));
                return;
            }
        };
    let _ = local.set_nodelay(true);
    tokio::select! {
        _ = relay(local, chan, &st) => {}
        _ = stopped(&mut rx) => {}
    }
}

/// Copy both ways until both directions end; counts what goes each way.
/// `near` is this machine's side.
async fn relay<A: AsyncRead + AsyncWrite + Unpin, B: AsyncRead + AsyncWrite + Unpin>(
    near: A,
    far: B,
    st: &Stats,
) {
    st.conns.fetch_add(1, Ordering::Relaxed);
    let (mut nr, mut nw) = tokio::io::split(near);
    let (mut fr, mut fw) = tokio::io::split(far);
    let out = copy(&mut nr, &mut fw, &st.bytes_out);
    let inn = copy(&mut fr, &mut nw, &st.bytes_in);
    let _ = tokio::join!(out, inn);
    st.conns.fetch_sub(1, Ordering::Relaxed);
}

async fn copy<R: AsyncRead + Unpin, W: AsyncWrite + Unpin>(r: &mut R, w: &mut W, n: &AtomicU64) {
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        match r.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(k) => {
                if w.write_all(&buf[..k]).await.is_err() {
                    break;
                }
                n.fetch_add(k as u64, Ordering::Relaxed);
            }
        }
    }
    let _ = w.shutdown().await;
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;

use super::*;
use std::sync::atomic::AtomicBool;

/// A stand-in for the SSH connection: `direct` hands back one end of a pipe
/// whose other end echoes, and records where it was asked to go; remote
/// listens give the test the sender to push "forwarded-tcpip" channels with.
#[derive(Default)]
struct Fake {
    opened: Mutex<Vec<(String, u16)>>,
    remote: Mutex<Option<mpsc::UnboundedSender<Stream>>>,
    cancelled: Mutex<Vec<u16>>,
    dead: AtomicBool,
    refuse_remote: AtomicBool,
}

fn echo_pipe() -> Stream {
    let (a, mut b) = tokio::io::duplex(1 << 16);
    tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match b.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if b.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    Box::new(a)
}

#[async_trait::async_trait]
impl Tunnels for Fake {
    async fn direct(&self, host: &str, port: u16, _o: SocketAddr) -> Result<Stream, russh::Error> {
        self.opened.lock().unwrap().push((host.to_string(), port));
        match host {
            "nowhere" => Err(russh::Error::ChannelOpenFailure(
                russh::ChannelOpenFailure::ConnectFailed,
            )),
            "secret" => Err(russh::Error::ChannelOpenFailure(
                russh::ChannelOpenFailure::AdministrativelyProhibited,
            )),
            _ => Ok(echo_pipe()),
        }
    }
    async fn listen_remote(
        &self,
        _bind: &str,
        port: u16,
    ) -> Result<(u16, mpsc::UnboundedReceiver<Stream>), russh::Error> {
        if self.refuse_remote.load(Ordering::Relaxed) {
            return Err(russh::Error::RequestDenied);
        }
        let (tx, rx) = mpsc::unbounded_channel();
        *self.remote.lock().unwrap() = Some(tx);
        Ok((if port == 0 { 40022 } else { port }, rx))
    }
    async fn cancel_remote(&self, _bind: &str, port: u16) {
        self.cancelled.lock().unwrap().push(port);
    }
    fn alive(&self) -> bool {
        !self.dead.load(Ordering::Relaxed)
    }
}

fn fwd(id: &str, kind: Kind, host: &str, host_port: u16, auto: bool) -> Forward {
    Forward {
        id: id.into(),
        kind,
        bind: "127.0.0.1".into(),
        port: 0,
        host: host.into(),
        host_port,
        auto,
    }
}

async fn until(f: impl Fn() -> bool) {
    for _ in 0..300 {
        if f() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out");
}

fn row(fw: &Forwards, s: &str, id: &str) -> Status {
    fw.list(s).into_iter().find(|r| r.forward.id == id).unwrap()
}

async fn up_port(fw: &Forwards, s: &str, id: &str) -> u16 {
    until(|| row(fw, s, id).state == State::Up).await;
    row(fw, s, id).bound_port.unwrap()
}

async fn roundtrip(port: u16, msg: &[u8]) -> Vec<u8> {
    let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    c.write_all(msg).await.unwrap();
    let mut back = vec![0u8; msg.len()];
    c.read_exact(&mut back).await.unwrap();
    back
}

#[tokio::test]
async fn a_local_forward_carries_bytes_and_counts_them() {
    let fake = Arc::new(Fake::default());
    let fw = Forwards::default();
    fw.open_session(
        "s1",
        fake.clone(),
        vec![
            fwd("web", Kind::Local, "morpheus", 443, true),
            fwd("off", Kind::Local, "x", 1, false),
        ],
        vec![],
    );
    let port = up_port(&fw, "s1", "web").await;
    assert_eq!(roundtrip(port, b"hello").await, b"hello");
    assert_eq!(
        fake.opened.lock().unwrap()[0],
        ("morpheus".to_string(), 443)
    );
    until(|| row(&fw, "s1", "web").bytes_in == 5).await;
    let r = row(&fw, "s1", "web");
    assert_eq!(r.bytes_out, 5);
    assert_eq!(r.label, "127.0.0.1:0 → morpheus:443");
    assert!(
        r.url.unwrap().starts_with("https://127.0.0.1:"),
        "443 gets Open in browser"
    );
    assert_eq!(
        row(&fw, "s1", "off").state,
        State::Stopped,
        "not auto: waits for Start"
    );

    // Stop frees the port; Start listens again.
    fw.stop("s1", "web").unwrap();
    until(|| std::net::TcpStream::connect(("127.0.0.1", port)).is_err()).await;
    fw.start("s1", "off").unwrap();
    up_port(&fw, "s1", "off").await;
}

#[tokio::test]
async fn a_failed_open_is_named_and_the_listener_stays_up() {
    let fake = Arc::new(Fake::default());
    let fw = Forwards::default();
    fw.open_session(
        "s",
        fake.clone(),
        vec![
            fwd("a", Kind::Local, "nowhere", 443, true),
            fwd("b", Kind::Local, "secret", 22, true),
        ],
        vec![],
    );
    let pa = up_port(&fw, "s", "a").await;
    let pb = up_port(&fw, "s", "b").await;
    for p in [pa, pb] {
        let mut c = TcpStream::connect(("127.0.0.1", p)).await.unwrap();
        let mut buf = [0u8; 1];
        assert_eq!(c.read(&mut buf).await.unwrap_or(0), 0, "closed at once");
    }
    until(|| row(&fw, "s", "a").last_error.is_some() && row(&fw, "s", "b").last_error.is_some())
        .await;
    assert!(row(&fw, "s", "a")
        .last_error
        .unwrap()
        .contains("nowhere:443 is unreachable from the server"));
    assert!(row(&fw, "s", "b")
        .last_error
        .unwrap()
        .contains("AllowTcpForwarding"));
    assert_eq!(row(&fw, "s", "a").state, State::Up);
}

#[tokio::test]
async fn a_port_in_use_is_an_error_on_that_forward_only() {
    let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = taken.local_addr().unwrap().port();
    let fake = Arc::new(Fake::default());
    let fw = Forwards::default();
    let mut f = fwd("busy", Kind::Local, "h", 80, true);
    f.port = port;
    fw.open_session(
        "s",
        fake,
        vec![f, fwd("fine", Kind::Local, "h", 80, true)],
        vec![],
    );
    until(|| row(&fw, "s", "busy").state == State::Error).await;
    assert_eq!(
        row(&fw, "s", "busy").error.unwrap(),
        format!("port {port} in use (127.0.0.1:{port})")
    );
    up_port(&fw, "s", "fine").await;
}

#[tokio::test]
async fn a_dynamic_forward_speaks_socks5_and_passes_names_on() {
    let fake = Arc::new(Fake::default());
    let fw = Forwards::default();
    fw.open_session(
        "s",
        fake.clone(),
        vec![fwd("d", Kind::Dynamic, "", 0, true)],
        vec![],
    );
    let port = up_port(&fw, "s", "d").await;
    let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut req = vec![5, 1, 0, 5, 1, 0, 3, 8];
    req.extend_from_slice(b"intranet");
    req.extend_from_slice(&80u16.to_be_bytes());
    c.write_all(&req).await.unwrap();
    let mut back = [0u8; 12];
    c.read_exact(&mut back).await.unwrap();
    assert_eq!(back[..2], [5, 0]);
    assert_eq!(back[2..4], [5, socks::OK]);
    c.write_all(b"GET /").await.unwrap();
    let mut echo = [0u8; 5];
    c.read_exact(&mut echo).await.unwrap();
    assert_eq!(&echo, b"GET /");
    assert_eq!(fake.opened.lock().unwrap()[0], ("intranet".to_string(), 80));

    // A target the server can't reach gets SOCKS "host unreachable".
    let mut c = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let mut req = vec![5, 1, 0, 5, 1, 0, 3, 7];
    req.extend_from_slice(b"nowhere");
    req.extend_from_slice(&443u16.to_be_bytes());
    c.write_all(&req).await.unwrap();
    let mut back = [0u8; 12];
    c.read_exact(&mut back).await.unwrap();
    assert_eq!(back[3], socks::HOST_UNREACHABLE);
}

#[tokio::test]
async fn a_remote_forward_connects_out_from_here() {
    // The local service the server's connections are sent to.
    let svc = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let svc_port = svc.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = svc.accept().await {
            tokio::spawn(async move {
                let mut b = [0u8; 64];
                if let Ok(n) = s.read(&mut b).await {
                    let _ = s.write_all(&b[..n]).await;
                }
            });
        }
    });
    let fake = Arc::new(Fake::default());
    let fw = Forwards::default();
    fw.open_session(
        "s",
        fake.clone(),
        vec![fwd("r", Kind::Remote, "127.0.0.1", svc_port, true)],
        vec![],
    );
    until(|| row(&fw, "s", "r").state == State::Up).await;
    assert_eq!(
        row(&fw, "s", "r").bound_port,
        Some(40022),
        "the port the server picked"
    );
    assert!(
        row(&fw, "s", "r").exposes,
        "remote forwards always count as exposing"
    );
    // The server opens a forwarded-tcpip channel: it reaches the local service.
    let (mut srv_side, chan) = tokio::io::duplex(4096);
    fake.remote
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .send(Box::new(chan))
        .unwrap();
    srv_side.write_all(b"ping").await.unwrap();
    let mut back = [0u8; 4];
    srv_side.read_exact(&mut back).await.unwrap();
    assert_eq!(&back, b"ping");
    // Stopping it cancels the server's listener.
    fw.stop("s", "r").unwrap();
    until(|| fake.cancelled.lock().unwrap().contains(&40022)).await;
}

#[tokio::test]
async fn a_refused_remote_forward_names_gatewayports_for_an_open_bind() {
    let fake = Arc::new(Fake::default());
    fake.refuse_remote.store(true, Ordering::Relaxed);
    let fw = Forwards::default();
    let mut f = fwd("r", Kind::Remote, "127.0.0.1", 22, true);
    f.bind = "0.0.0.0".into();
    f.port = 2222;
    fw.open_session("s", fake, vec![f], vec![]);
    until(|| row(&fw, "s", "r").state == State::Error).await;
    let e = row(&fw, "s", "r").error.unwrap();
    assert!(
        e.contains("0.0.0.0:2222") && e.contains("GatewayPorts"),
        "{e}"
    );
}

#[tokio::test]
async fn closing_the_session_ends_its_forwards_and_a_reconnect_restarts_only_auto_ones() {
    let fake = Arc::new(Fake::default());
    let fw = Forwards::default();
    let saved = vec![
        fwd("auto", Kind::Local, "h", 80, true),
        fwd("manual", Kind::Local, "h", 81, false),
    ];
    fw.open_session(
        "s1",
        fake.clone(),
        saved.clone(),
        vec![fwd("quick", Kind::Local, "h", 82, false)],
    );
    let p = up_port(&fw, "s1", "auto").await;
    up_port(&fw, "s1", "quick").await;
    assert!(
        row(&fw, "s1", "quick").forward.auto,
        "quick-connect forwards start"
    );
    let adhoc = fw.add_adhoc(
        "s1",
        Forward {
            port: 0,
            ..fwd("", Kind::Local, "h", 83, false)
        },
    );
    assert!(adhoc.is_err(), "ad-hoc needs a port");
    let mut a = fwd("", Kind::Local, "h", 83, false);
    a.port = {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        l.local_addr().unwrap().port()
    };
    let added = fw.add_adhoc("s1", a).unwrap();
    assert!(added.adhoc && !added.forward.id.is_empty());
    up_port(&fw, "s1", &added.forward.id).await;
    assert!(
        fw.remove("s1", "auto").is_err(),
        "saved ones are only stopped"
    );

    // Reconnect: the old session goes, a new one opens with the node's forwards.
    fw.close_session("s1");
    assert!(fw.list("s1").is_empty());
    until(|| std::net::TcpStream::connect(("127.0.0.1", p)).is_err()).await;
    fw.open_session("s2", fake.clone(), saved, vec![]);
    up_port(&fw, "s2", "auto").await;
    let ids: Vec<String> = fw.list("s2").into_iter().map(|r| r.forward.id).collect();
    assert_eq!(ids, ["auto", "manual"], "ad-hoc forwards don't come back");
    assert_eq!(row(&fw, "s2", "manual").state, State::Stopped);

    // The connection dropping turns its listeners into errors.
    fake.dead.store(true, Ordering::Relaxed);
    until(|| row(&fw, "s2", "auto").state == State::Error).await;
    assert!(row(&fw, "s2", "auto").error.unwrap().contains("gone"));
}

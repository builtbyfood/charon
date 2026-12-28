//! A made-up iLO (self-signed TLS, HTTP and WebSocket) and a made-up console page.
//! Nothing in here is HPE's: only paths, header names and message layouts.

use super::*;
use std::collections::HashMap;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const PASSWORD: &str = "correct horse 7!";
const REAL_KEY: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f0";
const SESSION: &str = "/redfish/v1/SessionService/Sessions/admin0001/";
const PARENT: &str = "http://tauri.localhost";
const PAGE: &str =
    "<!DOCTYPE html>\n<html><HEAD lang=\"en\">\n<script src=js/app.js></script></HEAD><body></body></html>";

/// The notice for a missing privilege, and for a sign-in that ended: command 11, no
/// data, sequence 0, flags 2.
const UNAUTHORIZED: [u8; 12] = [11, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0];

/// (method, path, headers, body)
type Asked = (String, String, HashMap<String, String>, Vec<u8>);

/// What the fake saw.
#[derive(Default)]
struct Seen {
    requests: Vec<Asked>,
    logins: usize,
    logouts: usize,
    /// How many messages had arrived at the logout.
    before_logout: usize,
    /// First message of each socket, then what followed.
    hellos: Vec<Vec<u8>>,
    messages: Vec<Vec<u8>>,
    /// The sign-in was last used then; a socket is no use (`Behaviour::limit`).
    used: Option<Instant>,
    /// What a read of the session gets now, whatever the truth; 0 = no answer at all.
    session_says: Option<u16>,
    /// The privilege was taken away meanwhile.
    privilege_lost: bool,
    /// Goes up when the iLO ends the consoles, with the notice.
    end: usize,
}

impl Seen {
    fn reads(&self) -> usize {
        let read = |r: &&Asked| r.0 == "GET" && r.1 == SESSION;
        self.requests.iter().filter(read).count()
    }
}

#[derive(Clone, Copy, Default)]
struct Behaviour {
    no_privilege: bool,
    disabled: bool,
    full: bool,
    /// It refuses to end a session.
    keeps: bool,
    /// The status byte of the console socket's answer.
    hello: u8,
    /// Serve the page that works (`live.html`), for `page_in_a_browser`.
    live: bool,
    /// What its start page says; "" = iLO 5.
    kind: &'static str,
    /// The start page answers this instead of 200.
    start: u16,
    /// Status and content type of the console page.
    page: Option<(u16, &'static str)>,
    /// Status of the decoder script.
    decoder: Option<u16>,
    /// It refuses the console socket with this status.
    no_socket: u16,
    /// Its first answer is only so long.
    short: usize,
    /// A sign-in that is not used for so many minutes ends, and its consoles too; 0 = never.
    limit: u64,
}

impl Behaviour {
    fn over(&self, s: &Seen) -> bool {
        let used = s.used.filter(|_| self.limit != 0);
        used.is_some_and(|u| u.elapsed() >= Duration::from_secs(self.limit * 60))
    }
}

struct FakeIlo {
    port: u16,
    seen: Arc<Mutex<Seen>>,
}

fn tls_server() -> tokio_rustls::TlsAcceptor {
    let ck = rcgen::generate_simple_self_signed(vec!["ilo.test".into()]).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(ck.signing_key.serialize_der());
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![ck.cert.der().clone()], key.into())
    .unwrap();
    tokio_rustls::TlsAcceptor::from(Arc::new(config))
}

async fn fake_ilo(b: Behaviour) -> FakeIlo {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: Arc<Mutex<Seen>> = Arc::default();
    let (tls, s) = (tls_server(), seen.clone());
    tokio::spawn(async move {
        while let Ok((sock, _)) = l.accept().await {
            let (tls, s) = (tls.clone(), s.clone());
            tokio::spawn(serve(sock, tls, s, b));
        }
    });
    FakeIlo { port, seen }
}

async fn serve<S>(sock: S, tls: tokio_rustls::TlsAcceptor, s: Arc<Mutex<Seen>>, b: Behaviour)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let Ok(io) = tls.accept(sock).await else {
        return;
    };
    let service = hyper::service::service_fn(move |req| {
        let s = s.clone();
        async move { Ok::<_, Infallible>(ilo_reply(req, s, b).await) }
    });
    let _ = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(io), service)
        .with_upgrades()
        .await;
}

async fn ilo_reply(mut req: Request<Incoming>, seen: Arc<Mutex<Seen>>, b: Behaviour) -> Reply {
    let headers: HashMap<String, String> = req
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into()))
        .collect();
    let (method, path) = (req.method().to_string(), req.uri().path().to_string());
    if headers.contains_key("upgrade") {
        let accept = derive_accept_key(headers["sec-websocket-key"].as_bytes());
        seen.lock()
            .unwrap()
            .requests
            .push((method, path, headers, vec![]));
        if b.no_socket != 0 {
            let mut r = Response::new(Full::default());
            *r.status_mut() = StatusCode::from_u16(b.no_socket).unwrap();
            return r;
        }
        let on = hyper::upgrade::on(&mut req);
        tokio::spawn(async move {
            let io = TokioIo::new(on.await.unwrap());
            let mut ws = WebSocketStream::from_raw_socket(io, Role::Server, None).await;
            let mut first = true;
            let mut channel = 0;
            let ends = seen.lock().unwrap().end;
            let over = async {
                loop {
                    {
                        let s = seen.lock().unwrap();
                        if s.end != ends || b.over(&s) {
                            return;
                        }
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            };
            tokio::pin!(over);
            loop {
                let m = tokio::select! {
                    m = ws.next() => m,
                    _ = &mut over => {
                        if channel == 1 {
                            let _ = ws.send(Message::binary(UNAUTHORIZED.to_vec())).await;
                        }
                        break;
                    }
                };
                let Some(Ok(m)) = m else { break };
                let Message::Binary(m) = m else { continue };
                if std::mem::take(&mut first) {
                    channel = m[17];
                    let status = if m[17] == 0 && m[16] == 0 { b.hello } else { 0 };
                    seen.lock().unwrap().hellos.push(m.to_vec());
                    let mut hello = vec![0u8; 24];
                    hello[16] = status;
                    if b.short != 0 {
                        hello.truncate(b.short);
                    }
                    let _ = ws.send(Message::binary(hello)).await;
                    // A picture message that (improbably) has the key in it.
                    let _ = ws
                        .send(Message::binary([b"frame ", REAL_KEY.as_bytes()].concat()))
                        .await;
                } else {
                    seen.lock().unwrap().messages.push(m.to_vec());
                }
            }
        });
        let mut r = Response::new(Full::default());
        *r.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
        r.headers_mut()
            .insert("connection", HeaderValue::from_static("Upgrade"));
        r.headers_mut()
            .insert("upgrade", HeaderValue::from_static("websocket"));
        r.headers_mut()
            .insert("sec-websocket-accept", accept.parse().unwrap());
        return r;
    }
    let body = req.into_body().collect().await.unwrap().to_bytes().to_vec();
    let mut token_ok = headers.get("x-auth-token").map(String::as_str) == Some(REAL_KEY);
    let says = {
        let mut s = seen.lock().unwrap();
        s.requests
            .push((method.clone(), path.clone(), headers.clone(), body.clone()));
        s.session_says
            .filter(|_| method == "GET" && path == SESSION)
    };
    if says == Some(0) {
        std::future::pending::<()>().await;
    }
    let mut s = seen.lock().unwrap();
    let reply = |status: u16, ty: &str, body: Vec<u8>| {
        let mut r = Response::new(Full::new(Bytes::from(body)));
        *r.status_mut() = StatusCode::from_u16(status).unwrap();
        let h = r.headers_mut();
        h.insert("content-type", ty.parse().unwrap());
        h.insert("x-frame-options", HeaderValue::from_static("sameorigin"));
        h.insert(
            "content-security-policy",
            HeaderValue::from_static(
                "script-src 'self' 'unsafe-inline' 'unsafe-eval'; frame-ancestors 'self';",
            ),
        );
        h.insert(
            "set-cookie",
            format!("sessionKey={REAL_KEY}; Secure; SameSite=Strict")
                .parse()
                .unwrap(),
        );
        h.insert("x-auth-token", REAL_KEY.parse().unwrap());
        r
    };
    let json =
        |status, v: serde_json::Value| reply(status, "application/json", v.to_string().into());
    let refusal = |status, id: &str| {
        json(
            status,
            serde_json::json!({"error": {"@Message.ExtendedInfo": [{ "MessageId": id }]}}),
        )
    };
    let over = b.over(&s);
    if token_ok && !over {
        s.used = Some(Instant::now());
    }
    token_ok &= !over;
    if let Some(n) = says {
        return json(n, serde_json::json!({}));
    }
    match (method.as_str(), path.as_str()) {
        ("GET" | "DELETE", SESSION) if over => refusal(401, "Base.1.4.NoValidSession"),
        ("GET", "/redfish/v1/") if b.start != 0 => json(b.start, serde_json::json!({})),
        ("GET", "/redfish/v1/") => {
            let kind = if b.kind.is_empty() { "iLO 5" } else { b.kind };
            json(
                200,
                serde_json::json!({"Oem": {"Hpe": {"Manager": [{"ManagerType": kind,
                    "ManagerFirmwareVersion": "1.23", "HostName": "secret-host",
                    "FQDN": "secret-host.example"}]}}}),
            )
        }
        ("POST", "/redfish/v1/Sessions/") => {
            let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
            if v["Password"] != PASSWORD {
                return refusal(400, "iLO.2.14.UnauthorizedLoginAttempt");
            }
            if b.full {
                return refusal(400, "Base.1.4.SessionLimitExceeded");
            }
            s.logins += 1;
            s.used = Some(Instant::now());
            let mut r = json(201, serde_json::json!({}));
            r.headers_mut().insert(
                "location",
                format!("https://ilo.test{SESSION}").parse().unwrap(),
            );
            r
        }
        ("GET", SESSION) if token_ok => json(
            200,
            serde_json::json!({"Oem": {"Hpe": {"Privileges": {"RemoteConsolePriv": !(b.no_privilege || s.privilege_lost)}}}}),
        ),
        ("DELETE", SESSION) if token_ok => {
            s.logouts += 1;
            s.before_logout = s.messages.len();
            if b.keeps {
                return reply(500, "text/plain", vec![]);
            }
            json(200, serde_json::json!({}))
        }
        ("GET", "/redfish/v1/Managers/1/") if token_ok => json(
            200,
            serde_json::json!({"GraphicalConsole": {"ServiceEnabled": !b.disabled}}),
        ),
        ("GET", "/irc.html") if b.page.is_some() => {
            let (status, ty) = b.page.unwrap();
            let mut r = reply(status, ty, PAGE.into());
            if status == 302 {
                let to = HeaderValue::from_static("/login.html");
                r.headers_mut().insert("location", to);
            }
            r
        }
        ("GET", "/js/worker_decoder.js") if b.decoder.is_some() => {
            reply(b.decoder.unwrap(), "text/plain", vec![])
        }
        ("GET", "/irc.html") if b.live => {
            let html = include_str!("live.html");
            let html = match std::env::var("CHARON_TEST_CASE").as_deref() {
                // A login form that stays, instead of the console.
                Ok("login") => "<head></head><body><form>Local login <input type=password></form>".into(),
                Ok("moved") => "<script>location.replace('/moved.html')</script>".into(),
                // The picture drawn with WebGL 2, and a login form that comes later.
                Ok("webgl2") => html
                    .replace(r#"g = c.getContext("2d")"#, r#"g = c.getContext("webgl2")"#)
                    .replace("draw(); setInterval", "function draw() { g.clearColor(0.2, 0.6, 0.3, 1); g.clear(g.COLOR_BUFFER_BIT); g.drawArrays(g.POINTS, 0, 0); n++; } draw(); setInterval"),
                _ => html.to_string(),
            };
            reply(200, "text/html", html.into())
        }
        ("GET", "/js/worker_decoder.js") if b.live => reply(
            200,
            "text/javascript",
            include_bytes!("liveworker.js").to_vec(),
        ),
        ("GET", "/irc.html") => reply(200, "text/html", PAGE.into()),
        ("GET", "/js/worker_decoder.js") => {
            reply(200, "text/javascript", b"\"use strict\";\nwork();".to_vec())
        }
        ("GET", "/packed.js") => {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            std::io::Write::write_all(&mut e, b"unpacked()").unwrap();
            let mut r = reply(200, "text/javascript", e.finish().unwrap());
            r.headers_mut()
                .insert("content-encoding", HeaderValue::from_static("gzip"));
            r
        }
        ("GET", "/moved") => {
            let mut r = reply(302, "text/html", vec![]);
            r.headers_mut().insert(
                "location",
                format!("https://{}/irc.html", headers["host"])
                    .parse()
                    .unwrap(),
            );
            r
        }
        ("GET", "/elsewhere") => {
            let mut r = reply(302, "text/html", vec![]);
            r.headers_mut().insert(
                "location",
                HeaderValue::from_static("https://evil.example/x"),
            );
            r
        }
        ("GET", "/sse/ui") => reply(200, "text/event-stream", b"data: x\n\n".to_vec()),
        // Says back what it was given, the key included.
        (_, "/echo") => json(
            200,
            serde_json::json!({"token": headers.get("x-auth-token"), "cookie": headers.get("cookie"),
                "body": String::from_utf8_lossy(&body)}),
        ),
        _ => json(404, serde_json::json!({})),
    }
}

struct Counting(AtomicU64, bool);
#[async_trait]
impl CertCheck for Counting {
    async fn check(&self, chain: &[Vec<u8>]) -> Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        ensure!(!chain.is_empty() && self.1, "certificate refused");
        Ok(())
    }
}

type Events = Arc<Mutex<Vec<WebEvent>>>;

/// The events but for the steps, which most tests don't look at (`target_all` has them).
fn target(port: u16, password: &str, cert: Option<Arc<dyn CertCheck>>) -> (Target, Events) {
    let (mut t, _) = target_all(port, password, cert);
    let log: Events = Arc::default();
    let l = log.clone();
    t.events = Arc::new(move |e| {
        if !matches!(e, WebEvent::Step(_) | WebEvent::Model(_)) {
            l.lock().unwrap().push(e);
        }
    });
    (t, log)
}

fn target_all(port: u16, password: &str, cert: Option<Arc<dyn CertCheck>>) -> (Target, Events) {
    let log: Events = Arc::default();
    let l = log.clone();
    let t = Target {
        vendor: Arc::new(ilo::Ilo),
        host: "127.0.0.1".into(),
        port,
        dial: Arc::new(crate::bridge::TcpDial {
            host: "127.0.0.1".into(),
            port,
            source: Some("127.0.0.1".parse().unwrap()),
        }),
        cert,
        user: "admin".into(),
        password: Zeroizing::new(password.into()),
        parents: vec![PARENT.into()],
        events: Arc::new(move |e| l.lock().unwrap().push(e)),
        keys: KeyOptions::default(),
    };
    (t, log)
}

async fn opened(f: &FakeIlo) -> (Arc<Console>, Events) {
    let (t, log) = target(f.port, PASSWORD, None);
    (Console::open(t).await.map_err(|e| e.message).unwrap(), log)
}

/// A request as written, to 127.0.0.1 whatever the host name says. (head, body)
async fn raw(c: &Console, request: String) -> (String, Vec<u8>) {
    let port: u16 = c.inner.host.rsplit(':').next().unwrap().parse().unwrap();
    let mut s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    s.write_all(request.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    tokio::time::timeout(Duration::from_secs(10), s.read_to_end(&mut out))
        .await
        .expect("a reply within 10 s")
        .unwrap();
    let at = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let body = out[at + 4..].to_vec();
    (
        String::from_utf8_lossy(&out[..at]).to_ascii_lowercase(),
        body,
    )
}

async fn ask(c: &Console, method: &str, path: &str, extra: &str, body: &str) -> (String, Vec<u8>) {
    let r = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n{extra}\r\n{body}",
        c.inner.host,
        body.len()
    );
    raw(c, r).await
}

fn contains(hay: &[u8], needle: &str) -> bool {
    hay.windows(needle.len()).any(|w| w == needle.as_bytes())
}

type Ws = WebSocketStream<tokio::net::TcpStream>;

async fn socket(c: &Console, path: &str, origin: &str) -> std::result::Result<Ws, String> {
    let port: u16 = c.inner.host.rsplit(':').next().unwrap().parse().unwrap();
    let s = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap();
    let mut req = format!("ws://{}{path}", c.inner.host)
        .into_client_request()
        .unwrap();
    req.headers_mut().insert("origin", origin.parse().unwrap());
    tokio_tungstenite::client_async(req, s)
        .await
        .map(|(ws, _)| ws)
        .map_err(|e| e.to_string())
}

fn hello(key: &str, command: u8, channel: u8) -> Vec<u8> {
    let mut m = vec![0u8; 54];
    m[16] = command;
    m[17] = channel;
    m[22..22 + key.len()].copy_from_slice(key.as_bytes());
    m
}

async fn next(ws: &mut Ws) -> Vec<u8> {
    match tokio::time::timeout(Duration::from_secs(10), ws.next())
        .await
        .expect("no message within 10 s")
    {
        Some(Ok(Message::Binary(b))) => b.to_vec(),
        other => panic!("expected a binary message, got {other:?}"),
    }
}

async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..500 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never happened: {what}");
}

/// Open the console socket the way the page does; the hello and one frame are read.
async fn console_socket(c: &Console) -> Ws {
    let mut ws = socket(c, "/wss/ircport", &c.origin()).await.unwrap();
    ws.send(Message::binary(hello(&c.inner.keys.stand_in, 0, 0)))
        .await
        .unwrap();
    assert_eq!(next(&mut ws).await[16], 0);
    let frame = next(&mut ws).await;
    assert!(
        !contains(&frame, REAL_KEY),
        "the key is taken out of frames"
    );
    assert!(frame.starts_with(b"frame "));
    ws
}

#[tokio::test]
async fn logs_in_shows_the_page_and_logs_out() {
    let f = fake_ilo(Behaviour::default()).await;
    let cert = Arc::new(Counting(AtomicU64::new(0), true));
    let (t, _) = target(f.port, PASSWORD, Some(cert.clone()));
    let c = Console::open(t).await.map_err(|e| e.message).unwrap();
    assert!(c.url().ends_with("/irc.html"));
    let label = c.inner.host.split('.').next().unwrap();
    assert_eq!(label.len(), 32, "a secret that fits a DNS label");

    let (head, body) = ask(&c, "GET", "/irc.html", "", "").await;
    let body = String::from_utf8(body).unwrap();
    assert!(head.starts_with("http/1.1 200"), "{head}");
    let ours = body.find(SHIM_PATH).unwrap();
    assert!(body.starts_with("<!DOCTYPE html>"));
    assert!(ours < body.find("js/app.js").unwrap(), "before the page's");

    let (head, body) = ask(&c, "GET", SHIM_PATH, "", "").await;
    let text = String::from_utf8(body).unwrap();
    assert!(head.contains("text/javascript"));
    assert!(text.contains(&c.inner.keys.stand_in) && !text.contains(REAL_KEY));
    assert!(!text.contains("admin0001"), "nor the session's name");

    let (_, body) = ask(&c, "GET", "/js/worker_decoder.js", "", "").await;
    let text = String::from_utf8(body).unwrap();
    assert!(text.starts_with("\"use strict\";"), "still strict");
    assert!(text.ends_with("work();"));

    let (head, body) = ask(&c, "GET", "/packed.js", "", "").await;
    assert_eq!(body, b"unpacked()");
    assert!(!head.contains("content-encoding"));
    let (head, _) = ask(&c, "GET", "/sse/ui", "", "").await;
    assert!(head.starts_with("http/1.1 204"), "{head}");

    c.close().await;
    c.close().await;
    {
        let s = f.seen.lock().unwrap();
        assert_eq!((s.logins, s.logouts), (1, 1), "one login, one logout");
    }
    assert_eq!(cert.0.load(Ordering::SeqCst), 1, "asked once");
    let port: u16 = c.inner.host.rsplit(':').next().unwrap().parse().unwrap();
    let mut gone = false;
    for _ in 0..100 {
        gone = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err();
        if gone {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(gone, "nothing listens after close");
}

#[tokio::test]
async fn only_the_secret_host_gets_in() {
    let f = fake_ilo(Behaviour::default()).await;
    let (c, _) = opened(&f).await;
    let before = f.seen.lock().unwrap().requests.len();
    let port = c.inner.host.rsplit(':').next().unwrap().to_string();
    let good = c.inner.host.clone();
    for (line, hosts) in [
        ("/irc.html", format!("Host: 127.0.0.1:{port}\r\n")),
        ("/irc.html", format!("Host: localhost:{port}\r\n")),
        (
            "/irc.html",
            format!("Host: {}.localhost:{port}\r\n", "0".repeat(32)),
        ),
        ("/irc.html", format!("Host: {good}.evil.example\r\n")),
        ("/irc.html", String::new()),
        ("/irc.html", format!("Host: {good}\r\nHost: other\r\n")),
        // Another server can't be asked for, whatever the request line says.
        ("http://evil.example/irc.html", format!("Host: {good}\r\n")),
        (SHIM_PATH, format!("Host: 127.0.0.1:{port}\r\n")),
    ] {
        let (head, body) = raw(
            &c,
            format!("GET {line} HTTP/1.1\r\n{hosts}Connection: close\r\n\r\n"),
        )
        .await;
        assert!(
            head.starts_with("http/1.1 403") || head.starts_with("http/1.1 400"),
            "{line} {hosts}: {head}"
        );
        assert!(!contains(&body, &c.inner.keys.stand_in));
    }
    assert_eq!(
        f.seen.lock().unwrap().requests.len(),
        before,
        "nothing reached the server"
    );
    // Sockets: a wrong origin, and a socket the console doesn't have.
    let e = socket(&c, "/wss/ircport", "http://evil.example")
        .await
        .unwrap_err();
    assert!(e.contains("403"), "{e}");
    let e = socket(&c, "/wss/other", &c.origin()).await.unwrap_err();
    assert!(e.contains("404"), "{e}");
    c.close().await;
}

#[tokio::test]
async fn framing_headers_are_replaced_and_the_rest_kept() {
    let f = fake_ilo(Behaviour::default()).await;
    let (c, _) = opened(&f).await;
    let (head, _) = ask(&c, "GET", "/irc.html", "", "").await;
    assert!(!head.contains("x-frame-options"), "{head}");
    assert!(head.contains("script-src 'self' 'unsafe-inline' 'unsafe-eval'"));
    assert!(!head.contains("frame-ancestors 'self'"), "{head}");
    assert!(head.contains(&format!("frame-ancestors {PARENT};")));
    assert!(head.contains("cache-control: no-store"));
    let (head, _) = ask(&c, "GET", "/moved", "", "").await;
    assert!(head.contains("location: /irc.html"), "{head}");
    let (head, _) = ask(&c, "GET", "/elsewhere", "", "").await;
    assert!(head.starts_with("http/1.1 502"), "{head}");
    assert!(!head.contains("evil.example"));
    c.close().await;
}

#[tokio::test]
async fn the_page_never_sees_the_key_and_the_server_never_sees_the_stand_in() {
    let f = fake_ilo(Behaviour::default()).await;
    let (c, _) = opened(&f).await;
    let fake = c.inner.keys.stand_in.clone();
    assert_eq!(fake.len(), REAL_KEY.len());
    assert_ne!(fake, REAL_KEY);
    let extra = format!(
        "X-Auth-Token: {fake}\r\nCookie: tracking=1\r\nOrigin: {0}\r\nReferer: {0}/irc.html\r\nX-Private: y\r\n",
        c.origin()
    );
    let (head, body) = ask(
        &c,
        "POST",
        "/echo?a=1",
        &extra,
        &format!("{{\"session_key\":\"{fake}\"}}"),
    )
    .await;
    assert!(head.starts_with("http/1.1 200"), "{head}");
    assert!(!head.contains(REAL_KEY) && !head.contains("set-cookie"));
    assert!(!contains(&body, REAL_KEY), "swapped back in the reply");
    assert!(contains(&body, &fake));
    {
        let s = f.seen.lock().unwrap();
        let (_, _, h, b) = s.requests.last().unwrap();
        assert_eq!(h["x-auth-token"], REAL_KEY);
        assert!(h["cookie"].contains(REAL_KEY) && !h["cookie"].contains("tracking"));
        assert!(contains(b, REAL_KEY));
        assert_eq!(h["origin"], format!("https://127.0.0.1:{}", f.port));
        assert_eq!(
            h["referer"],
            format!("https://127.0.0.1:{}/irc.html", f.port)
        );
        assert!(!h.contains_key("x-private"));
        let secret = c.inner.host.split('.').next().unwrap();
        for (_, p, h, b) in &s.requests {
            let all = format!("{p}{h:?}{}", String::from_utf8_lossy(b));
            assert!(!all.contains(&fake) && !all.contains(secret), "{all}");
        }
    }
    // Without the stand-in the request isn't authorised by header.
    ask(&c, "GET", "/echo", "X-Auth-Token: guess\r\n", "").await;
    assert!(!f
        .seen
        .lock()
        .unwrap()
        .requests
        .last()
        .unwrap()
        .2
        .contains_key("x-auth-token"));
    // Logging in and out is not the page's business, however the path is written.
    for p in ["/redfish/v1/Sessions/", "/redfish/v1/Session%53ervice/x"] {
        let (head, _) = ask(&c, "POST", p, "", "{}").await;
        assert!(head.starts_with("http/1.1 403"), "{p}: {head}");
    }
    let (head, _) = ask(&c, "DELETE", SESSION, &extra, "").await;
    assert!(head.starts_with("http/1.1 403"), "{head}");
    assert_eq!(f.seen.lock().unwrap().logouts, 0);
    c.close().await;
}

#[tokio::test]
async fn sockets_get_the_real_key_and_injected_messages_arrive_whole_and_in_order() {
    let f = fake_ilo(Behaviour::default()).await;
    let (c, log) = opened(&f).await;
    assert!(c.send(Inject::Clear).await.is_err(), "nothing open yet");
    let mut ws = console_socket(&c).await;
    until("connected", || c.connected()).await;
    assert_eq!(*log.lock().unwrap(), [WebEvent::Connected]);
    {
        let s = f.seen.lock().unwrap();
        assert_eq!(&s.hellos[0][22..], REAL_KEY.as_bytes());
        assert_eq!(s.hellos[0][16], 0);
    }

    // The page's big messages and Charon's small ones, at the same time.
    let page = tokio::spawn(async move {
        for i in 0..100u8 {
            let mut m = vec![9u8; 50_000];
            m[1] = i;
            ws.send(Message::binary(m)).await.unwrap();
        }
        ws
    });
    for i in 0..100u8 {
        let m = c.inner.vendor.key_message([0, 0, i, 0, 0, 0, 0, 0]);
        c.send(Inject::Raw(m)).await.unwrap();
    }
    let ws = page.await.unwrap();
    until("201 messages", || {
        f.seen.lock().unwrap().messages.len() == 201
    })
    .await;
    {
        let mut s = f.seen.lock().unwrap();
        // First of all, every key up.
        assert_eq!(s.messages.remove(0), Ilo.key_message([0; 8]));
        let (ours, theirs): (Vec<_>, Vec<_>) = s.messages.iter().partition(|m| m.len() == 10);
        let order: Vec<u8> = ours.iter().map(|m| m[4]).collect();
        assert_eq!(order, (0..100).collect::<Vec<u8>>());
        let order: Vec<u8> = theirs.iter().map(|m| m[1]).collect();
        assert_eq!(order, (0..100).collect::<Vec<u8>>());
        assert!(theirs.iter().all(|m| m.len() == 50_000));
    }
    drop(ws);
    until("closed", || {
        log.lock().unwrap().last() == Some(&WebEvent::Closed(None))
    })
    .await;
    assert!(!c.connected());
    c.close().await;
    assert_eq!(f.seen.lock().unwrap().logouts, 1);
}

#[tokio::test(start_paused = true)]
async fn disconnect_lets_go_of_the_keys_stops_typing_and_then_logs_out() {
    for keys in [STEADY, PLAIN] {
        // On the simulated clock: a slow machine can't change the order.
        let mut t = tab(HALF_HOUR, true).await;
        let (c, seen) = (t.c.clone(), t.far.seen.clone());
        c.set_keys(keys).await;
        // Shift is down, and a long text is being typed.
        let shift = Ilo.key_message([2, 0, 0, 0, 0, 0, 0, 0]);
        t.page[0].send(Message::binary(shift)).await.unwrap();
        until("shift", || seen.lock().unwrap().messages.len() >= 2).await;
        let taps = hid::plan(&"x".repeat(2000), hid::Layout::Us).taps;
        let (typed, ended) = tokio::join!(
            c.type_taps(&taps, Duration::from_millis(5), |_| {}),
            async {
                tokio::time::sleep(Duration::from_millis(200)).await;
                c.end().await
            }
        );
        assert!(ended.is_ok());
        assert!(!matches!(typed, Ok(t) if t.sent == taps.len()));
        assert!(c.end().await.is_ok());
        let s = seen.lock().unwrap();
        assert_eq!(s.logouts, 1, "once");
        assert_eq!(s.messages[s.before_logout - 1], Ilo.key_message([0; 8]));
        assert_eq!(s.messages.len(), s.before_logout, "nothing after it");
    }
}

#[tokio::test]
async fn a_session_that_does_not_end_is_reported() {
    let f = fake_ilo(Behaviour {
        keeps: true,
        ..Default::default()
    })
    .await;
    let (c, _) = opened(&f).await;
    let why = format!("{:#}", c.end().await.unwrap_err());
    assert!(why.contains("500") && !why.contains(REAL_KEY), "{why}");
}

#[tokio::test]
async fn a_wrong_first_message_goes_nowhere() {
    let f = fake_ilo(Behaviour::default()).await;
    let (c, _) = opened(&f).await;
    let mut ws = socket(&c, "/wss/ircport", &c.origin()).await.unwrap();
    ws.send(Message::binary(hello(&"x".repeat(32), 0, 0)))
        .await
        .unwrap();
    assert!(!matches!(ws.next().await, Some(Ok(Message::Binary(_)))));
    assert!(f.seen.lock().unwrap().hellos.is_empty());
    c.close().await;
}

#[tokio::test]
async fn a_console_in_use_is_taken_only_when_the_user_says_so() {
    let f = fake_ilo(Behaviour {
        hello: 2,
        ..Default::default()
    })
    .await;
    let (c, log) = opened(&f).await;
    let fake = c.inner.keys.stand_in.clone();
    // The page asks to take over by itself: turned into a plain open.
    let mut ws = socket(&c, "/wss/ircport", &c.origin()).await.unwrap();
    ws.send(Message::binary(hello(&fake, 1, 0))).await.unwrap();
    assert_eq!(next(&mut ws).await[16], 2);
    assert_eq!(f.seen.lock().unwrap().hellos[0][16], 0);
    until("told in use", || {
        matches!(log.lock().unwrap().last(), Some(WebEvent::Refused(e)) if e.kind == ErrorKind::InUse)
    })
    .await;
    assert!(!c.connected());
    // The user chooses to, once.
    c.allow_take_over().unwrap();
    let mut ws = socket(&c, "/wss/ircport", &c.origin()).await.unwrap();
    ws.send(Message::binary(hello(&fake, 0, 0))).await.unwrap();
    assert_eq!(next(&mut ws).await[16], 0);
    until("connected", || c.connected()).await;
    let mut ws = socket(&c, "/wss/ircport", &c.origin()).await.unwrap();
    ws.send(Message::binary(hello(&fake, 0, 0))).await.unwrap();
    assert_eq!(next(&mut ws).await[16], 2, "good for one try");
    c.close().await;
}

#[tokio::test]
async fn failures_have_names_and_leave_no_session() {
    async fn fail(b: Behaviour, password: &str) -> (ErrorKind, usize, usize, usize) {
        let f = fake_ilo(b).await;
        let (t, _) = target(f.port, password, None);
        let e = Console::open(t).await.err().expect("must fail");
        assert!(!e.message.contains(password) && !e.message.contains(REAL_KEY));
        let s = f.seen.lock().unwrap();
        let tries = s.requests.iter().filter(|r| r.0 == "POST").count();
        (e.kind, tries, s.logins, s.logouts)
    }
    let b = Behaviour::default();
    assert_eq!(
        fail(b, "wrong-pw").await,
        (ErrorKind::WrongPassword, 1, 0, 0)
    );
    let full = Behaviour { full: true, ..b };
    assert_eq!(
        fail(full, PASSWORD).await,
        (ErrorKind::TooManySessions, 1, 0, 0)
    );
    let np = Behaviour {
        no_privilege: true,
        ..b
    };
    assert_eq!(fail(np, PASSWORD).await, (ErrorKind::NoPrivilege, 1, 1, 1));
    let off = Behaviour {
        disabled: true,
        ..b
    };
    assert_eq!(fail(off, PASSWORD).await, (ErrorKind::Disabled, 1, 1, 1));

    // A refused certificate: the password is never sent.
    let f = fake_ilo(b).await;
    let no = Arc::new(Counting(AtomicU64::new(0), false));
    let (t, _) = target(f.port, PASSWORD, Some(no));
    assert!(Console::open(t).await.is_err());
    assert!(f.seen.lock().unwrap().requests.is_empty());
}

#[tokio::test]
async fn a_changed_certificate_is_refused_mid_session() {
    struct Switch(AtomicU64, u16, u16);
    #[async_trait]
    impl Dial for Switch {
        async fn dial(&self) -> Result<(BoxStream, String)> {
            let n = self.0.fetch_add(1, Ordering::SeqCst);
            let port = if n == 0 { self.1 } else { self.2 };
            let s = tokio::net::TcpStream::connect(("127.0.0.1", port)).await?;
            Ok((Box::new(s), String::new()))
        }
    }
    let (a, b) = (
        fake_ilo(Behaviour::default()).await,
        fake_ilo(Behaviour::default()).await,
    );
    let (mut t, _) = target(a.port, PASSWORD, None);
    t.dial = Arc::new(Switch(AtomicU64::new(0), a.port, b.port));
    let c = Console::open(t).await.map_err(|e| e.message).unwrap();
    // A socket always dials: this one meets the other server.
    assert!(socket(&c, "/wss/ircport", &c.origin()).await.is_err());
    assert!(
        b.seen.lock().unwrap().requests.is_empty(),
        "no key sent to it"
    );
    c.close().await;
}

/// Everything the console code logs, at the most detailed level, during a whole session.
#[tokio::test]
async fn nothing_secret_is_logged() {
    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let sink = Sink::default();
    let s = sink.clone();
    // For the whole test binary: a scoped subscriber misses call sites other test
    // threads saw first. The keys and passwords below are only used in this file.
    tracing_subscriber::fmt()
        .with_env_filter(crate::log_filter("trace".into()))
        .with_ansi(false)
        .with_writer(move || s.clone())
        .try_init()
        .expect("no other test sets a subscriber");
    let f = fake_ilo(Behaviour::default()).await;
    let (c, _) = opened(&f).await;
    let _ws = console_socket(&c).await;
    until("connected", || c.connected()).await;
    c.type_taps(
        &hid::plan("typed-Secret", hid::Layout::Us).taps,
        Duration::ZERO,
        |_| {},
    )
    .await
    .unwrap();
    ask(&c, "GET", "/elsewhere", "", "").await;
    let (t, _) = target(f.port, "wrong-pw-1", None);
    assert!(Console::open(t).await.is_err());
    let secret = c.inner.host.split('.').next().unwrap().to_string();
    let fake = c.inner.keys.stand_in.clone();
    c.close().await;
    let out = String::from_utf8_lossy(&sink.0.lock().unwrap()).into_owned();
    assert!(out.contains("session ended"), "the log is captured");
    for s in [PASSWORD, REAL_KEY, "wrong-pw-1", &secret, &fake] {
        let line = out.lines().find(|l| l.contains(s));
        assert!(line.is_none(), "logged: {line:?}");
    }
}

#[test]
fn locations_and_policies() {
    let l = |s: &str| local_location(s, "ilo.example");
    assert_eq!(l("https://ILO.example/x?y=1").as_deref(), Some("/x?y=1"));
    assert_eq!(l("https://ilo.example:443/x").as_deref(), Some("/x"));
    assert_eq!(l("https://ilo.example").as_deref(), Some("/"));
    assert_eq!(l("login.html").as_deref(), Some("login.html"));
    assert_eq!(l("/a:b").as_deref(), Some("/a:b"));
    for bad in [
        "https://ilo.example.evil/x",
        "https://ilo.example:8443/x",
        "//evil/x",
        "\\\\evil",
        "javascript:alert(1)",
        "",
    ] {
        assert_eq!(l(bad), None, "{bad}");
    }
    assert_eq!(
        without_frame_ancestors("a b; Frame-Ancestors 'none'; c"),
        "a b; c"
    );
}

#[test]
fn stand_ins_and_swaps() {
    for n in [1, 32, 64, 100] {
        let s = stand_in(n);
        assert_eq!(s.len(), n);
        assert!(s.starts_with('c') && s.chars().all(|c| c.is_ascii_alphanumeric()));
    }
    assert_ne!(stand_in(32), stand_in(32));
    assert_eq!(swap(b"xAAyAAA", "AA", "BB").unwrap(), b"xBByBBA");
    assert_eq!(swap(b"xy", "AA", "BB"), None);
    assert_eq!(
        with_shim(b"no head"),
        format!("<script src=\"{SHIM_PATH}\"></script>no head")
    );
    assert!(with_shim(b"<header><head>x").starts_with(b"<header><head><script"));
}

// ------------------------------------------------------------------ keys, end to end
// In virtual time: a page and a server at the two ends of the relay. The server has its
// own auto-repeat (500 ms, then 30 a second), which is what types a character many times.

type Pipe = WebSocketStream<tokio::io::DuplexStream>;

struct NoWay;
#[async_trait]
impl Dial for NoWay {
    async fn dial(&self) -> Result<(BoxStream, String)> {
        bail!("no network in this test")
    }
}

fn offline(keys: KeyOptions) -> Arc<Console> {
    offline_with(keys, Arc::new(|_| {}))
}

fn offline_with(keys: KeyOptions, events: WebSink) -> Arc<Console> {
    let up = Upstream::new(
        "iLO",
        "ilo.test",
        443,
        Arc::new(NoWay),
        None,
        events.clone(),
    )
    .unwrap();
    Arc::new(Console {
        inner: Arc::new(Inner {
            vendor: Arc::new(ilo::Ilo),
            up,
            login: Login {
                token: Zeroizing::new(REAL_KEY.into()),
                location: SESSION.into(),
            },
            keys: Keys {
                real: Zeroizing::new(REAL_KEY.into()),
                stand_in: stand_in(REAL_KEY.len()),
            },
            host: "x.localhost:1".into(),
            parents: vec![],
            events,
            input: Mutex::default(),
            next_id: AtomicU64::new(1),
            key_options: Mutex::new(keys),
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
            known: true,
            allowed: AtomicBool::new(false),
        }),
        closed: tokio::sync::Mutex::new(true),
    })
}

/// What the server's operating system makes of the reports.
#[derive(Default)]
struct Os {
    down: Vec<u8>,
    typed: String,
    repeat: Option<(u8, Instant)>,
    shift: bool,
}

impl Os {
    fn letter(&mut self, key: u8) {
        let c = (b'a' + key - 4) as char;
        self.typed.push(if self.shift {
            c.to_ascii_uppercase()
        } else {
            c
        });
    }
    fn report(&mut self, r: Report) {
        self.shift = r[0] & 0x22 != 0;
        let now: Vec<u8> = r[2..].iter().copied().filter(|k| *k > 3).collect();
        for k in now
            .iter()
            .filter(|k| !self.down.contains(k))
            .copied()
            .collect::<Vec<_>>()
        {
            self.letter(k);
            self.repeat = Some((k, Instant::now() + Duration::from_millis(500)));
        }
        if self.repeat.is_some_and(|(k, _)| !now.contains(&k)) {
            self.repeat = None;
        }
        self.down = now;
    }
}

/// The far end: greets, then feeds its keyboard. `stall` = not reading in that time.
async fn far_end(mut ws: Pipe, os: Arc<Mutex<Os>>, stall: Option<(u64, u64)>) {
    let _hello = ws.next().await;
    let mut hello = vec![0u8; 24];
    hello[16] = 0;
    ws.send(Message::binary(hello)).await.unwrap();
    let start = Instant::now();
    let mut stall = stall.map(|(a, b)| {
        (
            start + Duration::from_millis(a),
            start + Duration::from_millis(b),
        )
    });
    loop {
        let again = os.lock().unwrap().repeat;
        tokio::select! {
            biased;
            _ = tokio::time::sleep_until(stall.map_or(start, |s| s.0)), if stall.is_some() => {
                let end = stall.take().unwrap().1;
                // Its keyboard goes on repeating what is down.
                while Instant::now() < end {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    let mut os = os.lock().unwrap();
                    if let Some((k, at)) = os.repeat.filter(|r| r.1 <= Instant::now()) {
                        os.letter(k);
                        os.repeat = Some((k, at + Duration::from_millis(33)));
                    }
                }
            }
            _ = tokio::time::sleep_until(again.map_or(start, |r| r.1)), if again.is_some() => {
                let (k, at) = again.unwrap();
                let mut os = os.lock().unwrap();
                os.letter(k);
                os.repeat = Some((k, at + Duration::from_millis(33)));
            }
            // A key that an earlier connection left down repeats too.
            _ = tokio::time::sleep(Duration::from_millis(50)), if again.is_none() => {}
            m = ws.next() => match m {
                Some(Ok(Message::Binary(b))) => {
                    if let Some(r) = Ilo.key_report(&b) {
                        os.lock().unwrap().report(r);
                    }
                }
                // The connection is gone. The worst case: its keyboard keeps what was down.
                _ => break,
            }
        }
    }
    loop {
        tokio::time::sleep(Duration::from_millis(10)).await;
        let mut os = os.lock().unwrap();
        // Until a newer connection's reports let go of it (`Os` is shared).
        if let Some((k, at)) = os.repeat.filter(|r| r.1 <= Instant::now()) {
            os.letter(k);
            os.repeat = Some((k, at + Duration::from_millis(33)));
        }
    }
}
use ilo::Ilo;

struct Bench {
    c: Arc<Console>,
    page: Pipe,
    os: Arc<Mutex<Os>>,
}

async fn bench(keys: KeyOptions, room: usize, stall: Option<(u64, u64)>) -> Bench {
    let c = offline(keys);
    let os: Arc<Mutex<Os>> = Arc::default();
    let page = connect(&c, &os, room, stall).await;
    Bench { c, page, os }
}

/// The page opens its console socket (again).
async fn connect(
    c: &Arc<Console>,
    os: &Arc<Mutex<Os>>,
    room: usize,
    stall: Option<(u64, u64)>,
) -> Pipe {
    let (a, b) = tokio::io::duplex(1 << 16);
    let (d, e) = tokio::io::duplex(room);
    let ws = |io, role| WebSocketStream::from_raw_socket(io, role, None);
    let mut page = ws(a, Role::Client).await;
    let (local, up, far) = (
        ws(b, Role::Server).await,
        ws(d, Role::Client).await,
        ws(e, Role::Server).await,
    );
    tokio::spawn(far_end(far, os.clone(), stall));
    let inner = c.inner.clone();
    tokio::spawn(async move { relay(&inner, SocketKind::Console, local, up).await });
    page.send(Message::binary(hello(&c.inner.keys.stand_in, 0, 0)))
        .await
        .unwrap();
    assert!(page.next().await.is_some());
    page
}

impl Bench {
    async fn keys(&mut self, mods: u8, keys: &[u8]) {
        let mut r = [0u8; 8];
        r[0] = mods;
        r[2..2 + keys.len()].copy_from_slice(keys);
        self.page
            .send(Message::binary(Ilo.key_message(r)))
            .await
            .unwrap();
    }
    async fn wait(&self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
    fn typed(&self) -> String {
        self.os.lock().unwrap().typed.clone()
    }
    fn beat(&self, seq: u64, down: bool) {
        self.c.inner.signal.send_modify(|s| {
            s.seq = seq;
            s.down = down.then(Instant::now);
        });
    }
}

const STEADY: KeyOptions = KeyOptions {
    steady: true,
    hold: keys::HOLD,
};
const PLAIN: KeyOptions = KeyOptions {
    steady: false,
    hold: keys::HOLD,
};

#[tokio::test(start_paused = true)]
async fn a_late_key_up_types_one_character_with_steady_keys_and_many_without() {
    for late in [0, 300, 1000, 3000] {
        let mut plain = 0;
        for keys in [STEADY, PLAIN] {
            let mut b = bench(keys, 1 << 16, None).await;
            b.keys(0, &[4]).await;
            b.wait(late).await;
            b.keys(0, &[]).await;
            b.wait(1000).await;
            if keys.steady {
                assert_eq!(b.typed(), "a", "key-up {late} ms late");
            } else {
                plain = b.typed().len();
            }
        }
        // The test server really does repeat: without steady keys the problem is there.
        match late {
            0 | 300 => assert_eq!(plain, 1),
            1000 => assert!((14..=18).contains(&plain), "{plain}"),
            _ => assert!((70..=80).contains(&plain), "{plain}"),
        }
    }
}

#[tokio::test(start_paused = true)]
async fn fast_typing_arrives_as_typed() {
    let mut b = bench(STEADY, 1 << 16, None).await;
    // "This s": t and h overlap, shift ends while T is down, double letters.
    for (mods, keys) in [
        (2, vec![]),
        (2, vec![23]),
        (0, vec![23]),
        (0, vec![11, 23]),
        (0, vec![11]),
        (0, vec![11, 12]),
        (0, vec![12]),
        (0, vec![12, 22]),
        (0, vec![22]),
        (0, vec![]),
        (0, vec![22]),
        (0, vec![]),
    ] {
        b.keys(mods, &keys).await;
        b.wait(2).await;
    }
    b.wait(2000).await;
    assert_eq!(b.typed(), "Thiss");
}

/// Small repeatable random numbers.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, from: u64, to: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        from + (self.0 >> 33) % (to - from)
    }
}

/// A person typing `text`, as the page's reports: (when each arrives here, report).
/// Keys overlap, the rhythm is uneven, and now and then the page or the network stalls,
/// so that reports come late and all at once, in their order.
fn by_hand(text: &str, dice: &mut Dice) -> Vec<(u64, Report)> {
    let mut events = Vec::new(); // (time, down, key)
    let mut free = [0u64; 256]; // a finger is off the key before it hits it again
    let mut t = 0;
    for c in text.bytes() {
        let key = c - b'a' + 4;
        t = (t + dice.roll(25, 220)).max(free[key as usize] + 15);
        let up = t + dice.roll(40, 190);
        free[key as usize] = up;
        events.push((t, true, key));
        events.push((up, false, key));
    }
    events.sort();
    let mut down = std::collections::BTreeSet::new();
    let mut late = 0;
    events
        .into_iter()
        .map(|(t, press, key)| {
            if press {
                down.insert(key);
            } else {
                down.remove(&key);
            }
            let mut r = [0u8; 8];
            for (slot, k) in r[2..].iter_mut().zip(&down) {
                *slot = *k;
            }
            let stall = if dice.roll(0, 12) == 0 {
                dice.roll(300, 2500)
            } else {
                0
            };
            late = late.max(t + dice.roll(1, 30) + stall);
            (late, r)
        })
        .collect()
}

#[tokio::test(start_paused = true)]
async fn typing_by_hand_over_a_bad_line_arrives_as_typed() {
    let text = "thequickbrownfoxjumpsoverthelazydogandseesbookkeepersallgrassmississippi";
    let mut garbled = 0;
    for seed in 0..20 {
        for keys in [STEADY, PLAIN] {
            let mut b = bench(keys, 1 << 16, None).await;
            let start = Instant::now();
            for (at, r) in by_hand(text, &mut Dice(seed)) {
                tokio::time::sleep_until(start + Duration::from_millis(at)).await;
                b.page
                    .send(Message::binary(Ilo.key_message(r)))
                    .await
                    .unwrap();
            }
            b.wait(3000).await;
            if keys.steady {
                assert_eq!(b.typed(), text, "typist {seed}");
            } else {
                garbled += usize::from(b.typed() != text);
            }
        }
    }
    // The same typing, passed on unchanged, does go wrong.
    assert!(garbled >= 15, "only {garbled} of 20");
}

#[tokio::test(start_paused = true)]
async fn a_key_that_is_really_held_repeats_and_stops() {
    let mut b = bench(STEADY, 1 << 16, None).await;
    b.keys(0, &[4]).await;
    for i in 0..60 {
        b.wait(50).await;
        b.beat(i + 1, true);
    }
    b.beat(1000, false);
    b.wait(50).await;
    let n = b.typed().len();
    assert!(n > 5, "{n}");
    // The page's own key-up never comes.
    b.wait(5000).await;
    assert_eq!(b.typed().len(), n);
}

#[tokio::test(start_paused = true)]
async fn a_blocked_socket_does_not_collect_repeats() {
    // Room for a few messages only, and nobody reads for 3 s while a key is held.
    let mut b = bench(STEADY, 48, Some((700, 3700))).await;
    b.keys(0, &[4]).await;
    for i in 0..60 {
        b.wait(50).await;
        b.beat(i + 1, true);
    }
    b.beat(1000, false);
    b.keys(0, &[]).await;
    b.wait(600).await;
    let before = b.typed().len();
    b.wait(3000).await;
    let after = b.typed().len();
    assert!(
        after - before <= 4,
        "{before} then {after}: a burst after the stall"
    );
    // And nothing is stuck.
    b.keys(0, &[5]).await;
    b.keys(0, &[]).await;
    b.wait(2000).await;
    assert!(b.typed().ends_with("ab"), "{}", b.typed());
}

const TOGETHER: KeyOptions = KeyOptions {
    steady: true,
    hold: Duration::ZERO,
};

/// One "a" at 100 ms, and a line that stalls at every point around it.
async fn stalls_around_a_key(keys: KeyOptions) -> Vec<(u64, u64, usize)> {
    let mut wrong = Vec::new();
    for long in [300, 1000, 3000] {
        for from in 90..=130 {
            let mut b = bench(keys, 1 << 16, Some((from, from + long))).await;
            b.wait(100).await;
            b.keys(0, &[4]).await;
            b.wait(60).await;
            b.keys(0, &[]).await;
            b.wait(5000).await;
            let n = b.typed().len();
            assert!(n >= 1, "lost: {long} ms from {from}");
            if n != 1 {
                wrong.push((long, from, n));
            }
        }
    }
    wrong
}

#[tokio::test(start_paused = true)]
async fn a_stall_repeats_a_key_only_between_its_down_and_up() {
    let wrong = stalls_around_a_key(STEADY).await;
    // The limit of a tap in two messages: 10 ms wide, and only for stalls longer than
    // the server's repeat delay.
    assert!(!wrong.is_empty(), "the test server does repeat");
    for (long, from, n) in wrong {
        assert!(long >= 1000, "{long} ms from {from}: {n}");
        assert!((100..=112).contains(&from), "{long} ms from {from}: {n}");
    }
}

#[tokio::test(start_paused = true)]
async fn together_no_stall_repeats_a_key() {
    assert_eq!(stalls_around_a_key(TOGETHER).await, []);
}

/// Typing goes on during a stall: it arrives late, once each, in order.
#[tokio::test(start_paused = true)]
async fn typing_through_a_stall_arrives_once() {
    for keys in [STEADY, TOGETHER] {
        for long in [300, 1000, 3000] {
            // Between two keys.
            let mut b = bench(keys, 1 << 16, Some((95, 95 + long))).await;
            b.wait(100).await;
            for k in 4..24 {
                b.keys(0, &[k]).await;
                b.wait(60).await;
                b.keys(0, &[]).await;
                b.wait(60).await;
            }
            b.wait(5000).await;
            assert_eq!(b.typed(), "abcdefghijklmnopqrst", "{long} ms, {keys:?}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_key_that_is_down_when_the_page_goes_is_let_go() {
    for keys in [STEADY, TOGETHER, PLAIN] {
        // At every point of the press: the page reloads or its socket closes.
        for after in [0, 1, 5, 9, 11, 30, 400] {
            for closed in [true, false] {
                let mut b = bench(keys, 1 << 16, None).await;
                b.keys(2, &[4]).await;
                b.wait(after).await;
                let old = std::mem::replace(&mut b.page, dummy().await);
                if closed {
                    let mut old = old;
                    let _ = old.close(None).await;
                } else {
                    drop(old);
                }
                b.wait(3000).await;
                let n = b.typed().len();
                assert!(n <= 1, "{n} after {after} ms, {keys:?}");
                let os = b.os.lock().unwrap();
                assert!(os.down.is_empty() && !os.shift, "still down, {keys:?}");
            }
        }
    }
}

/// The server's end of the socket broke, so nothing could be said on it: the next
/// socket starts by letting go.
#[tokio::test(start_paused = true)]
async fn a_new_socket_lets_go_first_and_replays_nothing() {
    for keys in [STEADY, PLAIN] {
        let mut b = bench(keys, 1 << 16, None).await;
        {
            // What the lost connection left behind on the server.
            let mut os = b.os.lock().unwrap();
            os.shift = true;
            os.report([2, 0, 4, 0, 0, 0, 0, 0]);
        }
        b.wait(200).await;
        b.page = connect(&b.c, &b.os, 1 << 16, None).await;
        b.wait(3000).await;
        assert_eq!(b.typed(), "A", "{keys:?}");
        b.keys(0, &[5]).await;
        b.wait(30).await;
        b.keys(0, &[]).await;
        b.wait(1000).await;
        assert_eq!(b.typed(), "Ab", "{keys:?}");
    }
}

/// Charon's repeats of a held key end with the socket, even if the browser goes on
/// saying that the key is down.
#[tokio::test(start_paused = true)]
async fn repeats_do_not_survive_a_reconnect() {
    let mut b = bench(STEADY, 1 << 16, None).await;
    b.keys(0, &[4]).await;
    for i in 0..20 {
        b.wait(50).await;
        b.beat(i + 1, true);
    }
    let before = b.typed().len();
    assert!(before >= 2, "it repeats: {before}");
    b.page = connect(&b.c, &b.os, 1 << 16, None).await;
    for i in 20..80 {
        b.wait(50).await;
        b.beat(i + 1, true);
    }
    assert!(b.typed().len() <= before + 1, "{before}, {}", b.typed());
}

/// HPE's page sends a release of its own 2 s after it opens.
#[tokio::test(start_paused = true)]
async fn the_pages_own_release_gets_through() {
    let mut b = bench(STEADY, 1 << 16, None).await;
    b.wait(50).await;
    b.os.lock().unwrap().report([0, 0, 4, 0, 0, 0, 0, 0]);
    b.keys(0, &[]).await;
    b.wait(3000).await;
    assert_eq!(b.typed(), "a");
}

/// What the connection list hears: times, and never which keys.
#[tokio::test(start_paused = true)]
async fn the_connection_list_hears_of_trouble() {
    let notes: Arc<Mutex<Vec<Note>>> = Arc::default();
    let n = notes.clone();
    let c = offline_with(
        STEADY,
        Arc::new(move |e| {
            if let WebEvent::Note(x) = e {
                n.lock().unwrap().push(x);
            }
        }),
    );
    let os: Arc<Mutex<Os>> = Arc::default();
    let page = connect(&c, &os, 1 << 16, None).await;
    let mut b = Bench { c, page, os };
    let take = || std::mem::take(&mut *notes.lock().unwrap());
    let up = |b: &Bench| {
        b.c.inner
            .signal
            .send_modify(|s| (s.seq, s.down, s.up) = (s.seq + 1, None, Some(Instant::now())))
    };
    // Ordinary typing: nothing to say.
    for k in 4..10 {
        b.keys(0, &[k]).await;
        b.wait(80).await;
        up(&b);
        b.keys(0, &[]).await;
        b.wait(40).await;
    }
    assert_eq!(take(), []);
    // The browser's key-up is 900 ms ahead of the page's.
    b.keys(0, &[4]).await;
    b.wait(80).await;
    up(&b);
    b.wait(900).await;
    b.keys(0, &[]).await;
    b.wait(50).await;
    assert_eq!(take(), [Note::LateKeyUp(900)]);
    // The page never passes it on.
    b.keys(0, &[4]).await;
    b.wait(80).await;
    up(&b);
    b.wait(4000).await;
    b.keys(0, &[4, 5]).await;
    b.wait(50).await;
    assert_eq!(take(), [Note::LostKeyUp]);
    // It goes away with shift down.
    b.keys(0, &[]).await;
    b.keys(2, &[]).await;
    b.wait(50).await;
    drop(std::mem::replace(&mut b.page, dummy().await));
    b.wait(50).await;
    assert!(take().contains(&Note::Released));

    // A line that takes nothing for 2 s.
    b.page = connect(&b.c, &b.os, 48, Some((100, 2100))).await;
    b.wait(150).await;
    for k in 4..12 {
        b.keys(0, &[k]).await;
        b.keys(0, &[]).await;
        b.wait(30).await;
    }
    b.wait(4000).await;
    let stalls: Vec<_> = take();
    assert!(
        stalls
            .iter()
            .any(|n| matches!(n, Note::Stall(ms) if (1500..2100).contains(ms))),
        "{stalls:?}"
    );
}

/// Every write that reaches the TLS layer is one record.
struct Writes(tokio::io::DuplexStream, Arc<Mutex<Vec<usize>>>);
impl tokio::io::AsyncRead for Writes {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_read(cx, buf)
    }
}
impl tokio::io::AsyncWrite for Writes {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        b: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.1.lock().unwrap().push(b.len());
        std::pin::Pin::new(&mut self.0).poll_write(cx, b)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[tokio::test(start_paused = true)]
async fn together_is_one_write() {
    // A client's frame: 2 + 4 bytes of head, 10 of message.
    for (keys, expected) in [(TOGETHER, vec![32]), (STEADY, vec![16, 16])] {
        let c = offline(keys);
        let (a, b) = tokio::io::duplex(1 << 16);
        let (d, e) = tokio::io::duplex(1 << 16);
        let writes: Arc<Mutex<Vec<usize>>> = Arc::default();
        let mut page = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
        let local = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
        let up =
            WebSocketStream::from_raw_socket(Writes(d, writes.clone()), Role::Client, None).await;
        let far = WebSocketStream::from_raw_socket(e, Role::Server, None).await;
        tokio::spawn(far_end(far, Arc::default(), None));
        let inner = c.inner.clone();
        tokio::spawn(async move { relay(&inner, SocketKind::Console, local, up).await });
        page.send(Message::binary(hello(&c.inner.keys.stand_in, 0, 0)))
            .await
            .unwrap();
        page.next().await.unwrap().unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        writes.lock().unwrap().clear();
        let press = Ilo.key_message([0, 0, 4, 0, 0, 0, 0, 0]);
        page.send(Message::binary(press)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(*writes.lock().unwrap(), expected);
    }
}

async fn dummy() -> Pipe {
    WebSocketStream::from_raw_socket(tokio::io::duplex(64).0, Role::Client, None).await
}

#[tokio::test(start_paused = true)]
async fn text_is_typed_in_order_and_cancel_lets_go() {
    let mut b = bench(STEADY, 1 << 16, None).await;
    let taps = hid::plan("HelloWorldaabbCC", hid::Layout::Us).taps;
    let seen = Mutex::new(0);
    // The user types meanwhile: held back.
    b.keys(0, &[29]).await;
    b.wait(50).await;
    let started = Instant::now();
    let c = b.c.clone();
    let (r, ()) = tokio::join!(
        c.type_taps(&taps, Duration::from_millis(15), |n| *seen
            .lock()
            .unwrap() = n),
        async {
            b.wait(40).await;
            b.keys(0, &[28]).await;
            b.wait(40).await;
            b.keys(0, &[]).await;
        }
    );
    assert_eq!(
        r.unwrap(),
        Typed {
            sent: 16,
            cancelled: false
        }
    );
    assert_eq!(*seen.lock().unwrap(), 16);
    assert!(started.elapsed() < Duration::from_millis(16 * 30));
    b.wait(1000).await;
    assert_eq!(b.typed(), "zHelloWorldaabbCC");

    let long = hid::plan(&"x".repeat(1000), hid::Layout::Us).taps;
    let (r, second) = tokio::join!(
        c.type_taps(&long, Duration::from_millis(15), |_| {}),
        async {
            b.wait(500).await;
            let second = c.type_taps(&long, Duration::ZERO, |_| {}).await;
            c.stop_keys().await;
            second
        }
    );
    assert!(second.is_err(), "one text at a time");
    let r = r.unwrap();
    assert!(r.cancelled && r.sent < 30, "{r:?}");
    b.wait(3000).await;
    let n = b.typed().matches('x').count();
    assert!(
        n == r.sent || n == r.sent + 1,
        "{n} of {r:?}, and no repeats"
    );
    // The user can type again.
    b.keys(0, &[4]).await;
    b.keys(0, &[]).await;
    b.wait(1000).await;
    assert!(b.typed().ends_with("xa"));
}

#[tokio::test(start_paused = true)]
async fn typing_ends_with_an_error_when_the_console_goes() {
    let b = bench(STEADY, 1 << 16, None).await;
    let taps = hid::plan(&"x".repeat(1000), hid::Layout::Us).taps;
    let c = b.c.clone();
    let (r, ()) = tokio::join!(
        c.type_taps(&taps, Duration::from_millis(15), |_| {}),
        async {
            b.wait(300).await;
            drop(b);
        }
    );
    let e = format!("{:#}", r.unwrap_err());
    assert!(e.contains("stopped after") && !e.contains('x'), "{e}");
}

#[tokio::test]
async fn key_signals_need_the_pages_origin() {
    let f = fake_ilo(Behaviour::default()).await;
    let (c, _) = opened(&f).await;
    let ours = format!("Origin: {}\r\n", c.origin());
    let status = |r: (String, Vec<u8>)| r.0.split(' ').nth(1).unwrap().to_string();
    assert_eq!(status(ask(&c, "POST", KEYS_PATH, "", "h1").await), "403");
    assert_eq!(status(ask(&c, "GET", KEYS_PATH, &ours, "").await), "403");
    for bad in ["", "h", "x1", "hx", "\u{e9}1"] {
        assert_eq!(
            status(ask(&c, "POST", KEYS_PATH, &ours, bad).await),
            "400",
            "{bad}"
        );
    }
    assert_eq!(status(ask(&c, "POST", KEYS_PATH, &ours, "h5").await), "204");
    assert!(c.inner.signal.borrow().down.is_some());
    ask(&c, "POST", KEYS_PATH, &ours, "u7").await;
    ask(&c, "POST", KEYS_PATH, &ours, "h6").await;
    assert!(c.inner.signal.borrow().down.is_none(), "overtaken");
    ask(&c, "POST", KEYS_PATH, &ours, "b8").await;
    assert_eq!(c.inner.signal.borrow().blurs, 1);
    let s = f.seen.lock().unwrap();
    assert!(
        !s.requests.iter().any(|r| r.1.contains(".charon")),
        "stays here"
    );
}

/// The page script in a real browser, by hand: prints an address to open. The made-up
/// page treats keys the way the iLO's does (see docs/TESTING.md). `/typed` says what the
/// made-up server typed, with its own auto-repeat; `?off` turns steady keys off. Ends
/// after 10 minutes. `CHARON_TEST_CASE` = seven, login, moved, webgl2 or nopage: an iLO
/// Charon doesn't know, with that page. `/events` has what the tab would be told.
///
///     cargo test --lib page_in_a_browser -- --ignored --nocapture
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a browser"]
async fn page_in_a_browser() {
    let case = std::env::var("CHARON_TEST_CASE").unwrap_or_default();
    let f = fake_ilo(Behaviour {
        live: true,
        kind: if case.is_empty() { "iLO 5" } else { "iLO 7" },
        page: (case == "nopage").then_some((404, "text/html")),
        ..Default::default()
    })
    .await;
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let home = format!("http://localhost:{}", l.local_addr().unwrap().port());
    let (mut t, log) = target_all(f.port, PASSWORD, None);
    t.parents = vec![home.clone()];
    // Another page to show it in, such as a development server's.
    t.parents.extend(std::env::var("CHARON_TEST_PARENT"));
    let shown = t.parents.last().cloned();
    let c = Console::open(t).await.map_err(|e| e.message).unwrap();
    println!("OPEN {home}/ (page {} in {shown:?})", c.url());
    let os: Arc<Mutex<Os>> = Arc::default();
    let (seen, o) = (f.seen.clone(), os.clone());
    tokio::spawn(async move {
        let mut at = 0;
        loop {
            tokio::time::sleep(Duration::from_millis(2)).await;
            let new = seen.lock().unwrap().messages[at..].to_vec();
            at += new.len();
            let mut os = o.lock().unwrap();
            for r in new.iter().filter_map(|m| Ilo.key_report(m)) {
                os.report(r);
            }
            if let Some((k, when)) = os.repeat.filter(|r| r.1 <= Instant::now()) {
                os.letter(k);
                os.repeat = Some((k, when + Duration::from_millis(33)));
            }
        }
    });
    let serve = async {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = head.split(' ').nth(1).unwrap_or("/");
            let (ty, body) = if path.starts_with("/typed") {
                let messages = f.seen.lock().unwrap().messages.clone();
                let typed = os.lock().unwrap().typed.clone();
                let last: Vec<_> = messages.iter().rev().take(6).rev().collect();
                let v =
                    serde_json::json!({ "typed": typed, "last": last, "count": messages.len() });
                ("application/json", v.to_string())
            } else if path.starts_with("/events") {
                // For a real tab in the browser: what the proxy tells it.
                let all: Vec<_> = log
                    .lock()
                    .unwrap()
                    .iter()
                    .map(crate::desktop::open::console_payload)
                    .collect();
                ("application/json", serde_json::json!(all).to_string())
            } else if path.starts_with("/allow") || path.starts_with("/press") {
                let tap = hid::plan("a", hid::Layout::Us).taps[0];
                let r = match path.starts_with("/allow") {
                    true => c.allow_input(),
                    false => c.press(tap).await,
                };
                (
                    "application/json",
                    serde_json::json!(r.err().map(|e| e.to_string())).to_string(),
                )
            } else if path.starts_with("/signout") {
                c.close().await;
                ("application/json", "null".into())
            } else {
                if path == "/?off" {
                    c.set_keys(PLAIN).await;
                }
                let html = format!(
                    "<title>Charon test</title><body><button>outside</button><br>\
                     <iframe id=f src=\"{}\" width=700 height=450 \
                     sandbox=\"allow-scripts allow-same-origin allow-forms\"></iframe><script>\
                     window.got=[];const o={:?};onmessage=e=>{{if(e.source===f.contentWindow&&e.origin===o)got.push(e.data)}};\
                     window.say=(m)=>f.contentWindow.postMessage(m,o)</script>",
                    c.url(),
                    c.origin()
                );
                ("text/html", html)
            };
            let r = format!("HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            let _ = s.write_all(r.as_bytes()).await;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(600), serve).await;
    c.close().await;
}

// ------------------------------------------------------------------ steps and view-only

/// The steps so far: name, reason, HTTP status.
fn steps_of(log: &Events) -> Vec<(&'static str, Option<&'static str>, Option<u16>)> {
    let log = log.lock().unwrap();
    log.iter()
        .filter_map(|e| match e {
            WebEvent::Step(s) => Some((s.step.as_str(), s.why.map(Why::as_str), s.http)),
            _ => None,
        })
        .collect()
}

fn refusals(log: &Events) -> Vec<ErrorKind> {
    let log = log.lock().unwrap();
    log.iter()
        .filter_map(|e| match e {
            WebEvent::Refused(e) => Some(e.kind),
            _ => None,
        })
        .collect()
}

async fn opened_all(b: Behaviour) -> (FakeIlo, Arc<Console>, Events) {
    let f = fake_ilo(b).await;
    let (t, log) = target_all(f.port, PASSWORD, None);
    let c = Console::open(t).await.map_err(|e| e.message).unwrap();
    (f, c, log)
}

const SEVEN: Behaviour = Behaviour {
    no_privilege: false,
    disabled: false,
    full: false,
    keeps: false,
    hello: 0,
    live: false,
    kind: "iLO 7",
    start: 0,
    page: None,
    decoder: None,
    no_socket: 0,
    short: 0,
    limit: 0,
};

#[tokio::test]
async fn every_step_of_a_good_connection_is_told_in_order() {
    let (f, c, log) = opened_all(Behaviour::default()).await;
    ask(&c, "GET", "/irc.html", "", "").await;
    ask(&c, "GET", "/js/worker_decoder.js", "", "").await;
    let _ws = console_socket(&c).await;
    until("connected", || c.connected()).await;
    c.close().await;
    assert_eq!(
        steps_of(&log),
        [
            ("tls", None, None),
            ("certificate", None, None),
            ("generation", None, Some(200)),
            ("sign_in", None, Some(201)),
            ("page", None, Some(200)),
            ("scripts", None, Some(200)),
            ("socket", None, Some(101)),
            ("first_message", None, None),
            ("sign_out", None, Some(200)),
        ]
    );
    let s = f.seen.lock().unwrap();
    // The start page is read before the sign-in, without any login.
    assert_eq!(s.requests[0].1, "/redfish/v1/");
    assert!(!s.requests[0].2.contains_key("x-auth-token"));
    assert!(!s.requests[0].2.contains_key("cookie"));
    // Nothing about the server but its generation and firmware goes to the tab.
    let all = format!("{:?}", log.lock().unwrap());
    assert!(all.contains("iLO 5") && all.contains("1.23"));
    for no in ["secret-host", "127.0.0.1", REAL_KEY, PASSWORD, "admin"] {
        assert!(!all.contains(no), "{no}: {all}");
    }
}

#[tokio::test]
async fn failures_before_the_page_name_their_step() {
    // Nobody there.
    let (mut t, log) = target_all(1, PASSWORD, None);
    t.dial = Arc::new(NoWay);
    assert!(Console::open(t).await.is_err());
    assert_eq!(steps_of(&log), [("tls", Some("no_connection"), None)]);
    // Something that speaks no TLS.
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let _ = s.write_all(b"220 hello\r\n").await;
    });
    let (t, log) = target_all(port, PASSWORD, None);
    assert!(Console::open(t).await.is_err());
    assert_eq!(steps_of(&log), [("tls", Some("tls_failed"), None)]);

    let f = fake_ilo(SEVEN).await;
    let no = Arc::new(Counting(AtomicU64::new(0), false));
    let (t, log) = target_all(f.port, PASSWORD, Some(no));
    assert!(Console::open(t).await.is_err());
    assert_eq!(
        steps_of(&log).last(),
        Some(&("certificate", Some("certificate_refused"), None))
    );
    assert!(f.seen.lock().unwrap().requests.is_empty());

    let (t, log) = target_all(f.port, "wrong-pw", None);
    assert!(Console::open(t).await.is_err());
    assert_eq!(
        steps_of(&log).last(),
        Some(&("sign_in", Some("wrong_password"), Some(400)))
    );
    let f = fake_ilo(Behaviour {
        no_privilege: true,
        ..SEVEN
    })
    .await;
    let (t, log) = target_all(f.port, PASSWORD, None);
    assert!(Console::open(t).await.is_err());
    let s = steps_of(&log);
    assert!(s.contains(&("sign_in", Some("no_privilege"), None)));
    assert_eq!(s.last(), Some(&("sign_out", None, Some(200))));
}

#[tokio::test]
async fn a_page_that_is_not_there_is_told_at_once() {
    for kind in ["iLO 5", "iLO 7"] {
        for (page, why) in [
            ((404, "text/html"), "page_not_found"),
            ((302, "text/html"), "redirected"),
            ((200, "application/json"), "not_a_page"),
            ((503, "text/html"), "http_error"),
        ] {
            let (_f, c, log) = opened_all(Behaviour {
                page: Some(page),
                kind,
                ..Default::default()
            })
            .await;
            ask(&c, "GET", "/irc.html", "", "").await;
            assert_eq!(
                steps_of(&log).last(),
                Some(&("page", Some(why), Some(page.0)))
            );
            assert_eq!(refusals(&log), [ErrorKind::PageFailed], "{why}");
            c.close().await;
        }
    }
}

#[tokio::test]
async fn a_missing_decoder_or_socket_is_told() {
    for (kind, ends) in [("iLO 5", 0), ("iLO 7", 1)] {
        let (_f, c, log) = opened_all(Behaviour {
            decoder: Some(404),
            kind,
            ..Default::default()
        })
        .await;
        ask(&c, "GET", "/js/worker_decoder.js", "", "").await;
        let last = steps_of(&log).last().copied();
        assert_eq!(
            last,
            Some(("scripts", Some("decoder_not_found"), Some(404)))
        );
        assert_eq!(refusals(&log).len(), ends, "{kind}");
        c.close().await;
    }
    let (_f, c, log) = opened_all(SEVEN).await;
    let worker = "Sec-Fetch-Dest: worker\r\n";
    ask(&c, "GET", "/js/other_worker.js", worker, "").await;
    let last = steps_of(&log).last().copied();
    assert_eq!(last, Some(("scripts", Some("decoder_other_name"), None)));
    assert!(socket(&c, "/wss/other", &c.origin()).await.is_err());
    let last = steps_of(&log).last().copied();
    assert_eq!(last, Some(("socket", Some("other_socket"), None)));
    c.close().await;

    let (_f, c, log) = opened_all(Behaviour {
        no_socket: 403,
        ..SEVEN
    })
    .await;
    assert!(socket(&c, "/wss/ircport", &c.origin()).await.is_err());
    let last = steps_of(&log).last().copied();
    assert_eq!(last, Some(("socket", Some("socket_refused"), Some(403))));
    until("told", || refusals(&log).len() == 1).await;
    c.close().await;
}

#[tokio::test]
async fn an_unknown_first_message_is_never_sent() {
    let (f, c, log) = opened_all(SEVEN).await;
    let fake = c.inner.keys.stand_in.clone();
    let good = hello(&fake, 0, 0);
    let mut moved = vec![0u8; 54];
    moved[18] = 0;
    moved[20..52].copy_from_slice(fake.as_bytes());
    let mut extra = good.clone();
    extra[3] = 7;
    let longer = [good.clone(), vec![0; 10]].concat();
    for m in [moved, extra, longer, b"{\"hello\":1}".to_vec()] {
        let mut ws = socket(&c, "/wss/ircport", &c.origin()).await.unwrap();
        log.lock().unwrap().clear();
        let len = m.len();
        ws.send(Message::binary(m)).await.unwrap();
        assert!(!matches!(ws.next().await, Some(Ok(Message::Binary(_)))));
        until("told", || !refusals(&log).is_empty()).await;
        assert_eq!(refusals(&log), [ErrorKind::OtherFormat]);
        let told = log.lock().unwrap().iter().any(|e| {
            matches!(e, WebEvent::Step(s) if s.why == Some(Why::OtherFormat)
                && s.message == Some((steps::From::Page, len)))
        });
        assert!(told, "its length and direction");
    }
    {
        let s = f.seen.lock().unwrap();
        assert!(s.hellos.is_empty() && s.messages.is_empty(), "not one byte");
    }
    c.close().await;
    // The iLO's first answer is unknown.
    let (f, c, log) = opened_all(Behaviour { short: 9, ..SEVEN }).await;
    let mut ws = socket(&c, "/wss/ircport", &c.origin()).await.unwrap();
    let h = hello(&c.inner.keys.stand_in, 0, 0);
    ws.send(Message::binary(h)).await.unwrap();
    until("told", || !refusals(&log).is_empty()).await;
    let told = log
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, WebEvent::Step(s) if s.message == Some((steps::From::Server, 9))));
    assert!(told && !c.connected());
    c.close().await;
    let s = f.seen.lock().unwrap();
    assert!(s.messages.is_empty());
    assert_eq!(s.logouts, 1);
}

#[tokio::test]
async fn an_unknown_generation_gets_no_input_until_the_user_allows_it() {
    let odd = Behaviour {
        kind: "iLO 6 Turbo",
        ..SEVEN
    };
    let silent = Behaviour {
        start: 404,
        ..SEVEN
    };
    for b in [SEVEN, odd, silent] {
        let (f, c, log) = opened_all(b).await;
        assert!(c.allow_input().is_err(), "nothing to allow yet");
        let mut ws = console_socket(&c).await;
        until("connected", || c.connected()).await;

        // The page's keys, mouse and power button, and any text.
        let power = vec![0, 0, 1, 0];
        let mouse = Ilo.mouse_message(&Mouse {
            x: 1,
            y: 1,
            width: 9,
            height: 9,
            buttons: 1,
            wheel: 0,
        });
        for m in [Ilo.key_message([0, 0, 4, 0, 0, 0, 0, 0]), mouse, power] {
            ws.send(Message::binary(m.clone())).await.unwrap();
            ws.send(Message::binary(m)).await.unwrap();
        }
        ws.send(Message::text("words")).await.unwrap();
        // Charon's own: Send text, an agent's key and mouse.
        let tap = hid::plan("a", hid::Layout::Us).taps[0];
        let m = Mouse {
            x: 1,
            y: 1,
            width: 9,
            height: 9,
            buttons: 0,
            wheel: 0,
        };
        for e in [
            c.press(tap).await.unwrap_err(),
            c.mouse(&m).await.unwrap_err(),
            c.type_taps(&[tap], Duration::ZERO, |_| {})
                .await
                .unwrap_err(),
        ] {
            assert!(e.to_string().contains("view-only"), "{e}");
        }
        assert!(c.allow_take_over().is_err());
        // The page's requests that would change something, and virtual media.
        let reset = "/redfish/v1/Systems/1/Actions/ComputerSystem.Reset/";
        for (method, path, ok) in [
            ("POST", reset, false),
            ("PATCH", "/echo", false),
            ("GET", "/echo", true),
        ] {
            let (head, _) = ask(&c, method, path, "", "{}").await;
            assert_eq!(head.starts_with("http/1.1 200"), ok, "{path}: {head}");
        }
        assert!(socket(&c, "/wss/vmport", &c.origin()).await.is_err());
        // What the picture needs goes through; it also shows the rest has been dealt with.
        ws.send(Message::binary(vec![12u8, 0])).await.unwrap();
        until("the acknowledgement", || {
            !f.seen.lock().unwrap().messages.is_empty()
        })
        .await;
        assert_eq!(f.seen.lock().unwrap().messages, [vec![12u8, 0]]);
        let held: Vec<_> = log
            .lock()
            .unwrap()
            .iter()
            .filter_map(|e| match e {
                WebEvent::Note(Note::Held(n)) => Some(*n),
                _ => None,
            })
            .collect();
        assert_eq!(held, [10, 4, 5], "each length once");

        // Allowed: like any other.
        c.allow_input().unwrap();
        c.press(tap).await.unwrap();
        until("the key and its up", || {
            f.seen.lock().unwrap().messages.len() == 3
        })
        .await;
        // Another socket on the same login starts view-only again.
        let mut ws = console_socket(&c).await;
        until("view-only again", || !c.inner.input_ok()).await;
        let n = f.seen.lock().unwrap().messages.len();
        ws.send(Message::binary(Ilo.key_message([0; 8])))
            .await
            .unwrap();
        ws.send(Message::binary(vec![5u8, 0])).await.unwrap();
        until("the refresh", || {
            f.seen.lock().unwrap().messages.last() == Some(&vec![5u8, 0])
        })
        .await;
        // (The first socket may still let go of its keys when it ends.)
        let new = f.seen.lock().unwrap().messages[n..].to_vec();
        assert!(new.iter().all(|m| Ilo.key_report(m).is_none()), "{new:?}");
        c.close().await;
        assert_eq!(f.seen.lock().unwrap().logouts, 1);
    }
}

#[tokio::test]
async fn an_unwatched_view_only_console_sends_nothing_at_its_ends() {
    let (f, c, _) = opened_all(SEVEN).await;
    let ws = console_socket(&c).await;
    until("connected", || c.connected()).await;
    drop(ws);
    until("gone", || !c.connected()).await;
    let _ws = console_socket(&c).await;
    until("connected", || c.connected()).await;
    c.stop_keys().await;
    c.close().await;
    let s = f.seen.lock().unwrap();
    assert_eq!(s.hellos.len(), 2);
    assert!(
        s.messages.is_empty(),
        "no \"all keys up\": {:?}",
        s.messages
    );
}

#[tokio::test]
async fn an_unknown_console_in_use_is_never_taken() {
    let (f, c, log) = opened_all(Behaviour { hello: 2, ..SEVEN }).await;
    let fake = c.inner.keys.stand_in.clone();
    assert!(c.allow_take_over().is_err());
    // Whatever happened to the switch, and whatever the page asks for.
    c.inner.take_over.store(true, Ordering::SeqCst);
    let mut ws = socket(&c, "/wss/ircport", &c.origin()).await.unwrap();
    ws.send(Message::binary(hello(&fake, 1, 0))).await.unwrap();
    until("told", || refusals(&log) == [ErrorKind::InUse]).await;
    assert_eq!(f.seen.lock().unwrap().hellos[0][16], 0, "a plain open");
    c.close().await;
}

// ------------------------------------------------------------------ staying signed in

/// A made-up iLO without a network, so hours pass at once on the paused clock.
struct Far {
    tls: tokio_rustls::TlsAcceptor,
    seen: Arc<Mutex<Seen>>,
    b: Behaviour,
    /// Connections made; `down` = none is possible.
    dials: AtomicU64,
    down: AtomicBool,
}

struct FarDial(Arc<Far>);
#[async_trait]
impl Dial for FarDial {
    async fn dial(&self) -> Result<(BoxStream, String)> {
        let f = &self.0;
        f.dials.fetch_add(1, Ordering::SeqCst);
        ensure!(!f.down.load(Ordering::SeqCst), "no way there");
        let (a, z) = tokio::io::duplex(1 << 16);
        tokio::spawn(serve(z, f.tls.clone(), f.seen.clone(), f.b));
        Ok((Box::new(a), String::new()))
    }
}

struct Tab {
    far: Arc<Far>,
    c: Arc<Console>,
    log: Events,
    /// The page's sockets: picture and input, then notices.
    page: Vec<Pipe>,
}

const MINUTE: Duration = Duration::from_secs(60);
const HALF_HOUR: Behaviour = Behaviour {
    kind: "",
    limit: 30,
    ..SEVEN
};

/// A socket of the page's, through the relay as `upgrade` does it.
async fn page_socket(c: &Arc<Console>, channel: u8) -> Pipe {
    let (a, z) = tokio::io::duplex(1 << 16);
    let mut page = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
    let local = WebSocketStream::from_raw_socket(z, Role::Server, None).await;
    let i = c.inner.clone();
    let cookie = i.vendor.cookie(&i.keys.real);
    let up = i.up.socket("/wss/ircport", &cookie).await.unwrap();
    tokio::spawn(async move {
        tokio::select! {
            _ = relay(&i, SocketKind::Console, local, up) => {}
            _ = stopped(i.stop.subscribe()) => {}
        }
    });
    let first = hello(&c.inner.keys.stand_in, 0, channel);
    page.send(Message::binary(first)).await.unwrap();
    page.next().await.unwrap().unwrap();
    page
}

async fn signed_in(b: Behaviour, keep: bool) -> Tab {
    let far = Arc::new(Far {
        tls: tls_server(),
        seen: Arc::default(),
        b,
        dials: AtomicU64::new(0),
        down: AtomicBool::new(false),
    });
    let (mut t, log) = target(1, PASSWORD, None);
    t.dial = Arc::new(FarDial(far.clone()));
    let every = t.vendor.keep_alive().filter(|_| keep);
    let c = Console::open_keeping(t, every).await;
    let c = c.map_err(|e| e.message).unwrap();
    let page = vec![];
    Tab { far, c, log, page }
}

async fn tab(b: Behaviour, keep: bool) -> Tab {
    let mut t = signed_in(b, keep).await;
    t.page = vec![page_socket(&t.c, 0).await, page_socket(&t.c, 1).await];
    assert!(t.c.connected());
    t
}

impl Tab {
    fn seen(&self) -> std::sync::MutexGuard<'_, Seen> {
        self.far.seen.lock().unwrap()
    }
    /// How the console ended, if it did.
    fn ends(&self) -> Vec<Option<ErrorKind>> {
        let log = self.log.lock().unwrap();
        log.iter()
            .filter_map(|e| match e {
                WebEvent::Closed(e) => Some(e.as_ref().map(|e| e.kind)),
                _ => None,
            })
            .collect()
    }
}

/// The page sends nothing in all that time, as one in a hidden tab does.
#[tokio::test(start_paused = true)]
async fn an_open_console_stays_signed_in_for_hours() {
    let t = tab(HALF_HOUR, true).await;
    tokio::time::sleep(6 * 60 * MINUTE).await;
    assert!(t.c.connected());
    assert_eq!(t.ends(), []);
    let reads = t.seen().reads();
    // Each one by the connection's own way there (a jump host, say).
    assert!(t.far.dials.load(Ordering::SeqCst) as usize > reads);
    assert!((85..=92).contains(&reads), "every 4 minutes: {reads}");
    {
        let s = t.seen();
        assert_eq!((s.logins, s.logouts), (1, 0));
        // Small reads of its own session only, with the key where it belongs.
        for r in s.requests.iter().filter(|r| r.1 == SESSION) {
            assert_eq!((r.0.as_str(), r.3.len()), ("GET", 0));
            assert_eq!(r.2["x-auth-token"], REAL_KEY);
        }
    }
    t.c.close().await;
    assert_eq!(t.seen().logouts, 1);
}

#[tokio::test(start_paused = true)]
async fn without_the_reads_the_ilo_ends_it_after_half_an_hour() {
    let t = tab(HALF_HOUR, false).await;
    tokio::time::sleep(29 * MINUTE).await;
    assert!(t.c.connected());
    tokio::time::sleep(2 * MINUTE).await;
    assert!(!t.c.connected());
    assert_eq!(t.ends(), [Some(ErrorKind::SessionEnded)]);
}

#[tokio::test(start_paused = true)]
async fn three_consoles_keep_their_own_sign_ins() {
    let mut all = Vec::new();
    for _ in 0..3 {
        all.push(tab(HALF_HOUR, true).await);
        tokio::time::sleep(MINUTE).await;
    }
    tokio::time::sleep(60 * MINUTE).await;
    all[1].c.close().await;
    let reads = all[1].seen().reads();
    tokio::time::sleep(120 * MINUTE).await;
    for i in [0, 2] {
        assert!(all[i].c.connected());
        assert!(all[i].seen().reads() > 40);
    }
    let s = all[1].seen();
    assert_eq!((s.reads(), s.logouts), (reads, 1));
}

#[tokio::test(start_paused = true)]
async fn nothing_is_read_after_the_end_or_without_a_console() {
    // Disconnect, closing the tab and quitting all come to `end`; a dropped one stops too.
    for drop_it in [false, true] {
        let Tab { far, c, page, .. } = tab(HALF_HOUR, true).await;
        tokio::time::sleep(10 * MINUTE).await;
        if !drop_it {
            c.end().await.unwrap();
        }
        drop((c, page));
        let asked = far.seen.lock().unwrap().requests.len();
        let dials = far.dials.load(Ordering::SeqCst);
        tokio::time::sleep(60 * MINUTE).await;
        assert_eq!(far.seen.lock().unwrap().requests.len(), asked);
        assert_eq!(far.dials.load(Ordering::SeqCst), dials);
    }
    // Signed in, but the page never opened its console: left to run out.
    let t = signed_in(HALF_HOUR, true).await;
    let before = t.seen().requests.len();
    tokio::time::sleep(60 * MINUTE).await;
    assert_eq!(t.seen().requests.len(), before);
}

#[tokio::test(start_paused = true)]
async fn the_page_connecting_again_does_not_interrupt_it() {
    let mut t = tab(HALF_HOUR, true).await;
    for _ in 0..12 {
        tokio::time::sleep(10 * MINUTE).await;
        t.page.clear();
        tokio::time::sleep(MINUTE).await;
        t.page = vec![page_socket(&t.c, 0).await, page_socket(&t.c, 1).await];
    }
    assert!(t.c.connected());
    assert_eq!(t.seen().logins, 1);
    assert!(t.seen().reads() > 28);
}

#[tokio::test(start_paused = true)]
async fn no_answer_or_a_server_error_never_ends_the_picture() {
    for says in [0, 500, 503] {
        let t = tab(HALF_HOUR, true).await;
        t.seen().session_says = Some(says);
        tokio::time::sleep(6 * MINUTE).await;
        let tries = t.seen().reads();
        assert!(tries >= 4, "{says}: again after half a minute, {tries}");
        tokio::time::sleep(14 * MINUTE).await;
        let slower = t.seen().reads();
        assert!(slower <= 11, "{says}: not for ever, {slower}");
        t.seen().session_says = None;
        tokio::time::sleep(60 * MINUTE).await;
        assert!(t.c.connected(), "{says}");
        assert_eq!(t.ends(), []);
        assert_eq!(t.seen().logins, 1);
    }
    // The way there is gone for a while; the open sockets are not.
    let t = tab(HALF_HOUR, true).await;
    t.far.down.store(true, Ordering::SeqCst);
    tokio::time::sleep(20 * MINUTE).await;
    t.far.down.store(false, Ordering::SeqCst);
    tokio::time::sleep(60 * MINUTE).await;
    assert!(t.c.connected());
    assert_eq!(t.ends(), []);
}

#[tokio::test(start_paused = true)]
async fn an_ended_sign_in_leaves_a_working_picture_and_is_named_when_it_closes() {
    for says in [401, 404] {
        let t = tab(
            Behaviour {
                limit: 0,
                ..HALF_HOUR
            },
            true,
        )
        .await;
        t.seen().session_says = Some(says);
        let before = t.seen().reads();
        tokio::time::sleep(60 * MINUTE).await;
        assert!(t.c.connected());
        assert_eq!(t.ends(), []);
        assert_eq!(t.seen().reads(), before + 1, "told once is enough");
        t.seen().end += 1;
        tokio::time::sleep(MINUTE).await;
        assert_eq!(t.ends(), [Some(ErrorKind::SessionEnded)]);
        assert_eq!(t.seen().logins, 1, "nothing signs in by itself");
    }
}

#[tokio::test(start_paused = true)]
async fn each_end_of_a_console_is_told_as_it_was() {
    let plain = Behaviour {
        limit: 0,
        ..HALF_HOUR
    };
    // (notices socket, what the session read gets, privilege lost, told)
    for (notices, says, lost, told) in [
        (true, Some(401), false, Some(ErrorKind::SessionEnded)),
        (false, Some(401), false, Some(ErrorKind::SessionEnded)),
        (true, None, true, Some(ErrorKind::NoPrivilege)),
        (true, Some(0), false, Some(ErrorKind::EndedUnclear)),
        (true, Some(500), false, Some(ErrorKind::EndedUnclear)),
        (true, None, false, Some(ErrorKind::EndedUnclear)),
        // Just lost: the tab's usual tries to connect again.
        (false, None, false, None),
        (false, Some(0), false, None),
    ] {
        let mut t = tab(plain, true).await;
        if !notices {
            t.page.truncate(1);
        }
        {
            let mut s = t.seen();
            (s.session_says, s.privilege_lost) = (says, lost);
            s.end += 1;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
        assert_eq!(t.ends(), [told], "{notices} {says:?} {lost}");
    }
    // Closed by the user while the iLO is being asked: nothing more is told.
    let t = tab(plain, true).await;
    t.seen().session_says = Some(0);
    t.seen().end += 1;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!t.c.connected());
    t.c.close().await;
    tokio::time::sleep(MINUTE).await;
    assert_eq!(t.ends(), []);
}

#[tokio::test]
async fn a_refused_socket_is_told_with_the_reason_behind_it() {
    // (session read, privilege lost, by status or by the first answer) → told
    for (says, lost, kind) in [
        (Some(401), false, ErrorKind::SessionEnded),
        (None, true, ErrorKind::NoPrivilege),
        (None, false, ErrorKind::Other),
    ] {
        for answer in [false, true] {
            let (f, c, log) = opened_all(Behaviour {
                no_socket: if answer { 0 } else { 401 },
                hello: if answer { 1 } else { 0 },
                ..Default::default()
            })
            .await;
            {
                let mut s = f.seen.lock().unwrap();
                (s.session_says, s.privilege_lost) = (says, lost);
            }
            let ws = socket(&c, "/wss/ircport", &c.origin()).await;
            assert_eq!(ws.is_ok(), answer);
            if let Ok(mut ws) = ws {
                let first = hello(&c.inner.keys.stand_in, 0, 0);
                ws.send(Message::binary(first)).await.unwrap();
                next(&mut ws).await;
            }
            until("told", || !refusals(&log).is_empty()).await;
            let kind = match kind {
                ErrorKind::Other if answer => ErrorKind::TooManySessions,
                k => k,
            };
            assert_eq!(refusals(&log), [kind]);
            c.close().await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn after_sleep_the_sign_in_is_read_at_once() {
    let t = tab(HALF_HOUR, false).await;
    let before = t.seen().reads();
    // The wall clock jumps an hour at the third look; the timers saw nothing of it.
    let (looks, w0) = (AtomicU64::new(0), SystemTime::now());
    let start = Instant::now();
    let wall = move || {
        let n = looks.fetch_add(1, Ordering::SeqCst);
        w0 + start.elapsed() + if n >= 3 { 60 * MINUTE } else { Duration::ZERO }
    };
    tokio::spawn(keep::run(t.c.inner.clone(), 4 * MINUTE, wall));
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert_eq!(t.seen().reads(), before);
    tokio::time::sleep(Duration::from_secs(10)).await;
    assert_eq!(t.seen().reads(), before + 1);
    tokio::time::sleep(3 * MINUTE).await;
    assert_eq!(t.seen().reads(), before + 1, "once");
}

/// iLO 7, say: looking on is use enough to keep it.
#[tokio::test(start_paused = true)]
async fn a_view_only_console_stays_signed_in_too() {
    let t = tab(Behaviour { limit: 30, ..SEVEN }, true).await;
    tokio::time::sleep(120 * MINUTE).await;
    assert!(t.c.connected() && !t.c.inner.input_ok());
    assert!(t.seen().messages.is_empty());
}

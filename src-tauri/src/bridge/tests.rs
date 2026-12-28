use super::*;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const ORIGIN: &str = "http://tauri.localhost";

fn quiet() -> EventSink {
    Arc::new(|_| {})
}

fn recorder() -> (EventSink, Arc<Mutex<Vec<Event>>>) {
    let log: Arc<Mutex<Vec<Event>>> = Arc::default();
    let l = log.clone();
    (Arc::new(move |e| l.lock().unwrap().push(e)), log)
}

/// A TCP server that echoes everything back.
async fn echo_server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                let (mut r, mut w) = s.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
            });
        }
    });
    port
}

type Ws = WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>;

async fn open(url: &str, origin: &str) -> std::result::Result<Ws, String> {
    let mut req = url.into_client_request().unwrap();
    req.headers_mut().insert("origin", origin.parse().unwrap());
    tokio_tungstenite::connect_async(req)
        .await
        .map(|(ws, _)| ws)
        .map_err(|e| e.to_string())
}

async fn next_binary(ws: &mut Ws) -> Vec<u8> {
    loop {
        match tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("no message within 10 s")
        {
            Some(Ok(Message::Binary(b))) => return b.to_vec(),
            Some(Ok(_)) => continue,
            other => panic!("expected a binary message, got {other:?}"),
        }
    }
}

fn vnc_route(port: u16, events: EventSink) -> Route {
    Route {
        kind: Kind::Vnc,
        dial: Arc::new(TcpDial {
            host: "127.0.0.1".into(),
            port,
            source: None,
        }),
        cert: None,
        vnc: None,
        drives: None,
        events,
    }
}

#[tokio::test]
async fn vnc_route_relays_bytes_both_ways() {
    let echo = echo_server().await;
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let (events, log) = recorder();
    let token = b.add(vnc_route(echo, events));
    let mut ws = open(&b.url(Kind::Vnc, &token), ORIGIN).await.unwrap();
    ws.send(Message::binary(b"RFB 003.008\n".to_vec()))
        .await
        .unwrap();
    assert_eq!(next_binary(&mut ws).await, b"RFB 003.008\n");
    let big = vec![7u8; 300_000];
    ws.send(Message::binary(big.clone())).await.unwrap();
    let mut got = Vec::new();
    while got.len() < big.len() {
        got.extend(next_binary(&mut ws).await);
    }
    assert_eq!(got, big);
    ws.close(None).await.unwrap();
    for _ in 0..50 {
        if log.lock().unwrap().len() == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let log = log.lock().unwrap();
    assert!(matches!(log[0], Event::Connected { .. }), "{log:?}");
    assert_eq!(log[1], Event::Closed { error: None });
}

#[tokio::test]
async fn wrong_token_origin_or_kind_is_refused_and_tokens_are_single_use() {
    let echo = echo_server().await;
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let token = b.add(vnc_route(echo, quiet()));

    let e = open(&b.url(Kind::Vnc, "0123456789abcdef"), ORIGIN)
        .await
        .unwrap_err();
    assert!(e.contains("404"), "{e}");
    let e = open(&b.url(Kind::Vnc, &token), "http://evil.example")
        .await
        .unwrap_err();
    assert!(e.contains("403"), "{e}");
    let e = open(&b.url(Kind::Rdp, &token), ORIGIN).await.unwrap_err();
    assert!(e.contains("404"), "{e}");
    let e = open(
        &format!("ws://127.0.0.1:{}/vnc/{token}/x", b.port()),
        ORIGIN,
    )
    .await
    .unwrap_err();
    assert!(e.contains("404"), "{e}");

    // Refusals don't use the token up; the first good connect does.
    let ws = open(&b.url(Kind::Vnc, &token), ORIGIN).await.unwrap();
    let e = open(&b.url(Kind::Vnc, &token), ORIGIN).await.unwrap_err();
    assert!(e.contains("404"), "second use: {e}");
    drop(ws);

    let t2 = b.add(vnc_route(echo, quiet()));
    b.remove(&t2);
    assert!(open(&b.url(Kind::Vnc, &t2), ORIGIN).await.is_err());
}

#[tokio::test]
async fn unreachable_vnc_server_closes_with_an_error() {
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let (events, log) = recorder();
    let token = b.add(vnc_route(dead, events));
    let mut ws = open(&b.url(Kind::Vnc, &token), ORIGIN).await.unwrap();
    assert!(matches!(
        tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .unwrap(),
        None | Some(Ok(Message::Close(_))) | Some(Err(_))
    ));
    for _ in 0..50 {
        if !log.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        matches!(&log.lock().unwrap()[0], Event::Closed { error: Some(e) } if e.contains("connect")),
        "{:?}",
        log.lock().unwrap()
    );
}

#[test]
fn paths_name_a_kind_and_one_token() {
    assert_eq!(parse_path("/rdp/abc"), Some((Kind::Rdp, "abc")));
    assert_eq!(parse_path("/vnc/abc?x=1"), Some((Kind::Vnc, "abc")));
    assert_eq!(parse_path("/ssh/abc"), None);
    assert_eq!(parse_path("/rdp/"), None);
    assert_eq!(parse_path("/rdp/a/b"), None);
    assert_eq!(parse_path("rdp/abc"), None);
}

// ── RDP ─────────────────────────────────────────────────────────────────────

/// X.224 connection request as IronRDP sends it (TPKT + CR + RDP_NEG_REQ for TLS|HYBRID).
const X224_REQ: &[u8] = &[
    3, 0, 0, 19, 14, 0xE0, 0, 0, 0, 0, 0, 0x01, 0, 8, 0, 3, 0, 0, 0,
];
/// Connection confirm, RDP_NEG_RSP selecting HYBRID (CredSSP).
const X224_CC: &[u8] = &[
    3, 0, 0, 19, 14, 0xD0, 0, 0, 0x12, 0x34, 0, 0x02, 0x1F, 8, 0, 2, 0, 0, 0,
];
/// Connection confirm, RDP_NEG_FAILURE (SSL_REQUIRED_BY_SERVER).
const X224_FAIL: &[u8] = &[
    3, 0, 0, 19, 14, 0xD0, 0, 0, 0x12, 0x34, 0, 0x03, 0, 8, 0, 1, 0, 0, 0,
];

/// A fake RDP server: reads the X.224 request, answers `cc`, then (unless it was a
/// failure) does TLS with a self-signed certificate and echoes. Returns (port, cert DER).
async fn fake_rdp(cc: &'static [u8]) -> (u16, Vec<u8>) {
    let ck = rcgen::generate_simple_self_signed(vec!["rdp-test".into()]).unwrap();
    let der = ck.cert.der().to_vec();
    let key = rustls::pki_types::PrivateKeyDer::try_from(ck.signing_key.serialize_der()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![der.clone().into()], key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let req = read_tpkt(&mut s).await.unwrap();
                assert_eq!(
                    req, X224_REQ,
                    "the client's X.224 request is forwarded as is"
                );
                s.write_all(cc).await.unwrap();
                if negotiation_failed(cc) {
                    return;
                }
                let mut tls = acceptor.accept(s).await.unwrap();
                let mut buf = [0u8; 4096];
                loop {
                    let n = tls.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    tls.write_all(&buf[..n]).await.unwrap();
                    tls.flush().await.unwrap();
                }
            });
        }
    });
    (port, der)
}

struct Verdict {
    ok: bool,
    seen: Mutex<Vec<String>>,
}

#[async_trait]
impl CertCheck for Verdict {
    async fn check(&self, chain: &[Vec<u8>]) -> Result<()> {
        self.seen.lock().unwrap().push(cert_fingerprint(&chain[0]));
        if self.ok {
            Ok(())
        } else {
            bail!("certificate rejected by the user")
        }
    }
}

fn rdp_route(port: u16, cert: Arc<Verdict>, events: EventSink) -> Route {
    Route {
        kind: Kind::Rdp,
        dial: Arc::new(TcpDial {
            host: "127.0.0.1".into(),
            port,
            source: None,
        }),
        cert: Some(cert),
        vnc: None,
        drives: None,
        events,
    }
}

async fn cleanpath_request(ws: &mut Ws) {
    let req = RDCleanPathPdu::new_request(
        X224_REQ.to_vec(),
        // Ignored by the bridge: the route decides where to connect.
        "elsewhere.example:3389".into(),
        "proxy-auth".into(),
        None,
    )
    .unwrap();
    ws.send(Message::binary(req.to_der().unwrap()))
        .await
        .unwrap();
}

#[tokio::test]
async fn rdp_cleanpath_handshake_returns_x224_and_chain_then_relays_through_tls() {
    let (port, der) = fake_rdp(X224_CC).await;
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let cert = Arc::new(Verdict {
        ok: true,
        seen: Mutex::default(),
    });
    let (events, log) = recorder();
    let token = b.add(rdp_route(port, cert.clone(), events));
    let mut ws = open(&b.url(Kind::Rdp, &token), ORIGIN).await.unwrap();
    cleanpath_request(&mut ws).await;

    let resp = RDCleanPathPdu::from_der(&next_binary(&mut ws).await).unwrap();
    match resp.into_enum().unwrap() {
        RDCleanPath::Response {
            x224_connection_response,
            server_cert_chain,
            server_addr,
        } => {
            assert_eq!(x224_connection_response.as_bytes(), X224_CC);
            assert_eq!(server_cert_chain[0].as_bytes(), der.as_slice());
            assert_eq!(server_addr, format!("127.0.0.1:{port}"));
        }
        other => panic!("expected a response, got {other:?}"),
    }
    assert_eq!(*cert.seen.lock().unwrap(), vec![cert_fingerprint(&der)]);

    // After the handshake: plaintext in, through TLS to the server, and back.
    ws.send(Message::binary(b"mcs connect-initial".to_vec()))
        .await
        .unwrap();
    assert_eq!(next_binary(&mut ws).await, b"mcs connect-initial");
    assert!(matches!(log.lock().unwrap()[0], Event::Connected { .. }));
}

#[tokio::test]
async fn rejected_certificate_gets_an_error_pdu_and_no_relay() {
    let (port, _) = fake_rdp(X224_CC).await;
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let cert = Arc::new(Verdict {
        ok: false,
        seen: Mutex::default(),
    });
    let (events, log) = recorder();
    let token = b.add(rdp_route(port, cert, events));
    let mut ws = open(&b.url(Kind::Rdp, &token), ORIGIN).await.unwrap();
    cleanpath_request(&mut ws).await;
    let pdu = RDCleanPathPdu::from_der(&next_binary(&mut ws).await).unwrap();
    let err = pdu.error.expect("an error PDU");
    assert_eq!(err.error_code, ERR_CERT_REFUSED);
    assert_eq!(err.http_status_code, Some(403));
    for _ in 0..50 {
        if !log.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        matches!(&log.lock().unwrap()[0], Event::Closed { error: Some(e) } if e.contains("rejected")),
        "{:?}",
        log.lock().unwrap()
    );
}

#[tokio::test]
async fn negotiation_failure_is_passed_back_as_such() {
    let (port, _) = fake_rdp(X224_FAIL).await;
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let cert = Arc::new(Verdict {
        ok: true,
        seen: Mutex::default(),
    });
    let token = b.add(rdp_route(port, cert.clone(), quiet()));
    let mut ws = open(&b.url(Kind::Rdp, &token), ORIGIN).await.unwrap();
    cleanpath_request(&mut ws).await;
    let pdu = RDCleanPathPdu::from_der(&next_binary(&mut ws).await).unwrap();
    assert_eq!(
        pdu.into_enum().unwrap(),
        RDCleanPath::NegotiationErr {
            x224_connection_response: X224_FAIL.to_vec()
        }
    );
    assert!(
        cert.seen.lock().unwrap().is_empty(),
        "no TLS, no cert prompt"
    );
}

#[tokio::test]
async fn unreachable_rdp_server_gets_target_unreachable() {
    let dead = {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let cert = Arc::new(Verdict {
        ok: true,
        seen: Mutex::default(),
    });
    let token = b.add(rdp_route(dead, cert, quiet()));
    let mut ws = open(&b.url(Kind::Rdp, &token), ORIGIN).await.unwrap();
    cleanpath_request(&mut ws).await;
    let pdu = RDCleanPathPdu::from_der(&next_binary(&mut ws).await).unwrap();
    assert_eq!(
        pdu.error.unwrap().error_code,
        ironrdp_rdcleanpath::TARGET_UNREACHABLE_ERROR_CODE
    );
}

#[test]
fn neg_failure_is_recognised_only_in_a_connection_confirm() {
    assert!(negotiation_failed(X224_FAIL));
    assert!(!negotiation_failed(X224_CC));
    assert!(!negotiation_failed(X224_REQ));
    assert!(!negotiation_failed(&X224_FAIL[..11]));
}

// ── VNC with the bridge doing the security handshake (bridge/vnc.rs) ─────────

use super::vnc::{vnc_response, VncAuth};

/// A fake RFB 3.8 server. `mode`: "vnc" = VNC password `secret`, "x509" = VeNCrypt
/// X509None over TLS. After a successful login it echoes everything.
async fn fake_vnc(mode: &'static str) -> (u16, Vec<u8>) {
    let ck = rcgen::generate_simple_self_signed(vec!["vnc-test".into()]).unwrap();
    let der = ck.cert.der().to_vec();
    let key = rustls::pki_types::PrivateKeyDer::try_from(ck.signing_key.serialize_der()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![der.clone().into()], key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                s.write_all(b"RFB 003.008\n").await.unwrap();
                let mut v = [0u8; 12];
                s.read_exact(&mut v).await.unwrap();
                assert_eq!(&v, b"RFB 003.008\n");
                if mode == "vnc" {
                    s.write_all(&[1, 2]).await.unwrap();
                    assert_eq!(s.read_u8().await.unwrap(), 2);
                    let challenge = [9u8; 16];
                    s.write_all(&challenge).await.unwrap();
                    let mut resp = [0u8; 16];
                    s.read_exact(&mut resp).await.unwrap();
                    if resp == vnc_response(&challenge, "secret") {
                        s.write_u32(0).await.unwrap();
                    } else {
                        s.write_u32(1).await.unwrap();
                        s.write_u32(14).await.unwrap();
                        s.write_all(b"wrong password").await.unwrap();
                        return;
                    }
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = s.read(&mut buf).await {
                        if n == 0 || s.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                } else {
                    s.write_all(&[1, 19]).await.unwrap();
                    assert_eq!(s.read_u8().await.unwrap(), 19);
                    s.write_all(&[0, 2]).await.unwrap();
                    let mut cv = [0u8; 2];
                    s.read_exact(&mut cv).await.unwrap();
                    assert_eq!(cv, [0, 2]);
                    s.write_all(&[0]).await.unwrap();
                    // Offer Plain (must be refused) and X509None.
                    s.write_all(&[2]).await.unwrap();
                    s.write_u32(256).await.unwrap();
                    s.write_u32(260).await.unwrap();
                    assert_eq!(s.read_u32().await.unwrap(), 260);
                    s.write_all(&[1]).await.unwrap();
                    let mut tls = acceptor.accept(s).await.unwrap();
                    tls.write_u32(0).await.unwrap(); // SecurityResult OK
                    tls.flush().await.unwrap();
                    let mut buf = [0u8; 4096];
                    while let Ok(n) = tls.read(&mut buf).await {
                        if n == 0 || tls.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                        let _ = tls.flush().await;
                    }
                }
            });
        }
    });
    (port, der)
}

fn vnc_login_route(port: u16, pw: &str, cert: Option<Arc<Verdict>>, events: EventSink) -> Route {
    Route {
        kind: Kind::Vnc,
        dial: Arc::new(TcpDial {
            host: "127.0.0.1".into(),
            port,
            source: None,
        }),
        cert: cert.map(|c| c as Arc<dyn CertCheck>),
        vnc: Some(VncAuth {
            username: None,
            password: Some(zeroize::Zeroizing::new(pw.to_string())),
        }),
        drives: None,
        events,
    }
}

/// What noVNC does: version, pick None, read the result.
async fn novnc_handshake(ws: &mut Ws) -> Vec<u8> {
    let mut got = Vec::new();
    while got.len() < 12 {
        got.extend(next_binary(ws).await);
    }
    assert_eq!(&got[..12], b"RFB 003.008\n");
    ws.send(Message::binary(b"RFB 003.008\n".to_vec()))
        .await
        .unwrap();
    let mut rest = got[12..].to_vec();
    while rest.len() < 2 {
        rest.extend(next_binary(ws).await);
    }
    rest
}

#[tokio::test]
async fn vnc_password_is_answered_by_the_bridge_and_the_client_sees_none() {
    let (port, _) = fake_vnc("vnc").await;
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let (events, log) = recorder();
    let token = b.add(vnc_login_route(port, "secret", None, events));
    let mut ws = open(&b.url(Kind::Vnc, &token), ORIGIN).await.unwrap();
    let sec = novnc_handshake(&mut ws).await;
    assert_eq!(sec, [1, 1], "one security type offered: None");
    ws.send(Message::binary(vec![1])).await.unwrap();
    let mut result = Vec::new();
    while result.len() < 4 {
        result.extend(next_binary(&mut ws).await);
    }
    assert_eq!(result, [0, 0, 0, 0]);
    // ClientInit and everything after goes straight through (the fake echoes).
    ws.send(Message::binary(vec![1])).await.unwrap();
    assert_eq!(next_binary(&mut ws).await, [1]);
    assert!(matches!(log.lock().unwrap()[0], Event::Connected { .. }));
}

#[tokio::test]
async fn wrong_vnc_password_reaches_the_client_as_a_reason() {
    let (port, _) = fake_vnc("vnc").await;
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let (events, log) = recorder();
    let token = b.add(vnc_login_route(port, "nope", None, events));
    let mut ws = open(&b.url(Kind::Vnc, &token), ORIGIN).await.unwrap();
    let refusal = novnc_handshake(&mut ws).await;
    assert_eq!(refusal[0], 0, "no security types = failure");
    let mut all = refusal;
    while all.len() < 5
        || all.len() < 5 + u32::from_be_bytes([all[1], all[2], all[3], all[4]]) as usize
    {
        all.extend(next_binary(&mut ws).await);
    }
    let reason = String::from_utf8_lossy(&all[5..]);
    assert!(reason.contains("wrong password"), "{reason}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(matches!(
        &log.lock().unwrap()[..],
        [Event::Closed { error: Some(_) }]
    ));
}

#[tokio::test]
async fn vencrypt_x509_goes_through_tls_and_the_certificate_check() {
    let (port, der) = fake_vnc("x509").await;
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let cert = Arc::new(Verdict {
        ok: true,
        seen: Mutex::default(),
    });
    let token = b.add(vnc_login_route(port, "unused", Some(cert.clone()), quiet()));
    let mut ws = open(&b.url(Kind::Vnc, &token), ORIGIN).await.unwrap();
    assert_eq!(novnc_handshake(&mut ws).await, [1, 1]);
    ws.send(Message::binary(vec![1])).await.unwrap();
    let mut result = Vec::new();
    while result.len() < 4 {
        result.extend(next_binary(&mut ws).await);
    }
    assert_eq!(result, [0, 0, 0, 0]);
    assert_eq!(*cert.seen.lock().unwrap(), vec![cert_fingerprint(&der)]);
    ws.send(Message::binary(b"over tls".to_vec()))
        .await
        .unwrap();
    assert_eq!(next_binary(&mut ws).await, b"over tls");
}

/// Against a real RDP server, as far as it goes without credentials: the bridge's
/// X.224 + TLS + certificate hand-back, and the first CredSSP bytes relayed through
/// TLS. Set `CHARON_E2E_RDP=host:port` (e.g. a Windows box with Remote Desktop on);
/// skipped otherwise. No login is attempted.
#[tokio::test]
async fn real_rdp_server_negotiates_tls_and_hands_back_its_certificate() {
    let Some((host, port)) = std::env::var("CHARON_E2E_RDP")
        .ok()
        .and_then(|v| {
            v.rsplit_once(':')
                .map(|(h, p)| (h.to_string(), p.parse::<u16>().ok()))
        })
        .and_then(|(h, p)| Some((h, p?)))
    else {
        eprintln!("CHARON_E2E_RDP not set: real RDP server test skipped");
        return;
    };
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let cert = Arc::new(Verdict {
        ok: true,
        seen: Mutex::default(),
    });
    let route = Route {
        kind: Kind::Rdp,
        dial: Arc::new(TcpDial {
            host,
            port,
            source: None,
        }),
        cert: Some(cert.clone()),
        vnc: None,
        drives: None,
        events: quiet(),
    };
    let token = b.add(route);
    let mut ws = open(&b.url(Kind::Rdp, &token), ORIGIN).await.unwrap();
    cleanpath_request(&mut ws).await;
    let resp = RDCleanPathPdu::from_der(&next_binary(&mut ws).await).unwrap();
    let (cc, chain) = match resp.into_enum().unwrap() {
        RDCleanPath::Response {
            x224_connection_response,
            server_cert_chain,
            ..
        } => (x224_connection_response, server_cert_chain),
        other => panic!("expected a response, got {other:?}"),
    };
    let cc = cc.as_bytes();
    assert_eq!(cc[5], 0xD0, "an X.224 connection confirm");
    assert_eq!(cc[11], 0x02, "RDP_NEG_RSP");
    assert!(
        cc[15] & 0x03 != 0,
        "the server picked TLS or HYBRID: {cc:02x?}"
    );
    assert!(!chain.is_empty());
    let info = crate::desktop::cert_info(chain[0].as_bytes());
    eprintln!(
        "server certificate: {} · {}",
        info.subject, info.fingerprint
    );
    assert_eq!(*cert.seen.lock().unwrap(), vec![info.fingerprint.clone()]);
    // HYBRID: CredSSP starts with the client's NEGOTIATE (TSRequest). Send a
    // malformed one; a server that answers or hangs up has spoken TLS with us.
    ws.send(Message::binary(vec![0x30, 0x03, 0x02, 0x01, 0x06]))
        .await
        .unwrap();
    let r = tokio::time::timeout(Duration::from_secs(10), ws.next()).await;
    assert!(
        r.is_ok(),
        "the relay neither answered nor closed within 10 s"
    );
}

// ── drive redirection through the bridge (bridge/rdpdr.rs) ──────────────────

/// Drives for the test: IronRDP's no-op backend (the channel protocol, no files).
struct NoopDrives;
impl rdpdr::MakeChannel for NoopDrives {
    fn make(&self) -> Result<ironrdp_svc::StaticVirtualChannel> {
        let r = ironrdp_rdpdr::Rdpdr::new(
            Box::new(ironrdp_rdpdr::backend::noop::NoopRdpdrBackend),
            "test".into(),
        );
        Ok(ironrdp_svc::StaticVirtualChannel::new(r))
    }
    fn describe(&self) -> String {
        "Test".into()
    }
}

/// A fake RDP server that expects the bridge's drive channel: checks the Connect
/// Initial asks for it, answers ids for cliprdr (1004) and rdpdr (1005), takes the
/// bridge's join before the client's, announces RDPDR on 1005 and waits for the
/// Client Announce Reply; then tells the client "done" with a fast-path PDU.
async fn fake_rdp_drives() -> u16 {
    use ironrdp_core::{decode, encode_vec};
    use ironrdp_pdu::mcs::{AttachUserConfirm, ChannelJoinConfirm, McsMessage};
    use ironrdp_pdu::x224::X224;
    use ironrdp_rdpdr::pdu::efs::{VersionAndIdPdu, VersionAndIdPduKind};
    use ironrdp_rdpdr::pdu::RdpdrPdu;

    let ck = rcgen::generate_simple_self_signed(vec!["rdp-test".into()]).unwrap();
    let der = ck.cert.der().to_vec();
    let key = rustls::pki_types::PrivateKeyDer::try_from(ck.signing_key.serialize_der()).unwrap();
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![der.into()], key)
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        read_tpkt(&mut s).await.unwrap();
        s.write_all(X224_CC).await.unwrap();
        let mut tls = acceptor.accept(s).await.unwrap();

        let ci = read_tpkt(&mut tls).await.unwrap();
        assert_eq!(rdpdr::tests::channels_in(&ci), ["cliprdr", "rdpdr"]);
        tls.write_all(&rdpdr::tests::connect_response(&[1004, 1005], 1007))
            .await
            .unwrap();
        tls.write_all(
            &encode_vec(&X224(AttachUserConfirm {
                result: 0,
                initiator_id: 1008,
            }))
            .unwrap(),
        )
        .await
        .unwrap();
        for want in [1005u16, 1008] {
            let j = read_tpkt(&mut tls).await.unwrap();
            let X224(m) = decode::<X224<McsMessage<'_>>>(&j).unwrap();
            assert!(
                matches!(m, McsMessage::ChannelJoinRequest(r) if r.channel_id == want && r.initiator_id == 1008),
                "join for {want}"
            );
        }
        for ch in [1005u16, 1008] {
            tls.write_all(
                &encode_vec(&X224(ChannelJoinConfirm {
                    result: 0,
                    initiator_id: 1008,
                    requested_channel_id: ch,
                    channel_id: ch,
                }))
                .unwrap(),
            )
            .await
            .unwrap();
        }
        let announce = RdpdrPdu::VersionAndIdPdu(VersionAndIdPdu {
            version_major: 1,
            version_minor: 12,
            client_id: 7,
            kind: VersionAndIdPduKind::ServerAnnounceRequest,
        });
        let bytes =
            ironrdp_svc::server_encode_svc_messages(vec![announce.into()], 1005, 1002).unwrap();
        tls.write_all(&bytes).await.unwrap();
        tls.flush().await.unwrap();

        let reply = read_tpkt(&mut tls).await.unwrap();
        let X224(m) = decode::<X224<McsMessage<'_>>>(&reply).unwrap();
        match m {
            McsMessage::SendDataRequest(d) => {
                assert_eq!((d.channel_id, d.initiator_id), (1005, 1008));
                // Channel PDU header (8 bytes), then RDPDR "rD" + PAKID_CORE_CLIENTID_CONFIRM "CC".
                assert_eq!(&d.user_data[8..12], &[0x72, 0x44, 0x43, 0x43]);
            }
            other => panic!("expected the announce reply, got {other:?}"),
        }
        tls.write_all(&[0x00, 0x03, 0x42]).await.unwrap();
        tls.flush().await.unwrap();
        let mut buf = [0u8; 64];
        let _ = tls.read(&mut buf).await;
    });
    port
}

#[tokio::test]
async fn drives_are_added_served_and_hidden_from_the_client() {
    use ironrdp_core::{decode, encode_vec};
    use ironrdp_pdu::mcs::{ChannelJoinRequest, McsMessage};
    use ironrdp_pdu::x224::X224;

    let port = fake_rdp_drives().await;
    let b = Bridge::start(vec![ORIGIN.into()]).await.unwrap();
    let (events, log) = recorder();
    let mut route = rdp_route(
        port,
        Arc::new(Verdict {
            ok: true,
            seen: Mutex::default(),
        }),
        events,
    );
    route.drives = Some(Arc::new(NoopDrives));
    let token = b.add(route);
    let mut ws = open(&b.url(Kind::Rdp, &token), ORIGIN).await.unwrap();
    cleanpath_request(&mut ws).await;
    next_binary(&mut ws).await; // RDCleanPath response

    ws.send(Message::binary(rdpdr::tests::connect_initial(&["cliprdr"])))
        .await
        .unwrap();
    // The client sees only the channel it asked for.
    let resp = next_binary(&mut ws).await;
    assert_eq!(rdpdr::tests::ids_in(&resp), (vec![1004], 1007));
    let attach = next_binary(&mut ws).await;
    assert!(matches!(
        decode::<X224<McsMessage<'_>>>(&attach).unwrap().0,
        McsMessage::AttachUserConfirm(_)
    ));
    ws.send(Message::binary(
        encode_vec(&X224(ChannelJoinRequest {
            initiator_id: 1008,
            channel_id: 1008,
        }))
        .unwrap(),
    ))
    .await
    .unwrap();
    // Only the client's own join is confirmed to it; the drive channel's data never arrives.
    let confirm = next_binary(&mut ws).await;
    assert!(matches!(
        decode::<X224<McsMessage<'_>>>(&confirm).unwrap().0,
        McsMessage::ChannelJoinConfirm(c) if c.channel_id == 1008
    ));
    assert_eq!(next_binary(&mut ws).await, [0x00, 0x03, 0x42]);
    assert!(log
        .lock()
        .unwrap()
        .iter()
        .any(|e| matches!(e, Event::Drives { ok: true, message } if message == "Test")));
}

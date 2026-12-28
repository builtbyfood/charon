//! The server, its files and the stdio proxy together, with clients made here and a data
//! folder of their own: what a client set up once meets after a restart, on a busy port,
//! with a second copy of Charon, and after Regenerate.

use super::http::{self, Reply, Server, Service};
use super::stdio::Relay;
use super::steady::*;
use super::write_private;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Stands in for the app: says its name, remembers which clients left.
#[derive(Default)]
struct Fake {
    name: &'static str,
    left: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl Service for Fake {
    async fn message(&self, body: &str, client: Option<&str>) -> Reply {
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        let init = v["method"] == "initialize";
        Reply {
            body: Some(
                serde_json::json!({ "id": v["id"], "from": self.name, "client": client })
                    .to_string(),
            ),
            session_id: init.then(|| "c1".to_string()),
        }
    }
    fn left(&self, client: &str) {
        self.left.lock().unwrap().push(client.to_string());
    }
}

/// One run of a Charon on `dir`, as `super::start` does it.
struct Run {
    server: Server,
    token: String,
    busy: Option<Busy>,
    svc: Arc<Fake>,
}

async fn start(dir: &Path, port: u16, name: &'static str) -> Run {
    let (token, _) = token_at_start(dir, false, write_private);
    let (l, busy) = match bind_patiently(port, Duration::from_millis(300)).await {
        Ok(l) => (l, None),
        Err(b) => (bind(0).unwrap(), Some(b)),
    };
    let svc = Arc::new(Fake {
        name,
        left: Default::default(),
    });
    let server = http::serve(l, token.clone(), svc.clone()).unwrap();
    write_endpoint(dir, server.port, &token, write_private).unwrap();
    Run {
        server,
        token,
        busy,
        svc,
    }
}

async fn stop(dir: &Path, r: Run) {
    remove_endpoint(dir);
    r.server.stop().await;
}

const INIT: &str = r#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#;
const CALL: &str = r#"{"jsonrpc":"2.0","id":2,"method":"tools/call"}"#;

fn relay(dir: &Path) -> Relay {
    let mut r = Relay::new(dir.to_path_buf());
    r.wait = Duration::from_secs(3);
    r
}

fn json(line: Option<String>) -> serde_json::Value {
    serde_json::from_str(&line.unwrap()).unwrap()
}

/// A keep-alive HTTP client: one request on an open connection, its status (None = closed).
async fn ask(sock: &mut TcpStream, token: &str) -> Option<u16> {
    let req = format!(
        "POST /mcp HTTP/1.1\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{CALL}",
        CALL.len()
    );
    sock.write_all(req.as_bytes()).await.ok()?;
    let mut buf = vec![0u8; 4096];
    let n = sock.read(&mut buf).await.ok().filter(|n| *n > 0)?;
    String::from_utf8_lossy(&buf[..n])
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

#[tokio::test]
async fn a_client_set_up_once_works_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let port = choose_port(0).unwrap();
    let a = start(dir.path(), port, "a").await;
    let (http_port, http_token) = (a.server.port, a.token.clone());
    assert_eq!(http_port, port);
    let mut stdio = relay(dir.path());
    assert_eq!(json(stdio.send(INIT).await)["from"], "a");
    // Connections that are open don't keep the port taken.
    let mut open = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert_eq!(ask(&mut open, &http_token).await, Some(200));
    stop(dir.path(), a).await;
    assert_eq!(ask(&mut open, &http_token).await, None, "closed with it");

    let b = start(dir.path(), port, "b").await;
    assert_eq!(b.busy, None);
    let (body, _) = http::post(http_port, &http_token, CALL, Some("c1"))
        .await
        .unwrap();
    assert!(body.unwrap().contains(r#""from":"b""#), "HTTP, old config");
    let v = json(stdio.send(CALL).await);
    assert_eq!(
        (v["from"].as_str(), v["client"].as_str()),
        (Some("b"), Some("c1"))
    );
    stdio.leave().await;
    assert_eq!(*b.svc.left.lock().unwrap(), ["c1"]);
    stop(dir.path(), b).await;
}

#[tokio::test]
async fn regenerate_ends_the_old_token_everywhere_and_stdio_follows() {
    let dir = tempfile::tempdir().unwrap();
    let port = choose_port(0).unwrap();
    let a = start(dir.path(), port, "a").await;
    let old = a.token.clone();
    let mut stdio = relay(dir.path());
    stdio.send(INIT).await;
    let mut open = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert_eq!(ask(&mut open, &old).await, Some(200));

    // A call made in the gap waits for the server to be back.
    stop(dir.path(), a).await;
    let gap = tokio::spawn(async move { (json(stdio.send(CALL).await), stdio) });
    let new = super::gen_token();
    assert_eq!(save_token(dir.path(), &new, write_private), Kept::Saved);
    let other_port = choose_port(port).unwrap();
    let b = start(dir.path(), other_port, "b").await;
    assert_eq!(b.token, new);
    assert_eq!(gap.await.unwrap().0["from"], "b", "new port and new token");

    assert_eq!(ask(&mut open, &old).await, None);
    let mut fresh = TcpStream::connect(("127.0.0.1", other_port)).await.unwrap();
    assert_eq!(ask(&mut fresh, &old).await, Some(401));
    assert_eq!(ask(&mut fresh, &new).await, Some(200));
    stop(dir.path(), b).await;
}

#[tokio::test]
async fn a_busy_port_is_named_and_gets_no_token() {
    let dir = tempfile::tempdir().unwrap();
    let port = choose_port(0).unwrap();
    // Another program takes the port, and a crashed Charon's file still points there.
    let a = start(dir.path(), port, "a").await;
    let token = a.token.clone();
    a.server.stop().await;
    let stranger = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .unwrap();
    // The file as another process left it.
    let left = serde_json::json!({ "port": port, "token": token, "pid": 4_000_000_000u32 });
    std::fs::write(endpoint_path(dir.path()), left.to_string()).unwrap();
    if cfg!(any(windows, target_os = "linux")) {
        let mut stdio = relay(dir.path());
        let v = json(stdio.send(CALL).await);
        let why = v["result"]["content"][0]["text"].as_str().unwrap();
        assert!(why.contains("not running"), "{why}");
        let came = tokio::time::timeout(Duration::from_millis(200), stranger.accept()).await;
        assert!(came.is_err(), "nobody even knocked");
    }

    remove_endpoint(dir.path());
    let b = start(dir.path(), port, "b").await;
    let busy = b.busy.clone().unwrap();
    assert_eq!((busy.port, busy.charon), (port, false));
    if cfg!(windows) {
        assert!(
            busy.program.unwrap().starts_with("charon"),
            "this test program"
        );
    }
    assert_ne!(b.server.port, port);
    assert_eq!(b.token, token, "still the saved token");
    assert_eq!(
        json(relay(dir.path()).send(INIT).await)["from"],
        "b",
        "stdio works meanwhile"
    );
    stop(dir.path(), b).await;

    // Gone again: the saved port is back in use.
    drop(stranger);
    let c = start(dir.path(), port, "c").await;
    assert_eq!((c.server.port, c.busy.is_none()), (port, true));
    stop(dir.path(), c).await;
}

#[tokio::test]
async fn a_restart_waits_for_the_port() {
    let port = choose_port(0).unwrap();
    let old = bind(port).unwrap();
    let waiting = tokio::spawn(bind_patiently(port, Duration::from_secs(5)));
    tokio::time::sleep(Duration::from_millis(400)).await;
    drop(old);
    assert!(waiting.await.unwrap().is_ok());
}

#[tokio::test]
async fn a_copied_data_folder_warns_and_parts_with_port_and_token() {
    let (one, two) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let port = choose_port(0).unwrap();
    let a = start(one.path(), port, "installed").await;
    for f in ["mcp-token.json", "mcp-endpoint.json"] {
        std::fs::copy(one.path().join(f), two.path().join(f)).unwrap();
    }
    let b = start(two.path(), port, "portable").await;
    assert_eq!(b.token, a.token, "the copy has the same token");
    assert_eq!(b.busy.as_ref().unwrap().port, port, "so it must say so");
    // Each stdio client reaches its own copy.
    assert_eq!(
        json(relay(one.path()).send(INIT).await)["from"],
        "installed"
    );
    assert_eq!(json(relay(two.path()).send(INIT).await)["from"], "portable");
    // A new port there comes with a new token (`mcp_set_port`).
    stop(two.path(), b).await;
    let new = super::gen_token();
    save_token(two.path(), &new, write_private);
    let b = start(two.path(), choose_port(port).unwrap(), "portable").await;
    assert_eq!(b.busy, None);
    assert!(http::post(a.server.port, &b.token, CALL, None)
        .await
        .is_err());
    assert!(http::post(b.server.port, &a.token, CALL, None)
        .await
        .is_err());
    stop(two.path(), b).await;
    stop(one.path(), a).await;
}

#[test]
fn a_token_is_saved_only_in_a_file_of_the_users_alone() {
    fn fails(_: &Path, _: &[u8]) -> anyhow::Result<()> {
        anyhow::bail!("no protection here")
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mcp-token.json");
    let (t, k) = token_at_start(dir.path(), false, fails);
    assert_eq!(
        (t.len(), k),
        (48, Kept::NotSaved("no protection here".into()))
    );
    assert!(!file.exists());

    let (t, k) = token_at_start(dir.path(), false, write_private);
    assert_eq!(k, Kept::Saved);
    assert_eq!(token_at_start(dir.path(), false, write_private).0, t);
    // Protected after the rename too, and again after a copy that lost it.
    let private = || {
        #[cfg(windows)]
        {
            super::acl::tests::is_private(&file)
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777 == 0o600
        }
    };
    assert!(private());
    let text = std::fs::read(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    std::fs::write(&file, &text).unwrap();
    // Said here, not left to what the temp folder passes on.
    #[cfg(windows)]
    super::acl::tests::open_to_everyone(&file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert!(!private());
    assert_eq!(token_at_start(dir.path(), false, write_private).0, t);
    assert!(private());

    // A saved one that can't be protected any more is not used.
    let (t2, k) = token_at_start(dir.path(), false, fails);
    assert!(t2 != t && matches!(k, Kept::NotSaved(_)) && !file.exists());
    // Rubbish in the file: a new token.
    std::fs::write(&file, b"{\"token\":\"\"}").unwrap();
    assert_eq!(token_at_start(dir.path(), false, write_private).0.len(), 48);
    // A new one at every start, and nothing saved.
    let a = token_at_start(dir.path(), true, write_private);
    let b = token_at_start(dir.path(), true, write_private);
    assert!(a.0 != b.0 && a.1 == Kept::EachStart && !file.exists());
}

#[test]
fn ports_are_checked_and_chosen_outside_the_systems_ranges() {
    assert!(valid_port(1024).is_ok() && valid_port(65535).is_ok());
    for bad in [0, 80, 1023, 65536, u32::MAX] {
        assert!(valid_port(bad).is_err(), "{bad}");
    }
    let p = choose_port(0).unwrap();
    assert!((20_000..30_000).contains(&p));
    // Taken on all addresses counts too.
    #[cfg(windows)]
    {
        let l = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let q = l.local_addr().unwrap().port();
        assert_eq!(bind(q).unwrap_err().port, q);
    }
}

/// A program Charon starts must not inherit the server's handles: it could outlive Charon
/// and keep the port.
#[cfg(windows)]
#[tokio::test]
async fn a_program_started_by_charon_does_not_keep_the_port() {
    let dir = tempfile::tempdir().unwrap();
    let port = choose_port(0).unwrap();
    let a = start(dir.path(), port, "a").await;
    let mut open = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    assert_eq!(ask(&mut open, &a.token).await, Some(200));
    let mut child = std::process::Command::new("ping")
        .args(["-n", "30", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    stop(dir.path(), a).await;
    drop(open);
    let again = bind_patiently(port, Duration::from_secs(1)).await;
    let _ = child.kill();
    let _ = child.wait();
    assert!(again.is_ok(), "{again:?}");
}

#[test]
fn settings_from_0_11_2_and_back() {
    let old = "[mcp]\nenabled = true\nport = 0\ndefault_tier = \"trusted\"\n";
    let mut p = crate::profile::Profile::parse(old).unwrap();
    assert!(p.mcp.enabled && p.mcp.port == 0 && !p.mcp.new_token_at_start);
    let kept = crate::profile::Profile::parse("[mcp]\nport = 8443\n").unwrap();
    assert_eq!(kept.mcp.port, 8443);
    // An older version keeps what it doesn't know (`extra`) and reads the rest.
    p.mcp.port = 24001;
    let t: toml::Table = toml::from_str(&p.to_toml().unwrap()).unwrap();
    assert_eq!(t["mcp"]["port"].as_integer(), Some(24001));
    // A window with an older copy of the settings doesn't undo them.
    let mut stale = crate::profile::Profile::parse(old).unwrap().mcp;
    stale.enabled = false;
    stale.default_tier = "read".into();
    stale.keep_server_settings(&p.mcp);
    assert!(stale.enabled && stale.port == 24001 && stale.default_tier == "read");
}

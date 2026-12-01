//! Hook events from Claude Code sessions Charon started in a terminal tab. The
//! session's `--settings` file runs `charon --agent-hook <port> <token>` for each
//! event; that process (`forward`) posts the hook's stdin JSON to this listener
//! on 127.0.0.1 and exits 0 at once, whatever happens, so a hook never holds up
//! or blocks Claude. Each session has its own token; unknown tokens are refused.

use anyhow::Result;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Largest hook body accepted (a hook's JSON carries the prompt / tool input).
const BODY_MAX: usize = 1024 * 1024;

/// Called with (token, hook JSON); false = unknown token.
pub type OnHook = Arc<dyn Fn(&str, Value) -> bool + Send + Sync>;

/// Bind 127.0.0.1 on a free port and serve until the process ends.
pub async fn listen(on_hook: OnHook) -> Result<u16> {
    let l = TcpListener::bind(("127.0.0.1", 0)).await?;
    let port = l.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((sock, _)) = l.accept().await {
            let on_hook = on_hook.clone();
            tokio::spawn(async move {
                let _ = tokio::time::timeout(Duration::from_secs(10), serve(sock, on_hook)).await;
            });
        }
    });
    Ok(port)
}

async fn serve(mut sock: TcpStream, on_hook: OnHook) -> Result<()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let (head, body_at) = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break (String::from_utf8_lossy(&buf[..p]).to_string(), p + 4);
        }
        anyhow::ensure!(buf.len() < 16 * 1024, "headers too long");
        let n = sock.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
    };
    let header = |name: &str| {
        head.lines().skip(1).find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    };
    let len: usize = header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let token = header("x-charon-token").unwrap_or_default();
    let status = if !head.starts_with("POST /hook ") {
        "404 Not Found"
    } else if len > BODY_MAX {
        "413 Payload Too Large"
    } else {
        while buf.len() < body_at + len {
            let n = sock.read(&mut tmp).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        match serde_json::from_slice::<Value>(&buf[body_at..body_at + len]) {
            Ok(v) => {
                if on_hook(&token, v) {
                    "204 No Content"
                } else {
                    "401 Unauthorized"
                }
            }
            Err(_) => "400 Bad Request",
        }
    };
    sock.write_all(
        format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
    )
    .await?;
    Ok(())
}

/// Post one hook body; the status code. Blocking and without a runtime: this
/// runs in the short-lived `--agent-hook` process, where tokio's start-up and
/// teardown cost more than the post. Windows retries a refused localhost connect
/// for ~2 s, so the connect gives up after 300 ms (Charon is not running).
pub fn post(port: u16, token: &str, body: &[u8]) -> Result<u16> {
    use std::io::{Read, Write};
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut s = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300))?;
    s.set_read_timeout(Some(Duration::from_secs(3)))?;
    s.set_write_timeout(Some(Duration::from_secs(3)))?;
    let head = format!(
        "POST /hook HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Charon-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    s.write_all(head.as_bytes())?;
    s.write_all(body)?;
    let mut resp = Vec::new();
    s.read_to_end(&mut resp)?;
    let text = String::from_utf8_lossy(&resp);
    text.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("no HTTP status"))
}

/// `charon --agent-hook <port> <token>`: forward stdin to Charon. Never fails
/// and never prints: Claude Code shows hook output and treats exit 2 as "block".
pub fn forward(args: &[String]) {
    forward_from(args, std::io::stdin())
}

fn forward_from(args: &[String], input: impl std::io::Read) {
    let mut it = args.iter().skip_while(|a| *a != "--agent-hook").skip(1);
    let (Some(port), Some(token)) = (it.next().and_then(|p| p.parse::<u16>().ok()), it.next())
    else {
        return;
    };
    let mut body = Vec::new();
    let _ = std::io::Read::read_to_end(&mut input.take(BODY_MAX as u64), &mut body);
    let _ = post(port, token, &body);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[tokio::test]
    async fn hooks_reach_the_listener_with_their_token() {
        let got: Arc<Mutex<Vec<(String, Value)>>> = Arc::default();
        let g = got.clone();
        let port = listen(Arc::new(move |tok: &str, v: Value| {
            if tok != "good" {
                return false;
            }
            g.lock().unwrap().push((tok.to_string(), v));
            true
        }))
        .await
        .unwrap();
        let body: &'static [u8] = br#"{"hook_event_name":"Stop","session_id":"s"}"#;
        let p = move |tok: &'static str, b: &'static [u8]| {
            tokio::task::spawn_blocking(move || post(port, tok, b).unwrap())
        };
        assert_eq!(p("good", body).await.unwrap(), 204);
        assert_eq!(p("bad", body).await.unwrap(), 401);
        assert_eq!(p("good", b"not json").await.unwrap(), 400);
        let v = got.lock().unwrap().clone();
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].1["hook_event_name"], "Stop");
    }

    #[test]
    fn forward_without_a_listener_returns_quietly() {
        // Port 1 is closed: nothing to post to, and no panic or error.
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        forward_from(&a(&["charon", "--agent-hook", "1", "t"]), &b"{}"[..]);
        forward_from(&a(&["charon", "--agent-hook"]), &b"{}"[..]);
    }
}

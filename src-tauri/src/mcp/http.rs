//! MCP over HTTP on 127.0.0.1, hand-rolled on tokio (no extra web dep). One POST
//! per JSON-RPC message; the bearer token guards every request. This is what an
//! HTTP MCP client (Claude Code with a `"type":"http"` server) connects to; the
//! stdio shim proxies to the same endpoint.

use super::{rpc, tools, McpShared};
use crate::AppState;
use serde_json::json;
use std::sync::Arc;
use tauri::Manager;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// What one message comes to: the JSON-RPC reply (None for a notification), and
/// for `initialize` the id the client is to send back as `Mcp-Session-Id`.
pub struct Reply {
    pub body: Option<String>,
    pub session_id: Option<String>,
}

/// Handle one JSON-RPC message end to end (shared by both transports).
/// `client` is the request's `Mcp-Session-Id`, if any.
pub async fn handle_message(
    app: &tauri::AppHandle,
    mcp: &McpShared,
    body: &str,
    client: Option<&str>,
) -> Reply {
    let req: rpc::Request = match serde_json::from_str(body) {
        Ok(r) => r,
        Err(e) => {
            return Reply {
                body: Some(
                    serde_json::to_string(&rpc::Response::err(
                        None,
                        -32700,
                        format!("parse error: {e}"),
                    ))
                    .unwrap(),
                ),
                session_id: None,
            }
        }
    };
    let mut session_id = None;
    // Notifications (no id) get no response.
    let is_notification = req.id.is_none();
    let state = app.state::<AppState>();
    let resp = match req.method.as_str() {
        "initialize" => {
            let name = rpc::client_name(&req.params);
            if let Some(name) = &name {
                *mcp.client.lock().unwrap() = Some(name.clone());
            }
            session_id = Some(mcp.register_client(name));
            rpc::Response::ok(req.id, rpc::initialize_result())
        }
        "notifications/initialized" | "notifications/cancelled" => {
            return Reply {
                body: None,
                session_id: None,
            }
        }
        "ping" => rpc::Response::ok(req.id, json!({})),
        "tools/list" => rpc::Response::ok(req.id, json!({ "tools": tools::tool_specs() })),
        "tools/call" => {
            let name = req
                .params
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let args = req
                .params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let caller = mcp.caller(client);
            super::announce_start(app, Some(&caller.name), &name, &args);
            let result = tools::call(&state, mcp, &caller, &name, args).await;
            rpc::Response::ok(req.id, result)
        }
        other => rpc::Response::err(req.id, -32601, format!("method not found: {other}")),
    };
    Reply {
        body: (!is_notification).then(|| serde_json::to_string(&resp).unwrap()),
        session_id,
    }
}

/// What stands behind the transport: the app, or a stand-in in tests.
#[async_trait::async_trait]
pub trait Service: Send + Sync + 'static {
    async fn message(&self, body: &str, client: Option<&str>) -> Reply;
    /// The client is leaving (MCP session end).
    fn left(&self, client: &str);
}

/// The app itself.
pub struct AppService {
    pub app: tauri::AppHandle,
    pub mcp: McpShared,
}

#[async_trait::async_trait]
impl Service for AppService {
    async fn message(&self, body: &str, client: Option<&str>) -> Reply {
        handle_message(&self.app, &self.mcp, body, client).await
    }
    fn left(&self, client: &str) {
        // Its claims go with it.
        let gone = self.mcp.client_gone(client);
        if !gone.is_empty() {
            tracing::info!("[charon] claims: client left, released {}", gone.join(", "));
            super::claims_changed(&self.app, &self.mcp);
        }
    }
}

/// A running server. One token for its whole life: a new token is a new server.
pub struct Server {
    pub port: u16,
    stop: tokio::sync::watch::Sender<bool>,
    accepting: tokio::task::JoinHandle<()>,
}

impl Server {
    /// Stop listening and close the connections: with the old token none goes on. A call
    /// under way still gets its answer. The port is free when this returns.
    pub async fn stop(self) {
        let _ = self.stop.send(true);
        let _ = self.accepting.await;
    }
}

/// Serve on `listener` until stopped.
pub fn serve(
    listener: std::net::TcpListener,
    token: String,
    svc: Arc<dyn Service>,
) -> anyhow::Result<Server> {
    let listener = TcpListener::from_std(listener)?;
    let port = listener.local_addr()?.port();
    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    let accepting = tokio::spawn(async move {
        let conn_stop = stopped.clone();
        loop {
            tokio::select! {
                _ = stopped.changed() => break,
                accepted = listener.accept() => {
                    if let Ok((sock, _)) = accepted {
                        let (token, svc, stop) = (token.clone(), svc.clone(), conn_stop.clone());
                        tokio::spawn(async move { let _ = serve_conn(sock, &token, &*svc, stop).await; });
                    }
                }
            }
        }
    });
    Ok(Server {
        port,
        stop,
        accepting,
    })
}

/// One keep-alive connection: read requests, check the token, reply.
async fn serve_conn(
    mut sock: TcpStream,
    token: &str,
    svc: &dyn Service,
    mut stop: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    loop {
        // Read until we have headers + the full body (Content-Length).
        let (head_end, headers, body_start) = loop {
            if let Some(pos) = find(&buf, b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&buf[..pos]).to_string();
                break (pos, headers, pos + 4);
            }
            let n = tokio::select! {
                n = sock.read(&mut tmp) => n?,
                _ = stop.changed() => 0,
            };
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
        };
        let _ = head_end;
        let len: usize = header(&headers, "content-length")
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(0);
        while buf.len() < body_start + len {
            let n = tokio::select! {
                n = sock.read(&mut tmp) => n?,
                _ = stop.changed() => 0,
            };
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        if *stop.borrow() {
            return Ok(());
        }
        let body = String::from_utf8_lossy(&buf[body_start..body_start + len]).to_string();
        let method_line = headers.lines().next().unwrap_or("");
        let authed = header(&headers, "authorization")
            .and_then(|a| a.trim().strip_prefix("Bearer "))
            .map(|t| super::token_matches(t.trim(), token))
            .unwrap_or(false);

        let client = header(&headers, "mcp-session-id").map(str::trim);
        let reply = if method_line.starts_with("OPTIONS") {
            http_response(204, "", "", None)
        } else if !authed {
            http_response(401, "text/plain", "bad or missing bearer token", None)
        } else if method_line.starts_with("DELETE") {
            if let Some(id) = client {
                svc.left(id);
            }
            http_response(204, "", "", None)
        } else if !method_line.starts_with("POST") {
            http_response(405, "text/plain", "POST or DELETE only", None)
        } else {
            let r = svc.message(&body, client).await;
            match r.body {
                Some(json) => {
                    http_response(200, "application/json", &json, r.session_id.as_deref())
                }
                None => http_response(202, "", "", None), // notification: accepted, no body
            }
        };
        sock.write_all(reply.as_bytes()).await?;

        // Consume this request's bytes; keep any pipelined remainder.
        buf.drain(..body_start + len);
        if header(&headers, "connection")
            .map(|c| c.trim().eq_ignore_ascii_case("close"))
            .unwrap_or(false)
        {
            break;
        }
    }
    Ok(())
}

fn http_response(code: u16, content_type: &str, body: &str, session_id: Option<&str>) -> String {
    let reason = match code {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        401 => "Unauthorized",
        405 => "Method Not Allowed",
        _ => "OK",
    };
    let mut r = format!("HTTP/1.1 {code} {reason}\r\n");
    if !content_type.is_empty() {
        r.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    r.push_str(&format!("Content-Length: {}\r\n", body.len()));
    if let Some(id) = session_id {
        r.push_str(&format!("Mcp-Session-Id: {id}\r\n"));
    }
    r.push_str("Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: authorization, content-type, mcp-session-id\r\nAccess-Control-Expose-Headers: mcp-session-id\r\n");
    r.push_str("\r\n");
    r.push_str(body);
    r
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn header<'a>(headers: &'a str, name: &str) -> Option<&'a str> {
    headers.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        if k.trim().eq_ignore_ascii_case(name) {
            Some(v)
        } else {
            None
        }
    })
}

/// Charon didn't take the message, so it may be sent again: nobody answered on the port,
/// or the token was refused.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct NotTaken(String);

/// Client side (used by the stdio shim): POST one message with the client's
/// `Mcp-Session-Id` (once it has one); returns the response body and any new id.
pub async fn post(
    port: u16,
    token: &str,
    body: &str,
    session_id: Option<&str>,
) -> anyhow::Result<(Option<String>, Option<String>)> {
    let mut sock = TcpStream::connect(("127.0.0.1", port))
        .await
        .map_err(|e| NotTaken(e.to_string()))?;
    let sid = session_id
        .map(|s| format!("Mcp-Session-Id: {s}\r\n"))
        .unwrap_or_default();
    let req = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\n{sid}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    sock.write_all(req.as_bytes()).await?;
    let mut resp = Vec::new();
    sock.read_to_end(&mut resp).await?;
    let text = String::from_utf8_lossy(&resp);
    let new_id = text
        .split_once("\r\n\r\n")
        .and_then(|(head, _)| header(head, "mcp-session-id"))
        .map(|v| v.trim().to_string());
    Ok((parse_response(&text)?, new_id))
}

/// Client side: the shim's client is leaving (stdin closed): end its MCP session.
pub async fn delete(port: u16, token: &str, session_id: &str) -> anyhow::Result<()> {
    let mut sock = TcpStream::connect(("127.0.0.1", port)).await?;
    let req = format!(
        "DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {token}\r\nMcp-Session-Id: {session_id}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
    sock.write_all(req.as_bytes()).await?;
    let mut resp = Vec::new();
    sock.read_to_end(&mut resp).await?;
    Ok(())
}

/// An HTTP response from the app → its JSON-RPC body (None = no body: a
/// notification). Anything but a 2xx with a JSON body is an error carrying the
/// status and body: a 401 after a token change used to be passed on as a
/// non-JSON line, which the MCP client could only report as "Tool execution failed".
pub fn parse_response(text: &str) -> anyhow::Result<Option<String>> {
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| anyhow::anyhow!("no HTTP response from Charon"))?;
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or_else(|| anyhow::anyhow!("bad HTTP status line from Charon"))?;
    let body = body.trim();
    if status == 401 {
        return Err(NotTaken(format!("Charon refused the MCP token (it was regenerated, or the config is another copy's; the proxy reads it again for each message, so retrying should work): {body}")).into());
    }
    if !(200..300).contains(&status) {
        anyhow::bail!("Charon answered HTTP {status}: {body}");
    }
    if body.is_empty() {
        return Ok(None);
    }
    serde_json::from_str::<serde_json::Value>(body).map_err(|e| {
        anyhow::anyhow!(
            "Charon sent a reply that is not JSON ({e}): {}",
            body.chars().take(200).collect::<String>()
        )
    })?;
    Ok(Some(body.to_string()))
}

pub type SharedApp = Arc<tauri::AppHandle>;

#[cfg(test)]
mod post_tests {
    use super::parse_response;

    #[test]
    fn statuses_and_bodies() {
        let ok = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"jsonrpc\":\"2.0\"}";
        assert_eq!(
            parse_response(ok).unwrap().as_deref(),
            Some("{\"jsonrpc\":\"2.0\"}")
        );
        assert_eq!(
            parse_response("HTTP/1.1 202 Accepted\r\n\r\n").unwrap(),
            None
        );
        let e = parse_response("HTTP/1.1 401 Unauthorized\r\n\r\nbad or missing bearer token")
            .unwrap_err();
        assert!(e.to_string().contains("refused the MCP token"), "{e}");
        let e = parse_response("HTTP/1.1 500 Internal Server Error\r\n\r\noops").unwrap_err();
        assert!(e.to_string().contains("HTTP 500: oops"), "{e}");
        assert!(parse_response("HTTP/1.1 200 OK\r\n\r\nnot json").is_err());
        assert!(parse_response("garbage").is_err());
    }
}

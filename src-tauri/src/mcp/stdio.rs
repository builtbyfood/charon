//! `charon --mcp-stdio`: a thin stdio↔HTTP proxy. An MCP client (that speaks
//! stdio) spawns this; it forwards each newline-delimited JSON-RPC message to the
//! running app's local HTTP endpoint and writes the reply back. The app stays the
//! single owner of sessions; this process holds no state.

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

/// How long a client that was connected waits for Charon to come back (a restart, a new
/// port or token) before its call fails.
const COMING_BACK: std::time::Duration = std::time::Duration::from_secs(8);

pub async fn run() -> anyhow::Result<()> {
    let paths = crate::paths::AppPaths::detect()?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();
    let mut relay = Relay::new(paths.data_dir);
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(resp) = relay.send(&line).await {
            stdout.write_all(resp.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    relay.leave().await;
    Ok(())
}

/// One client's way to the app. Port and token are read again for each message, so both
/// may change while the client runs.
pub struct Relay {
    data_dir: std::path::PathBuf,
    /// The id Charon gave this client at `initialize`; sent with every request, and
    /// ended (DELETE) when stdin closes, which releases the client's session claims.
    sid: Option<String>,
    pub wait: std::time::Duration,
}

impl Relay {
    pub fn new(data_dir: std::path::PathBuf) -> Self {
        Self {
            data_dir,
            sid: None,
            wait: COMING_BACK,
        }
    }

    /// The running app's endpoint: a file left behind points at nobody, or at a stranger.
    fn endpoint(&self) -> Option<super::steady::Endpoint> {
        super::steady::read_endpoint(&self.data_dir).filter(|e| e.is_live())
    }

    /// Pass one message on; the line to answer with (None: a notification).
    pub async fn send(&mut self, line: &str) -> Option<String> {
        let msg = serde_json::from_str::<serde_json::Value>(line).ok();
        let id = msg.as_ref().and_then(|v| v.get("id").cloned());
        let method = msg
            .as_ref()
            .and_then(|v| v.get("method"))
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        let until = tokio::time::Instant::now() + self.wait;
        loop {
            let why = match self.endpoint() {
                None => "Charon is not running, or its MCP server is off (start the app; Settings → MCP → enable)".to_string(),
                Some(e) => {
                    match super::http::post(e.port, &e.token, line, self.sid.as_deref()).await {
                        Ok((resp, new_id)) => {
                            if new_id.is_some() {
                                self.sid = new_id;
                            }
                            return resp;
                        }
                        Err(e) if e.is::<super::http::NotTaken>() => {
                            format!("cannot reach Charon: {e:#}")
                        }
                        Err(e) => {
                            return Some(failure(id, &method, &format!("cannot reach Charon: {e:#}")))
                        }
                    }
                }
            };
            if self.sid.is_none() || tokio::time::Instant::now() >= until {
                return Some(failure(id, &method, &why));
            }
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    }

    pub async fn leave(&mut self) {
        if let (Some(id), Some(e)) = (self.sid.take(), self.endpoint()) {
            let _ = super::http::delete(e.port, &e.token, &id).await;
        }
    }
}

/// A transport failure as the client will show it: for a tool call, a tool result
/// marked isError with the reason (clients pass that text to the agent; a JSON-RPC
/// error often ends up as a bare "Tool execution failed"); otherwise a JSON-RPC error.
pub fn failure(id: Option<serde_json::Value>, method: &str, message: &str) -> String {
    if method == "tools/call" {
        return serde_json::json!({ "jsonrpc": "2.0", "id": id, "result": super::rpc::tool_error(message) })
            .to_string();
    }
    rpc_error(id, message)
}

fn rpc_error(id: Option<serde_json::Value>, message: &str) -> String {
    serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": message } }).to_string()
}

#[cfg(test)]
mod tests {
    #[test]
    fn tool_call_failures_carry_their_reason_as_a_tool_result() {
        let v: serde_json::Value =
            serde_json::from_str(&super::failure(Some(7.into()), "tools/call", "why")).unwrap();
        assert_eq!(v["id"], 7);
        assert_eq!(v["result"]["isError"], true);
        assert_eq!(v["result"]["content"][0]["text"], "why");
        let v: serde_json::Value =
            serde_json::from_str(&super::failure(Some(8.into()), "tools/list", "why")).unwrap();
        assert_eq!(v["error"]["message"], "why");
    }
}

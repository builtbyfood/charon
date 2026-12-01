//! `charon --mcp-stdio`: a thin stdio↔HTTP proxy. An MCP client (that speaks
//! stdio) spawns this; it forwards each newline-delimited JSON-RPC message to the
//! running app's local HTTP endpoint and writes the reply back. The app stays the
//! single owner of sessions; this process holds no state.

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

pub async fn run() -> anyhow::Result<()> {
    let paths = crate::paths::AppPaths::detect()?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut stdout = tokio::io::stdout();

    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let msg = serde_json::from_str::<serde_json::Value>(&line).ok();
        let id = msg.as_ref().and_then(|v| v.get("id").cloned());
        let method = msg
            .as_ref()
            .and_then(|v| v.get("method"))
            .and_then(|m| m.as_str())
            .unwrap_or("")
            .to_string();
        let reply = match crate::mcp::read_endpoint(&paths.data_dir) {
            None => Some(failure(
                id,
                &method,
                "Charon is not running, or its MCP server is off (start the app; Settings → MCP → enable)",
            )),
            Some((port, token)) => match crate::mcp::http::post(port, &token, &line).await {
                Ok(Some(resp)) => Some(resp),
                Ok(None) => None, // notification: no reply
                Err(e) => Some(failure(id, &method, &format!("cannot reach Charon: {e:#}"))),
            },
        };
        if let Some(resp) = reply {
            stdout.write_all(resp.as_bytes()).await?;
            stdout.write_all(b"\n").await?;
            stdout.flush().await?;
        }
    }
    Ok(())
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

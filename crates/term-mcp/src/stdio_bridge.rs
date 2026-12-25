use std::io::{self, BufRead, Write};

use anyhow::Result;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::types::McpConfig;

/// Stdio-to-Localhost-HTTP MCP bridge (`my-terminal --mcp-stdio`).
/// Lets stdio-only MCP clients (Claude Desktop, Cursor stdio, Claude Code) drive the live GUI
/// `my-terminal` app so sessions appear in real-time inside isolated AI Agent Spaces!
pub async fn run_stdio_bridge(config: McpConfig) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    let mut mcp_session_id: Option<String> = None;

    for line_res in stdin.lock().lines() {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(payload) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let req_id = payload.get("id").cloned();

        match post_jsonrpc(&config, &payload, mcp_session_id.as_deref()).await {
            Ok((new_sid, Some(mut resp))) => {
                if new_sid.is_some() {
                    mcp_session_id = new_sid;
                }
                // Preserve the caller's JSON-RPC id even on HTTP 401/400 error bodies so stdio clients never hang.
                if resp.get("id").is_none_or(Value::is_null)
                    && let Some(id) = req_id
                {
                    resp["id"] = id;
                }
                writeln!(stdout, "{}", serde_json::to_string(&resp)?)?;
                stdout.flush()?;
            }
            Ok((new_sid, None)) => {
                if new_sid.is_some() {
                    mcp_session_id = new_sid;
                }
            }
            Err(err) => {
                if let Some(id) = req_id {
                    let err_resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": -32000,
                            "message": format!(
                                "无法连接到正在运行的 Tact MCP 服务 (127.0.0.1:{}): {err}。请先启动 Tact 并在设置 → MCP 服务中开启服务。",
                                config.port
                            )
                        }
                    });
                    writeln!(stdout, "{}", serde_json::to_string(&err_resp)?)?;
                    stdout.flush()?;
                }
            }
        }
    }
    Ok(())
}

async fn post_jsonrpc(
    config: &McpConfig,
    payload: &Value,
    session_id: Option<&str>,
) -> Result<(Option<String>, Option<Value>)> {
    let mut stream = TcpStream::connect(("127.0.0.1", config.port)).await?;
    let body = serde_json::to_vec(payload)?;
    let mut req = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        config.port,
        body.len()
    );
    if config.require_auth && !config.auth_token.is_empty() {
        req.push_str(&format!("Authorization: Bearer {}\r\n", config.auth_token));
    }
    if let Some(sid) = session_id {
        req.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.flush().await?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;
    let Some(split) = raw.windows(4).position(|w| w == b"\r\n\r\n") else {
        anyhow::bail!("invalid HTTP response");
    };
    let hdr_text = String::from_utf8_lossy(&raw[..split]);
    let mut resp_sid = None;
    for line in hdr_text.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("mcp-session-id")
        {
            resp_sid = Some(v.trim().to_string());
        }
    }
    let body_slice = &raw[split + 4..];
    if body_slice.is_empty() {
        return Ok((resp_sid, None));
    }
    let json_val: Value = serde_json::from_slice(body_slice)?;
    Ok((resp_sid, Some(json_val)))
}

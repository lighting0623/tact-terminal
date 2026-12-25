use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result};
use parking_lot::RwLock;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use uuid::Uuid;

use crate::protocol::handle_jsonrpc;
use crate::types::{McpBackend, McpConfig};

/// Handle controlling the live embedded localhost HTTP MCP Server.
pub struct McpServerHandle {
    pub port: u16,
    shutdown_tx: Option<oneshot::Sender<()>>,
    stopped_rx: Option<oneshot::Receiver<()>>,
}

impl McpServerHandle {
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }

    /// Stop the accept loop and await socket drop so immediately re-binding the same port
    /// never races with `EADDRINUSE`.
    pub async fn stop_and_wait(mut self) {
        self.stop();
        if let Some(rx) = self.stopped_rx.take() {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(2), rx).await;
        }
    }
}

impl Drop for McpServerHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start the embedded Streamable HTTP MCP Server on `127.0.0.1:{config.port}`.
/// Passing `port = 0` binds an OS-assigned ephemeral port (exposed via `McpServerHandle::port`).
pub async fn start_http_server(
    config: Arc<RwLock<McpConfig>>,
    backend: Arc<dyn McpBackend>,
) -> Result<McpServerHandle> {
    let requested_port = config.read().port;
    let listener = TcpListener::bind(("127.0.0.1", requested_port))
        .await
        .with_context(|| {
            format!("无法在 127.0.0.1:{requested_port} 启动内置 MCP 服务（端口可能被占用）")
        })?;
    let bound_port = listener.local_addr()?.port();

    let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
    let (stopped_tx, stopped_rx) = oneshot::channel::<()>();
    let sessions: Arc<RwLock<HashMap<String, String>>> = Arc::new(RwLock::new(HashMap::new()));

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut shutdown_rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else {
                        break;
                    };
                    let cfg = Arc::clone(&config);
                    let be = Arc::clone(&backend);
                    let sess = Arc::clone(&sessions);
                    tokio::spawn(async move {
                        let _ = handle_http_connection(stream, cfg, be, sess).await;
                    });
                }
            }
        }
        drop(listener);
        let _ = stopped_tx.send(());
    });

    Ok(McpServerHandle {
        port: bound_port,
        shutdown_tx: Some(shutdown_tx),
        stopped_rx: Some(stopped_rx),
    })
}

async fn handle_http_connection(
    mut stream: TcpStream,
    config: Arc<RwLock<McpConfig>>,
    backend: Arc<dyn McpBackend>,
    sessions: Arc<RwLock<HashMap<String, String>>>,
) -> Result<()> {
    // Read HTTP request header + body (supports both Content-Length and Transfer-Encoding: chunked)
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut tmp).await?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_double_crlf(&buf) {
            break pos;
        }
        if buf.len() > 64 * 1024 {
            write_http_json(
                &mut stream,
                431,
                "Header Too Large",
                None,
                &json!({"error": "header too large"}),
            )
            .await?;
            return Ok(());
        }
    };

    let header_str = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or_default();
    let mut req_parts = request_line.split_whitespace();
    let method = req_parts.next().unwrap_or("GET").to_string();
    let path = req_parts.next().unwrap_or("/").to_string();

    let mut headers: HashMap<String, String> = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let is_chunked = headers
        .get("transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    let body_start = header_end + 4;
    let body_bytes: Vec<u8> = if is_chunked {
        read_chunked_body(&mut stream, &mut buf, body_start).await?
    } else {
        let content_len: usize = headers
            .get("content-length")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
            .min(8 * 1024 * 1024);
        while buf.len() < body_start + content_len {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        buf[body_start..buf.len().min(body_start + content_len)].to_vec()
    };

    // CORS preflight
    if method == "OPTIONS" {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, DELETE, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization, Accept, Mcp-Session-Id, X-MCP-Token, X-Client-Name\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    // Health check endpoint
    if method == "GET" && path == "/health" {
        let cfg_snap = config.read().clone();
        write_http_json(
            &mut stream,
            200,
            "OK",
            None,
            &json!({
                "status": "ok",
                "server": "tact-mcp",
                "port": cfg_snap.port,
                "policy": cfg_snap.policy
            }),
        )
        .await?;
        return Ok(());
    }

    // The token opens the door from anywhere. Without it, it depends on whether one is needed, and
    // web sites stay out in any case.
    let cfg_snap = config.read().clone();
    let token = headers
        .get("authorization")
        .and_then(|v| {
            v.strip_prefix("Bearer ")
                .or_else(|| v.strip_prefix("bearer "))
        })
        .or_else(|| headers.get("x-mcp-token").map(String::as_str))
        .unwrap_or_default();
    let has_token = !cfg_snap.auth_token.is_empty() && token == cfg_snap.auth_token;
    let needs_token = cfg_snap.require_auth && !cfg_snap.auth_token.is_empty();
    let refusal = match (has_token, needs_token) {
        (true, _) => None,
        (false, true) => Some((
            401,
            "Unauthorized",
            "Unauthorized: invalid or missing Bearer token",
        )),
        (false, false) if !is_from_this_computer(&headers) => {
            Some((403, "Forbidden", "Forbidden: web pages need the token"))
        }
        (false, false) => None,
    };
    if let Some((status, reason, message)) = refusal {
        write_http_json(
            &mut stream,
            status,
            reason,
            None,
            &json!({
                "jsonrpc": "2.0",
                "id": null,
                "error": { "code": -32001, "message": message }
            }),
        )
        .await?;
        return Ok(());
    }

    let is_mcp_path = path == "/mcp" || path == "/" || path.starts_with("/mcp?");
    if !is_mcp_path {
        write_http_json(
            &mut stream,
            404,
            "Not Found",
            None,
            &json!({"error": "POST /mcp with JSON-RPC 2.0 payload"}),
        )
        .await?;
        return Ok(());
    }

    // MCP 2025-03-26 Streamable HTTP: DELETE /mcp terminates a client session cleanly.
    if method == "DELETE" {
        if let Some(sid) = headers.get("mcp-session-id") {
            sessions.write().remove(sid);
        }
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    // MCP 2025-03-26 Streamable HTTP: servers without standalone GET SSE streams return 405.
    if method == "GET" {
        let resp = "HTTP/1.1 405 Method Not Allowed\r\nAllow: POST, DELETE, OPTIONS\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    if method != "POST" {
        write_http_json(
            &mut stream,
            405,
            "Method Not Allowed",
            None,
            &json!({"error": "Use POST /mcp for JSON-RPC 2.0 requests"}),
        )
        .await?;
        return Ok(());
    }

    let payload: Value = match serde_json::from_slice(&body_bytes) {
        Ok(v) => v,
        Err(err) => {
            write_http_json(
                &mut stream,
                400,
                "Bad Request",
                None,
                &json!({
                    "jsonrpc": "2.0",
                    "id": null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                }),
            )
            .await?;
            return Ok(());
        }
    };

    // Track MCP session ID -> client name (e.g. "Claude", "Cursor", "Antigravity")
    let mut session_id = headers.get("mcp-session-id").cloned();
    let mut register_init_if_needed = |msg: &Value| {
        if msg.get("method").and_then(Value::as_str) == Some("initialize") {
            let sid = session_id
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let cname = msg
                .pointer("/params/clientInfo/name")
                .and_then(Value::as_str)
                .or_else(|| headers.get("x-client-name").map(String::as_str))
                .unwrap_or("AI Agent")
                .to_string();
            sessions.write().insert(sid.clone(), cname);
            session_id = Some(sid);
        }
    };
    if let Value::Array(ref items) = payload {
        for item in items {
            register_init_if_needed(item);
        }
    } else {
        register_init_if_needed(&payload);
    }

    let client_name = session_id
        .as_deref()
        .and_then(|sid| sessions.read().get(sid).cloned())
        .or_else(|| headers.get("x-client-name").cloned())
        .unwrap_or_else(|| cfg_snap.default_agent_space.clone());

    // Handle both single JSON-RPC object and JSON-RPC 2.0 batch arrays
    if let Value::Array(items) = payload {
        let mut responses = Vec::new();
        for item in items {
            if let Some(resp) = handle_jsonrpc(item, &client_name, &cfg_snap, &backend).await {
                responses.push(resp);
            }
        }
        if responses.is_empty() {
            write_http_accepted(&mut stream, session_id.as_deref()).await?;
        } else {
            write_http_json(
                &mut stream,
                200,
                "OK",
                session_id.as_deref(),
                &Value::Array(responses),
            )
            .await?;
        }
        return Ok(());
    }

    match handle_jsonrpc(payload, &client_name, &cfg_snap, &backend).await {
        Some(resp) => {
            write_http_json(&mut stream, 200, "OK", session_id.as_deref(), &resp).await?;
        }
        None => {
            write_http_accepted(&mut stream, session_id.as_deref()).await?;
        }
    }
    Ok(())
}

async fn read_chunked_body(
    stream: &mut TcpStream,
    buf: &mut Vec<u8>,
    mut cursor: usize,
) -> Result<Vec<u8>> {
    const MAX_BODY: usize = 8 * 1024 * 1024;
    let mut out = Vec::new();
    let mut tmp = [0u8; 4096];

    loop {
        let line_end = loop {
            if let Some(rel) = buf[cursor..].windows(2).position(|w| w == b"\r\n") {
                break cursor + rel;
            }
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                return Ok(out);
            }
            buf.extend_from_slice(&tmp[..n]);
            if buf.len() > MAX_BODY + 64 * 1024 {
                anyhow::bail!("chunked body too large");
            }
        };

        let size_line = String::from_utf8_lossy(&buf[cursor..line_end]);
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16).unwrap_or(0);
        cursor = line_end + 2;

        if chunk_len == 0 {
            break;
        }
        if out.len().saturating_add(chunk_len) > MAX_BODY {
            anyhow::bail!("chunked body exceeds 8MB limit");
        }
        while buf.len() < cursor + chunk_len + 2 {
            let n = stream.read(&mut tmp).await?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let end = (cursor + chunk_len).min(buf.len());
        out.extend_from_slice(&buf[cursor..end]);
        cursor = (cursor + chunk_len + 2).min(buf.len());
    }

    Ok(out)
}

/// Whether a request comes from a program on this computer and not from a web site that is open in
/// a browser here. Its pages can reach local ports too, and only these headers give them away.
fn is_from_this_computer(headers: &HashMap<String, String>) -> bool {
    let is_local = |authority: &str| {
        let host = match authority.strip_prefix('[') {
            Some(v6) => v6.split(']').next(),
            None => authority.split(':').next(),
        };
        matches!(host, Some("localhost" | "127.0.0.1" | "::1"))
    };
    let origin = headers.get("origin").map(|o| o.to_ascii_lowercase());
    let host = headers.get("host").map(|h| h.to_ascii_lowercase());
    origin.is_none_or(|origin| match origin.split_once("://") {
        Some(("http" | "https", authority)) => is_local(authority),
        // The windows of desktop apps have schemes of their own, which no web site can use.
        Some(_) => true,
        // "null" is what a page in a sandbox sends.
        None => false,
    }) && host.is_none_or(|host| is_local(&host))
}

async fn write_http_accepted(stream: &mut TcpStream, session_id: Option<&str>) -> Result<()> {
    let mut hdr = String::from(
        "HTTP/1.1 202 Accepted\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\nContent-Length: 0\r\nConnection: close\r\n",
    );
    if let Some(sid) = session_id {
        hdr.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
    hdr.push_str("\r\n");
    stream.write_all(hdr.as_bytes()).await?;
    stream.flush().await?;
    Ok(())
}

async fn write_http_json(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    session_id: Option<&str>,
    body: &Value,
) -> Result<()> {
    let bytes = serde_json::to_vec(body)?;
    let mut header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Expose-Headers: Mcp-Session-Id\r\nContent-Length: {}\r\nConnection: close\r\n",
        bytes.len()
    );
    if let Some(sid) = session_id {
        header.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
    header.push_str("\r\n");
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&bytes).await?;
    stream.flush().await?;
    Ok(())
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_sites_are_told_apart_from_local_programs() {
        let headers = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|&(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        for fine in [
            &[][..],
            &[("host", "127.0.0.1:23847")],
            &[("host", "LocalHost:23847")],
            &[("host", "[::1]:23847"), ("origin", "http://[::1]:5173")],
            &[("host", "127.0.0.1"), ("origin", "http://localhost:6274")],
            &[
                ("host", "127.0.0.1"),
                ("origin", "vscode-file://vscode-app"),
            ],
        ] {
            assert!(is_from_this_computer(&headers(fine)), "{fine:?}");
        }
        for site in [
            &[
                ("host", "127.0.0.1:23847"),
                ("origin", "https://example.com"),
            ][..],
            &[("host", "127.0.0.1"), ("origin", "null")],
            &[
                ("host", "127.0.0.1"),
                ("origin", "https://localhost.example.com"),
            ],
            &[
                ("host", "127.0.0.1"),
                ("origin", "http://127.0.0.1.example.com:80"),
            ],
            // A name of the site's own that leads here.
            &[("host", "example.com:23847")],
            &[
                ("host", "example.com:23847"),
                ("origin", "http://example.com:23847"),
            ],
        ] {
            assert!(!is_from_this_computer(&headers(site)), "{site:?}");
        }
    }
}

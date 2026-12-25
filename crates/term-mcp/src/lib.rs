pub mod http_server;
pub mod protocol;
pub mod stdio_bridge;
pub mod types;

pub use http_server::{McpServerHandle, start_http_server};
pub use protocol::{MCP_PROTOCOL_VERSION, handle_jsonrpc, tool_definitions};
pub use stdio_bridge::run_stdio_bridge;
pub use types::{
    McpApprovalRequest, McpAuditEntry, McpAuditStatus, McpBackend, McpConfig, McpSecurityPolicy,
    TargetPolicyInfo, generate_token,
};

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use anyhow::Result;
    use async_trait::async_trait;
    use parking_lot::Mutex;
    use serde_json::{Value, json};

    use super::*;

    struct MockBackend {
        answer: Mutex<Option<bool>>,
        audits: Mutex<Vec<McpAuditEntry>>,
        asked: Mutex<Vec<McpApprovalRequest>>,
        group: &'static str,
        is_powershell: bool,
    }

    impl MockBackend {
        fn new(approves: bool, group: &'static str) -> Arc<Self> {
            Arc::new(Self {
                answer: Mutex::new(Some(approves)),
                audits: Mutex::default(),
                asked: Mutex::default(),
                group,
                is_powershell: false,
            })
        }

        /// Whether the call went through.
        async fn call(self: &Arc<Self>, cfg: &McpConfig, tool: &str, arguments: Value) -> bool {
            let backend: Arc<dyn McpBackend> = self.clone();
            let request = json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": tool, "arguments": arguments }
            });
            let reply = handle_jsonrpc(request, "Claude", cfg, &backend)
                .await
                .expect("reply");
            reply["result"]["isError"] == false
        }

        fn times_asked(&self) -> usize {
            self.asked.lock().len()
        }
    }

    #[async_trait]
    impl McpBackend for MockBackend {
        async fn list_workspaces(&self) -> Result<Value> {
            Ok(json!([{"name": "默认工作区", "kind": "user"}]))
        }
        async fn list_groups(&self) -> Result<Value> {
            Ok(json!([{"name": "生产环境", "is_production": true}]))
        }
        async fn list_hosts(&self, _g: Option<&str>, _q: Option<&str>) -> Result<Value> {
            Ok(json!([{"name": "prod-1", "group": "生产环境"}]))
        }
        async fn connect_host(&self, host: &str, agent: &str) -> Result<Value> {
            Ok(json!({"session_id": "sess-1", "host": host, "space": agent}))
        }
        async fn list_sessions(&self) -> Result<Value> {
            Ok(json!([]))
        }
        async fn run_command(
            &self,
            _sid: &str,
            cmd: &str,
            _cwd: Option<&str>,
            _t: u64,
            _agent: &str,
        ) -> Result<Value> {
            Ok(json!({"command": cmd, "stdout": "ok\n", "exit_code": 0}))
        }
        async fn read_recent_blocks(&self, _sid: &str, _limit: usize) -> Result<Value> {
            Ok(json!([]))
        }
        async fn sftp_list(&self, _sid: &str, _path: &str) -> Result<Value> {
            Ok(json!([]))
        }
        async fn sftp_read_file(&self, _sid: &str, _path: &str, _max: usize) -> Result<Value> {
            Ok(json!({"content": "hello"}))
        }
        async fn sftp_write_file(
            &self,
            _sid: &str,
            _path: &str,
            _content: &str,
            _agent: &str,
        ) -> Result<Value> {
            Ok(json!({"written": 5}))
        }
        async fn sftp_upload(&self, _sid: &str, _l: &str, _r: &str) -> Result<Value> {
            Ok(json!({"uploaded": 1}))
        }
        async fn sftp_download(&self, _sid: &str, _r: &str, _l: Option<&str>) -> Result<Value> {
            Ok(json!({"saved": "/tmp/a"}))
        }
        async fn list_snippets(&self) -> Result<Value> {
            Ok(json!([]))
        }
        async fn close_session(&self, _sid: &str) -> Result<Value> {
            Ok(json!({"closed": true}))
        }
        async fn target_policy_info(&self, _ref: &str) -> Option<TargetPolicyInfo> {
            Some(TargetPolicyInfo {
                session_id: None,
                host_name: "prod-1".into(),
                group_name: self.group.into(),
                is_production: self.group == "生产环境",
                cwd: Some("/srv/app".into()),
                is_powershell: self.is_powershell,
            })
        }
        async fn request_approval(&self, req: McpApprovalRequest) -> Option<bool> {
            self.asked.lock().push(req);
            *self.answer.lock()
        }
        fn record_audit(&self, entry: McpAuditEntry) {
            self.audits.lock().push(entry);
        }
    }

    #[tokio::test]
    async fn mcp_protocol_enforces_approval_policy_and_audits() {
        let mock = MockBackend::new(false, "生产环境");
        let backend: Arc<dyn McpBackend> = mock.clone();
        let cfg = McpConfig::default();

        // 1. Initialize & tools/list
        let init = handle_jsonrpc(
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            "Claude",
            &cfg,
            &backend,
        )
        .await
        .expect("init");
        assert_eq!(init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);

        let tools = handle_jsonrpc(
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
            "Claude",
            &cfg,
            &backend,
        )
        .await
        .expect("tools");
        assert!(tools["result"]["tools"].as_array().unwrap().len() >= 14);

        // 2. Read-only command auto-allowed even when the user would say no!
        let ro = handle_jsonrpc(
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": { "name": "run_command", "arguments": { "session_id": "sess-1", "command": "df -h" } }
            }),
            "Claude",
            &cfg,
            &backend,
        )
        .await
        .expect("ro");
        assert_eq!(ro["result"]["isError"], false);

        // 3. Risky command denied when user clicks Deny
        let denied = handle_jsonrpc(
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "run_command", "arguments": { "session_id": "sess-1", "command": "rm -rf /tmp/foo" } }
            }),
            "Claude",
            &cfg,
            &backend,
        )
        .await
        .expect("denied");
        assert_eq!(denied["result"]["isError"], true);
        let text = |reply: &Value| reply["result"]["content"][0]["text"].to_string();
        assert!(text(&denied).contains("拒绝"));

        // ... or when nobody answers, which is not the same as a no
        *mock.answer.lock() = None;
        let unanswered = handle_jsonrpc(
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "run_command", "arguments": { "session_id": "sess-1", "command": "rm -rf /tmp/foo" } }
            }),
            "Claude",
            &cfg,
            &backend,
        )
        .await
        .expect("unanswered");
        assert_eq!(unanswered["result"]["isError"], true);
        assert!(text(&unanswered).contains("没有回应"));

        // 4. Risky command succeeds once user approves
        *mock.answer.lock() = Some(true);
        let ok = handle_jsonrpc(
            json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": { "name": "run_command", "arguments": { "session_id": "sess-1", "command": "systemctl restart nginx" } }
            }),
            "Claude",
            &cfg,
            &backend,
        )
        .await
        .expect("approved");
        assert_eq!(ok["result"]["isError"], false);
        assert_eq!(mock.audits.lock().len(), 4);
    }

    #[tokio::test]
    async fn what_only_looks_harmless_is_asked_about() {
        let mock = MockBackend::new(false, "生产环境");
        let cfg = McpConfig::default();
        for (at, command) in [
            "env rm x",
            "ls & rm x",
            "awk 'BEGIN { system(\"rm x\") }'",
            "sort -o x /dev/null",
            "sed -ri s/80/81/ nginx.conf",
            "cat <(rm x)",
            "find . -exec rm {} +",
        ]
        .iter()
        .enumerate()
        {
            let arguments = json!({ "session_id": "s", "command": command });
            assert!(
                !mock.call(&cfg, "run_command", arguments).await,
                "{command}"
            );
            assert_eq!(mock.times_asked(), at + 1, "{command}");
        }
        let arguments = json!({ "session_id": "s", "command": "df -h 2>/dev/null | sort" });
        assert!(mock.call(&cfg, "run_command", arguments).await);
        assert_eq!(mock.times_asked(), 7);
    }

    #[tokio::test]
    async fn the_question_says_where_and_what() {
        let mock = MockBackend::new(true, "生产环境");
        let cfg = McpConfig::default();
        let command = json!({ "session_id": "s", "command": "rm -r *" });
        mock.call(&cfg, "run_command", command.clone()).await;
        let mut elsewhere = command;
        elsewhere["cwd"] = json!("/etc");
        mock.call(&cfg, "run_command", elsewhere).await;
        let upload =
            json!({ "session_id": "s", "local_path": "/Users/me/key", "remote_dir": "/tmp" });
        mock.call(&cfg, "sftp_upload", upload).await;

        let asked = mock.asked.lock();
        assert_eq!(asked[0].cwd.as_deref(), Some("/srv/app"));
        assert_eq!(asked[1].cwd.as_deref(), Some("/etc"));
        assert_eq!(
            asked[2].command_or_detail,
            "上传本机的 /Users/me/key 到 /tmp"
        );
    }

    #[tokio::test]
    async fn only_downloads_to_the_usual_folder_go_unasked() {
        let mock = MockBackend::new(false, "默认分组");
        let mut cfg = McpConfig::default();
        let usual = json!({ "session_id": "s", "remote_path": "/tmp/.zshrc" });
        let mut elsewhere = usual.clone();
        elsewhere["local_dir"] = json!("/Users/me");

        assert!(mock.call(&cfg, "sftp_download", usual.clone()).await);
        assert_eq!(mock.times_asked(), 0);
        assert!(!mock.call(&cfg, "sftp_download", elsewhere.clone()).await);
        cfg.policy = McpSecurityPolicy::GroupAllowlist;
        assert!(!mock.call(&cfg, "sftp_download", elsewhere).await);
        cfg.policy = McpSecurityPolicy::ReadOnlyOnly;
        assert!(!mock.call(&cfg, "sftp_download", usual).await);
        assert_eq!(mock.times_asked(), 3);
    }

    #[tokio::test]
    async fn powershell_reads_a_command_in_its_own_way() {
        let mut mock = MockBackend::new(false, "本机");
        let inner = Arc::get_mut(&mut mock).expect("nobody else has it so far");
        inner.is_powershell = true;
        let cfg = McpConfig::default();
        let run = |command: &str| json!({ "session_id": "s", "command": command });
        let looks = run(r"Get-ChildItem C:\data");
        assert!(mock.call(&cfg, "run_command", looks).await);
        assert_eq!(mock.times_asked(), 0);
        // The quoted text ends with the `\`, and what follows is run.
        let hides = run(r#"echo "\"; Remove-Item C:\data #""#);
        assert!(!mock.call(&cfg, "run_command", hides).await);
        assert_eq!(mock.times_asked(), 1);
    }

    #[tokio::test]
    async fn full_access_asks_about_nothing_and_logs_everything() {
        let cfg = McpConfig {
            policy: McpSecurityPolicy::FullAccess,
            allowed_groups: Vec::new(),
            ..McpConfig::default()
        };
        // Whoever would be asked says no.
        let mock = MockBackend::new(false, "生产环境");
        for (tool, arguments) in [
            (
                "run_command",
                json!({ "session_id": "s", "command": "rm -rf /srv/app" }),
            ),
            (
                "sftp_write_file",
                json!({ "session_id": "s", "path": "/etc/hosts", "content": "x" }),
            ),
            (
                "sftp_upload",
                json!({ "session_id": "s", "local_path": "x", "remote_dir": "/tmp" }),
            ),
            (
                "sftp_download",
                json!({ "session_id": "s", "remote_path": "/tmp/x", "local_dir": "/Users/me" }),
            ),
        ] {
            assert!(mock.call(&cfg, tool, arguments).await, "{tool}");
        }
        assert_eq!(mock.times_asked(), 0);
        let audits = mock.audits.lock();
        assert_eq!(audits.len(), 4);
        assert!(audits.iter().all(|a| a.status == McpAuditStatus::Allowed));
        assert_eq!(audits[0].risk, Some(term_core::CommandRisk::HighRisk));

        // Nobody gets it without choosing it.
        assert_eq!(McpConfig::default().policy, McpSecurityPolicy::ApproveRisky);
    }

    #[tokio::test]
    async fn hosts_off_the_list_cannot_be_read_either() {
        let cfg = McpConfig {
            policy: McpSecurityPolicy::GroupAllowlist,
            allowed_groups: vec!["测试环境".into()],
            ..McpConfig::default()
        };
        let arguments = json!({
            "session_id": "s", "host": "h", "command": "ls", "path": "/etc/passwd",
            "remote_path": "/etc/passwd", "remote_dir": "/tmp", "local_path": "x"
        });
        let tools = [
            "connect_host",
            "run_command",
            "read_recent_blocks",
            "sftp_list",
            "sftp_read_file",
            "sftp_write_file",
            "sftp_upload",
            "sftp_download",
            "close_session",
        ];
        for (group, allowed) in [("生产环境", false), ("测试环境/压测", true)] {
            // Whoever is not on the list is turned away without a question.
            let mock = MockBackend::new(!allowed, group);
            for tool in tools {
                let went_through = mock.call(&cfg, tool, arguments.clone()).await;
                assert_eq!(went_through, allowed, "{group} {tool}");
            }
            assert_eq!(mock.times_asked(), 0);
        }
    }

    #[tokio::test]
    async fn http_server_streamable_mcp_end_to_end_chunked_batch_auth_and_restart() {
        use parking_lot::RwLock;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpStream;

        async fn send_raw(port: u16, raw: &str) -> String {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            stream.write_all(raw.as_bytes()).await.unwrap();
            stream.flush().await.unwrap();
            let mut buf = Vec::new();
            stream.read_to_end(&mut buf).await.unwrap();
            String::from_utf8_lossy(&buf).into_owned()
        }

        let mock = MockBackend::new(true, "生产环境");
        let backend: Arc<dyn McpBackend> = mock.clone();
        let cfg = Arc::new(RwLock::new(McpConfig {
            port: 0,
            auth_token: "mt_test_secret".into(),
            require_auth: true,
            ..McpConfig::default()
        }));

        let handle = start_http_server(Arc::clone(&cfg), Arc::clone(&backend))
            .await
            .expect("start mcp http");
        let port = handle.port;
        assert!(port > 0);

        // 1. Health endpoint
        let health = send_raw(
            port,
            "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(health.starts_with("HTTP/1.1 200 OK"));
        assert!(health.contains("tact-mcp"));

        // 2. Unauthorized without Bearer token
        let unauth = send_raw(
            port,
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        )
        .await;
        assert!(unauth.starts_with("HTTP/1.1 401 Unauthorized"));

        // 3. GET /mcp returns 405 Method Not Allowed per MCP 2025-03-26 spec
        let get_mcp = send_raw(
            port,
            "GET /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer mt_test_secret\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(get_mcp.starts_with("HTTP/1.1 405 Method Not Allowed"));

        // 4. Chunked-encoded initialize + Mcp-Session-Id
        let init_body = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"Claude Code"}}}"#;
        let chunked_req = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer mt_test_secret\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
            init_body.len(),
            init_body
        );
        let init_resp = send_raw(port, &chunked_req).await;
        assert!(init_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(init_resp.contains("Mcp-Session-Id:"));
        let sid = init_resp
            .lines()
            .find_map(|l| l.strip_prefix("Mcp-Session-Id: "))
            .unwrap()
            .trim()
            .to_string();

        // 5. JSON-RPC batch (resources/list + prompts/list + tools/list)
        let batch_body = r#"[{"jsonrpc":"2.0","id":2,"method":"resources/list"},{"jsonrpc":"2.0","id":3,"method":"prompts/list"}]"#;
        let batch_req = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer mt_test_secret\r\nMcp-Session-Id: {sid}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{batch_body}",
            batch_body.len()
        );
        let batch_resp = send_raw(port, &batch_req).await;
        assert!(batch_resp.starts_with("HTTP/1.1 200 OK"));
        assert!(batch_resp.contains("\"resources\":[]"));
        assert!(batch_resp.contains("\"prompts\":[]"));

        // 6. DELETE /mcp closes session with 204
        let del_resp = send_raw(
            port,
            &format!(
                "DELETE /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer mt_test_secret\r\nMcp-Session-Id: {sid}\r\nConnection: close\r\n\r\n"
            ),
        )
        .await;
        assert!(del_resp.starts_with("HTTP/1.1 204 No Content"));

        // 7. Stop and immediately re-bind exact same port with zero EADDRINUSE race!
        handle.stop_and_wait().await;
        cfg.write().port = port;
        let handle2 = start_http_server(Arc::clone(&cfg), Arc::clone(&backend))
            .await
            .expect("restart on exact same port");
        assert_eq!(handle2.port, port);
        handle2.stop_and_wait().await;
    }
}

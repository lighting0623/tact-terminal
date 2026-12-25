use std::sync::Arc;
use std::time::Instant;

use chrono::Local;
use serde_json::{Value, json};
use term_core::{CommandAssessment, CommandRisk, classify_command, classify_powershell};
use uuid::Uuid;

use crate::types::{
    McpApprovalRequest, McpAuditEntry, McpAuditStatus, McpBackend, McpConfig, McpSecurityPolicy,
};

pub const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

/// Dispatch a single JSON-RPC 2.0 MCP message (`initialize`, `tools/list`, `tools/call`, `ping`).
/// Returns `None` for JSON-RPC notifications (messages without an `id`).
pub async fn handle_jsonrpc(
    payload: Value,
    client_name: &str,
    config: &McpConfig,
    backend: &Arc<dyn McpBackend>,
) -> Option<Value> {
    let id = payload.get("id").cloned();
    let method = payload
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = payload.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications do not receive a JSON-RPC response object.
    if id.is_none() || method.starts_with("notifications/") {
        return None;
    }
    let id = id.unwrap_or(Value::Null);

    match method {
        "initialize" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false }
                },
                "serverInfo": {
                    "name": "tact",
                    "version": env!("CARGO_PKG_VERSION")
                },
                "instructions": "Built-in MCP server for Tact. Reuse the user's saved SSH hosts, JumpServer bastions, and encrypted local vault credentials inside isolated AI Agent Spaces without exposing raw secrets."
            }
        })),
        "ping" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {}
        })),
        "tools/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": tool_definitions()
            }
        })),
        "resources/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "resources": []
            }
        })),
        "prompts/list" => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "prompts": []
            }
        })),
        "tools/call" => {
            let tool_name = params
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let args = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));

            let result = execute_tool_call(tool_name, &args, client_name, config, backend).await;
            Some(json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result
            }))
        }
        other => Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": -32601,
                "message": format!("Method not found: {other}")
            }
        })),
    }
}

async fn execute_tool_call(
    tool: &str,
    args: &Value,
    client_name: &str,
    config: &McpConfig,
    backend: &Arc<dyn McpBackend>,
) -> Value {
    let started = Instant::now();
    let text = |key: &str| args.get(key).and_then(Value::as_str).unwrap_or_default();
    let agent_name = Some(text("agent_name"))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(client_name);

    // 1. Evaluate policy & interactive approval before anything is done.
    let target_ref = match tool {
        "connect_host" => text("host"),
        _ => text("session_id"),
    };
    let target = if target_ref.is_empty() {
        None
    } else {
        backend.target_policy_info(target_ref).await
    };
    let target_host = match &target {
        Some(info) => info.host_name.clone(),
        None if target_ref.is_empty() => "-".into(),
        None => target_ref.to_string(),
    };
    let group = target
        .as_ref()
        .map_or("未知分组", |info| info.group_name.as_str());
    let is_production = target.as_ref().is_some_and(|info| info.is_production);
    let summary = summarize(tool, &text);
    let mut risk = None;
    let record = |summary: String, risk, status| {
        backend.record_audit(McpAuditEntry {
            id: Uuid::new_v4(),
            timestamp: Local::now(),
            client_name: agent_name.to_string(),
            tool: tool.to_string(),
            target_host: target_host.clone(),
            summary,
            risk,
            status,
            duration_ms: started.elapsed().as_millis() as u64,
        });
    };

    // Reading from a host is access to it as well. A host that is not known fails further down.
    let on_a_host = target.is_some() || (tool != "connect_host" && !target_ref.is_empty());
    if on_a_host
        && config.policy == McpSecurityPolicy::GroupAllowlist
        && !group_in_allowlist(group, &config.allowed_groups)
    {
        record(
            format!("{summary}（分组「{group}」不在 MCP 白名单中）"),
            risk,
            McpAuditStatus::Denied,
        );
        return tool_error(&format!(
            "安全策略拒绝：主机分组「{group}」未加入 MCP 白名单（可在设置 → MCP 服务中放行）"
        ));
    }

    let writes = |reason: &str| CommandAssessment {
        risk: CommandRisk::StandardWrite,
        reason: reason.into(),
        matched_rule: Some(tool.to_string()),
    };
    let question = match tool {
        "run_command" => {
            let assessment = match target.as_ref().is_some_and(|info| info.is_powershell) {
                true => classify_powershell(text("command")),
                false => classify_command(text("command")),
            };
            risk = Some(assessment.risk);
            let needs_approval = match config.policy {
                McpSecurityPolicy::ApproveRisky | McpSecurityPolicy::ReadOnlyOnly => {
                    assessment.risk != CommandRisk::SafeReadOnly
                }
                McpSecurityPolicy::GroupAllowlist => {
                    assessment.risk == CommandRisk::HighRisk
                        || (is_production && assessment.risk != CommandRisk::SafeReadOnly)
                }
                McpSecurityPolicy::FullAccess => false,
            };
            needs_approval.then_some(assessment)
        }
        "sftp_write_file" | "sftp_upload" => {
            risk = Some(CommandRisk::StandardWrite);
            let needs_approval = match config.policy {
                McpSecurityPolicy::ApproveRisky | McpSecurityPolicy::ReadOnlyOnly => true,
                McpSecurityPolicy::GroupAllowlist => is_production,
                McpSecurityPolicy::FullAccess => false,
            };
            needs_approval.then(|| writes("修改远端服务器上的文件，同名文件会被覆盖"))
        }
        // The downloads folder is there for this. In other places a new file can do harm, for
        // example as a program that is started at login.
        "sftp_download" => {
            risk = Some(CommandRisk::StandardWrite);
            let needs_approval = match config.policy {
                McpSecurityPolicy::ApproveRisky | McpSecurityPolicy::GroupAllowlist => {
                    !text("local_dir").trim().is_empty()
                }
                McpSecurityPolicy::ReadOnlyOnly => true,
                McpSecurityPolicy::FullAccess => false,
            };
            needs_approval.then(|| writes("在本机写入文件"))
        }
        _ => None,
    };
    let mut audit_status = McpAuditStatus::Allowed;
    if let Some(assessment) = question {
        let cwd = match tool {
            "run_command" => Some(text("cwd").trim().to_string())
                .filter(|cwd| !cwd.is_empty())
                .or_else(|| target.as_ref().and_then(|info| info.cwd.clone())),
            _ => None,
        };
        let answer = backend
            .request_approval(McpApprovalRequest {
                id: Uuid::new_v4(),
                session_id: target.as_ref().and_then(|info| info.session_id),
                client_name: agent_name.to_string(),
                tool: tool.to_string(),
                target_host: target_host.clone(),
                host_group: group.to_string(),
                is_production,
                command_or_detail: summary.clone(),
                cwd,
                assessment,
            })
            .await;
        if answer != Some(true) {
            record(summary, risk, McpAuditStatus::Denied);
            return tool_error(match answer {
                Some(_) => "用户拒绝了这次操作",
                None => "用户没有回应，这次操作没有执行",
            });
        }
        audit_status = McpAuditStatus::Approved;
    }

    // 2. Dispatch to live terminal backend
    let call_res = match tool {
        "list_workspaces" => backend.list_workspaces().await,
        "list_groups" => backend.list_groups().await,
        "list_hosts" => {
            let group = args.get("group").and_then(Value::as_str);
            let query = args.get("query").and_then(Value::as_str);
            backend.list_hosts(group, query).await
        }
        "connect_host" => {
            let host = args.get("host").and_then(Value::as_str).unwrap_or_default();
            if host.trim().is_empty() {
                Err(anyhow::anyhow!("缺少必填参数 host（主机名称或 ID）"))
            } else {
                backend.connect_host(host, agent_name).await
            }
        }
        "list_sessions" => backend.list_sessions().await,
        "run_command" => {
            let session_id = args
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let command = args
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let cwd = args.get("cwd").and_then(Value::as_str);
            let timeout_secs = args
                .get("timeout_secs")
                .and_then(Value::as_u64)
                .unwrap_or(30)
                .clamp(1, 300);
            if session_id.trim().is_empty() || command.trim().is_empty() {
                Err(anyhow::anyhow!("缺少必填参数 session_id 或 command"))
            } else {
                backend
                    .run_command(session_id, command, cwd, timeout_secs, agent_name)
                    .await
            }
        }
        "read_recent_blocks" => {
            let session_id = args
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(10)
                .clamp(1, 50) as usize;
            backend.read_recent_blocks(session_id, limit).await
        }
        "sftp_list" => {
            let session_id = args
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let path = args.get("path").and_then(Value::as_str).unwrap_or(".");
            backend.sftp_list(session_id, path).await
        }
        "sftp_read_file" => {
            let session_id = args
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let path = args.get("path").and_then(Value::as_str).unwrap_or_default();
            let max_bytes = args
                .get("max_bytes")
                .and_then(Value::as_u64)
                .unwrap_or(262_144)
                .clamp(1024, 1024 * 1024) as usize;
            backend.sftp_read_file(session_id, path, max_bytes).await
        }
        "sftp_write_file" => {
            let session_id = args
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let path = args.get("path").and_then(Value::as_str).unwrap_or_default();
            let content = args
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();
            backend
                .sftp_write_file(session_id, path, content, agent_name)
                .await
        }
        "sftp_upload" => {
            let session_id = args
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let local_path = args
                .get("local_path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let remote_dir = args
                .get("remote_dir")
                .and_then(Value::as_str)
                .unwrap_or(".");
            backend
                .sftp_upload(session_id, local_path, remote_dir)
                .await
        }
        "sftp_download" => {
            let session_id = args
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let remote_path = args
                .get("remote_path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let local_dir = args.get("local_dir").and_then(Value::as_str);
            backend
                .sftp_download(session_id, remote_path, local_dir)
                .await
        }
        "list_snippets" => backend.list_snippets().await,
        "close_session" => {
            let session_id = args
                .get("session_id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            backend.close_session(session_id).await
        }
        other => Err(anyhow::anyhow!("未知 MCP 工具：{other}")),
    };

    match call_res {
        Ok(val) => {
            record(summary, risk, audit_status);
            let text = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
            json!({
                "content": [{ "type": "text", "text": text }],
                "isError": false
            })
        }
        Err(err) => {
            record(format!("{summary} ({err})"), risk, McpAuditStatus::Error);
            tool_error(&err.to_string())
        }
    }
}

/// What a call does, for the approval dialog and the log.
fn summarize<'a>(tool: &str, text: &dyn Fn(&str) -> &'a str) -> String {
    match tool {
        "connect_host" => format!("连接主机 {}", text("host")),
        "run_command" => text("command").to_string(),
        "sftp_write_file" => format!("写入 {}（{} 字节）", text("path"), text("content").len()),
        "sftp_upload" => format!(
            "上传本机的 {} 到 {}",
            text("local_path"),
            text("remote_dir")
        ),
        "sftp_download" => {
            let dir = Some(text("local_dir").trim())
                .filter(|d| !d.is_empty())
                .unwrap_or("下载文件夹");
            format!("下载 {} 到本机的 {dir}", text("remote_path"))
        }
        "sftp_list" => format!("sftp ls {}", text("path")),
        "sftp_read_file" => format!("sftp read {}", text("path")),
        "close_session" => format!("关闭会话 {}", text("session_id")),
        other => other.to_string(),
    }
}

fn tool_error(msg: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": msg }],
        "isError": true
    })
}

/// Match both exact group names (`测试环境`) and nested child subgroups (`测试环境/压测`).
fn group_in_allowlist(group_name: &str, allowed: &[String]) -> bool {
    let g_norm = group_name.trim().trim_matches('/');
    allowed.iter().any(|a| {
        let a_norm = a.trim().trim_matches('/');
        !a_norm.is_empty()
            && (g_norm == a_norm
                || g_norm
                    .strip_prefix(a_norm)
                    .is_some_and(|rest| rest.starts_with('/')))
    })
}

pub fn tool_definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "list_workspaces",
            "description": "列出终端内的所有工作区（包括用户个人 Space 与 AI 协同 Agent Space）及其包含的会话窗口。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "list_groups",
            "description": "列出 SSH 主机管理中的所有分组（含颜色、描述、是否为生产高危分组及主机数量）。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "list_hosts",
            "description": "列出用户配置的所有 SSH 服务器与堡垒机（自动脱敏，不包含密码或私钥）。可按分组或关键词筛选。",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "group": { "type": "string", "description": "可选：按分组名筛选" },
                    "query": { "type": "string", "description": "可选：按名称/IP/标签搜索" }
                }
            }
        }),
        json!({
            "name": "connect_host",
            "description": "在独立的 AI Agent 工作区（Space）中连接到指定的 SSH 服务器或 JumpServer/堡垒机（复用用户已存凭据，不打扰用户正在用的窗口），返回 session_id。",
            "inputSchema": {
                "type": "object",
                "required": ["host"],
                "properties": {
                    "host": { "type": "string", "description": "SSH 主机名称或 ID（从 list_hosts 获取）" },
                    "agent_name": { "type": "string", "description": "可选：Agent 名称（如 Claude / Cursor），将为其分配专属 AI Space" }
                }
            }
        }),
        json!({
            "name": "list_sessions",
            "description": "列出当前所有活跃的终端会话（含 session_id、主机名、CWD、所属 Space、是否支持 SFTP）。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "run_command",
            "description": "在指定 SSH 会话上执行命令，并返回结构化 stdout、stderr、exit_code 和耗时，同时在对应的 AI Space 实时渲染为 Warp 命令块。只读命令自动放行，修改/高危命令会按安全策略弹窗请用户批准。",
            "inputSchema": {
                "type": "object",
                "required": ["session_id", "command"],
                "properties": {
                    "session_id": { "type": "string", "description": "从 connect_host 或 list_sessions 得到的会话 UUID" },
                    "command": { "type": "string", "description": "要执行的 Shell 命令" },
                    "cwd": { "type": "string", "description": "可选：执行目录" },
                    "timeout_secs": { "type": "integer", "description": "可选：超时秒数（默认 30，最大 300）" },
                    "agent_name": { "type": "string", "description": "可选：调用方 Agent 名称" }
                }
            }
        }),
        json!({
            "name": "read_recent_blocks",
            "description": "读取指定终端会话最近的 Warp 命令块（命令、目录、退出码与纯文本输出），方便快速了解上下文。",
            "inputSchema": {
                "type": "object",
                "required": ["session_id"],
                "properties": {
                    "session_id": { "type": "string" },
                    "limit": { "type": "integer", "description": "最多返回的块数量（默认 10）" }
                }
            }
        }),
        json!({
            "name": "sftp_list",
            "description": "通过已连接的 SSH 会话列出远端目录内容（文件名、大小、权限、修改时间）。",
            "inputSchema": {
                "type": "object",
                "required": ["session_id"],
                "properties": {
                    "session_id": { "type": "string" },
                    "path": { "type": "string", "description": "远端路径，默认 '.'" }
                }
            }
        }),
        json!({
            "name": "sftp_read_file",
            "description": "读取远端服务器文本文件内容（如日志、配置文件）。",
            "inputSchema": {
                "type": "object",
                "required": ["session_id", "path"],
                "properties": {
                    "session_id": { "type": "string" },
                    "path": { "type": "string", "description": "远端文件绝对路径" },
                    "max_bytes": { "type": "integer", "description": "最大读取字节数（默认 256KB，最大 1MB）" }
                }
            }
        }),
        json!({
            "name": "sftp_write_file",
            "description": "向远端服务器写入文本文件（受 MCP 审批安全策略保护）。",
            "inputSchema": {
                "type": "object",
                "required": ["session_id", "path", "content"],
                "properties": {
                    "session_id": { "type": "string" },
                    "path": { "type": "string" },
                    "content": { "type": "string" },
                    "agent_name": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "sftp_upload",
            "description": "使用高速并发 SFTP 通道将本地文件或文件夹上传到远端目录（进度同步显示在终端传输队列中）。",
            "inputSchema": {
                "type": "object",
                "required": ["session_id", "local_path", "remote_dir"],
                "properties": {
                    "session_id": { "type": "string" },
                    "local_path": { "type": "string" },
                    "remote_dir": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "sftp_download",
            "description": "从远端服务器下载文件到本地（默认 ~/Downloads，指定其他目录需要用户批准）。遇到同名文件会自动改名，不会覆盖，实际路径见 saved_path。",
            "inputSchema": {
                "type": "object",
                "required": ["session_id", "remote_path"],
                "properties": {
                    "session_id": { "type": "string" },
                    "remote_path": { "type": "string" },
                    "local_dir": { "type": "string" }
                }
            }
        }),
        json!({
            "name": "list_snippets",
            "description": "获取用户在终端中保存的运维命令模板库（Workflows / Snippets）。",
            "inputSchema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "close_session",
            "description": "关闭指定的终端会话并释放 SSH 连接。",
            "inputSchema": {
                "type": "object",
                "required": ["session_id"],
                "properties": {
                    "session_id": { "type": "string" }
                }
            }
        }),
    ]
}

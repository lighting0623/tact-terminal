use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use parking_lot::RwLock;
use serde_json::{Value, json};
use term_completer::Dialect;
use term_mcp::{McpApprovalRequest, McpAuditEntry, McpAuditStatus, McpBackend, TargetPolicyInfo};
use term_session::TerminalSession;
use term_ssh::{SshHostStore, format_human_size, group_matches_tree};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::snippets::SnippetStore;
use crate::workspace::UiEvent;

/// Snapshot of active sessions maintained for fast lock-free MCP lookups.
#[derive(Clone)]
pub struct SessionRegistryEntry {
    pub session_id: Uuid,
    pub space_name: String,
    /// The workspace of an AI that it belongs to. Windows of the user have none.
    pub agent_space: Option<Uuid>,
    pub host_name: String,
    pub group_name: String,
    pub is_production: bool,
    pub session: Arc<TerminalSession>,
}

/// Commands dispatched from the background MCP HTTP server to the live GPUI `WorkspaceView`.
pub enum McpUiCommand {
    ListWorkspaces {
        reply: oneshot::Sender<Value>,
    },
    ConnectHost {
        host_ref: String,
        agent_name: String,
        reply: oneshot::Sender<Result<Value>>,
    },
    CloseSession {
        session_id: Uuid,
        reply: oneshot::Sender<Result<Value>>,
    },
    /// What an AI is running in its own workspace, or that it has come to an end.
    SetAgentActivity {
        space_id: Uuid,
        task: Option<String>,
    },
    RequestApproval {
        request: McpApprovalRequest,
        reply: oneshot::Sender<bool>,
    },
    AuditRecorded,
    NotifyRefresh,
}

/// Shared registry linking the GPUI `WorkspaceView` and the embedded `term-mcp` server.
pub struct LiveMcpBridge {
    pub ui_tx: mpsc::UnboundedSender<UiEvent>,
    pub host_store: Arc<RwLock<SshHostStore>>,
    pub snippet_store: Arc<RwLock<SnippetStore>>,
    pub sessions: Arc<RwLock<Vec<SessionRegistryEntry>>>,
    pub audit_log: Arc<RwLock<Vec<McpAuditEntry>>>,
}

impl LiveMcpBridge {
    pub fn find_session(&self, session_id: &str) -> Option<SessionRegistryEntry> {
        let Ok(uuid) = Uuid::parse_str(session_id.trim()) else {
            return None;
        };
        self.sessions
            .read()
            .iter()
            .find(|s| s.session_id == uuid)
            .cloned()
    }
}

#[async_trait]
impl McpBackend for LiveMcpBridge {
    async fn list_workspaces(&self) -> Result<Value> {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .ui_tx
            .send(UiEvent::McpCommand(McpUiCommand::ListWorkspaces {
                reply: tx,
            }));
        Ok(tokio::time::timeout(Duration::from_secs(5), rx).await??)
    }

    async fn list_groups(&self) -> Result<Value> {
        let store = self.host_store.read();
        let all = store.all_hosts();
        let list: Vec<Value> = store
            .groups()
            .iter()
            .map(|g| {
                let count = all.iter().filter(|h| h.group == g.name).count();
                json!({
                    "id": g.id,
                    "name": g.name,
                    "color": g.color_hex,
                    "is_production": g.is_production,
                    "description": g.description,
                    "host_count": count,
                })
            })
            .collect();
        Ok(json!({ "groups": list }))
    }

    async fn list_hosts(&self, group: Option<&str>, query: Option<&str>) -> Result<Value> {
        let store = self.host_store.read();
        let hosts = match query {
            Some(q) if !q.trim().is_empty() => store.search(q),
            _ => store.all_hosts(),
        };
        let filtered: Vec<Value> = hosts
            .into_iter()
            .filter(|h| {
                group.is_none_or(|g| g.trim().is_empty() || group_matches_tree(&h.group, g))
            })
            .map(|h| {
                let is_prod = store.is_host_production(&h);
                json!({
                    "id": h.id,
                    "name": h.name,
                    "protocol": h.protocol.label(),
                    "host": h.host,
                    "port": h.port,
                    "user": h.user,
                    "group": h.group,
                    "is_production": is_prod,
                    "bastion_mode": h.bastion_mode.label(),
                    "target_asset": h.target_asset,
                    "proxy_jump": h.proxy_jump,
                    "tags": h.tags,
                    "notes": h.notes,
                })
            })
            .collect();
        Ok(json!({ "hosts": filtered, "total": filtered.len() }))
    }

    async fn connect_host(&self, host_ref: &str, agent_name: &str) -> Result<Value> {
        let (tx, rx) = oneshot::channel();
        let _ = self
            .ui_tx
            .send(UiEvent::McpCommand(McpUiCommand::ConnectHost {
                host_ref: host_ref.to_string(),
                agent_name: agent_name.to_string(),
                reply: tx,
            }));
        tokio::time::timeout(Duration::from_secs(45), rx)
            .await
            .map_err(|_| anyhow::anyhow!("SSH 连接超时（45s）"))??
    }

    async fn list_sessions(&self) -> Result<Value> {
        let list: Vec<Value> = self
            .sessions
            .read()
            .iter()
            .map(|s| {
                json!({
                    "session_id": s.session_id.to_string(),
                    "host": s.host_name,
                    "group": s.group_name,
                    "is_production": s.is_production,
                    "space_name": s.space_name,
                    "is_agent_space": s.agent_space.is_some(),
                    "cwd": s.session.cwd(),
                    "is_ssh": s.session.is_ssh(),
                    "has_sftp": s.session.has_sftp(),
                })
            })
            .collect();
        Ok(json!({ "sessions": list, "total": list.len() }))
    }

    async fn run_command(
        &self,
        session_id: &str,
        command: &str,
        cwd: Option<&str>,
        timeout_secs: u64,
        _agent_name: &str,
    ) -> Result<Value> {
        let entry = self
            .find_session(session_id)
            .ok_or_else(|| anyhow::anyhow!("未找到会话 {session_id}（请先调用 connect_host）"))?;

        // A window of the user shows by itself what is going on in it.
        let set_activity = |task: Option<String>| {
            if let Some(space_id) = entry.agent_space {
                let activity = McpUiCommand::SetAgentActivity { space_id, task };
                let _ = self.ui_tx.send(UiEvent::McpCommand(activity));
            }
        };
        set_activity(Some(format!("{} · {}", entry.host_name, command)));
        let res = entry
            .session
            .run_mcp_command(command, cwd, Duration::from_secs(timeout_secs))
            .await;
        set_activity(None);
        let _ = self
            .ui_tx
            .send(UiEvent::McpCommand(McpUiCommand::NotifyRefresh));

        let (block_id, out, duration_ms) = res?;
        Ok(json!({
            "session_id": session_id,
            "host": entry.host_name,
            "block_id": block_id.0,
            "command": command,
            "cwd": cwd.unwrap_or(&entry.session.cwd()),
            "exit_code": out.exit_code,
            "duration_ms": duration_ms,
            "stdout": out.stdout,
            "stderr": out.stderr,
        }))
    }

    async fn read_recent_blocks(&self, session_id: &str, limit: usize) -> Result<Value> {
        let entry = self
            .find_session(session_id)
            .ok_or_else(|| anyhow::anyhow!("未找到会话 {session_id}"))?;
        let blocks = entry.session.blocks_snapshot();
        let take_start = blocks.len().saturating_sub(limit);
        let items: Vec<Value> = blocks[take_start..]
            .iter()
            .map(|b| {
                json!({
                    "id": b.id.0,
                    "command": b.command,
                    "cwd": b.cwd,
                    "exit_code": b.status.exit_code(),
                    "duration_ms": b.status.duration_ms(),
                    "output": b.plain_output(),
                })
            })
            .collect();
        Ok(json!({ "session_id": session_id, "blocks": items }))
    }

    async fn sftp_list(&self, session_id: &str, path: &str) -> Result<Value> {
        let entry = self
            .find_session(session_id)
            .ok_or_else(|| anyhow::anyhow!("未找到会话 {session_id}"))?;
        let sftp = entry
            .session
            .sftp()
            .ok_or_else(|| anyhow::anyhow!("该会话未启用 SFTP 子系统"))?;
        let target = if path.trim().is_empty() || path == "." {
            entry.session.cwd()
        } else {
            path.to_string()
        };
        let list = sftp.list_dir(&target).await?;
        let items: Vec<Value> = list
            .into_iter()
            .map(|e| {
                json!({
                    "name": e.name,
                    "path": e.full_path,
                    "is_dir": e.is_dir,
                    "size": e.size,
                    "size_human": format_human_size(e.size),
                    "permissions": e.permissions,
                })
            })
            .collect();
        Ok(json!({ "path": target, "entries": items }))
    }

    async fn sftp_read_file(
        &self,
        session_id: &str,
        path: &str,
        max_bytes: usize,
    ) -> Result<Value> {
        let entry = self
            .find_session(session_id)
            .ok_or_else(|| anyhow::anyhow!("未找到会话 {session_id}"))?;
        let sftp = entry
            .session
            .sftp()
            .ok_or_else(|| anyhow::anyhow!("该会话未启用 SFTP 子系统"))?;
        let content = sftp.read_text_file(path, max_bytes).await?;
        Ok(json!({
            "path": path,
            "bytes": content.len(),
            "content": content,
        }))
    }

    async fn sftp_write_file(
        &self,
        session_id: &str,
        path: &str,
        content: &str,
        _agent_name: &str,
    ) -> Result<Value> {
        let entry = self
            .find_session(session_id)
            .ok_or_else(|| anyhow::anyhow!("未找到会话 {session_id}"))?;
        let sftp = entry
            .session
            .sftp()
            .ok_or_else(|| anyhow::anyhow!("该会话未启用 SFTP 子系统"))?;
        let written = sftp.write_text_file(path, content).await?;
        let _ = self
            .ui_tx
            .send(UiEvent::McpCommand(McpUiCommand::NotifyRefresh));
        Ok(json!({ "path": path, "bytes_written": written }))
    }

    async fn sftp_upload(
        &self,
        session_id: &str,
        local_path: &str,
        remote_dir: &str,
    ) -> Result<Value> {
        let entry = self
            .find_session(session_id)
            .ok_or_else(|| anyhow::anyhow!("未找到会话 {session_id}"))?;
        let sftp = entry
            .session
            .sftp()
            .ok_or_else(|| anyhow::anyhow!("该会话未启用 SFTP 子系统"))?;
        // The user has been told that files of the same name are replaced.
        let result = sftp
            .upload_replacing(vec![PathBuf::from(local_path)], remote_dir)
            .await?;
        if result.done == 0 {
            anyhow::bail!("没有上传任何文件：{local_path}");
        }
        Ok(json!({
            "uploaded_files": result.done,
            "failed_files": result.failed,
            "remote_dir": remote_dir,
        }))
    }

    async fn sftp_download(
        &self,
        session_id: &str,
        remote_path: &str,
        local_dir: Option<&str>,
    ) -> Result<Value> {
        let entry = self
            .find_session(session_id)
            .ok_or_else(|| anyhow::anyhow!("未找到会话 {session_id}"))?;
        let sftp = entry
            .session
            .sftp()
            .ok_or_else(|| anyhow::anyhow!("该会话未启用 SFTP 子系统"))?;
        let dest = local_dir
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(dirs::download_dir)
            .unwrap_or_else(|| PathBuf::from("."));
        let saved = sftp.download_file(remote_path, &dest).await?;
        Ok(json!({ "remote_path": remote_path, "saved_path": saved.to_string_lossy() }))
    }

    async fn list_snippets(&self) -> Result<Value> {
        let store = self.snippet_store.read();
        let list: Vec<Value> = store
            .all()
            .iter()
            .map(|s| {
                json!({
                    "id": s.id,
                    "name": s.name,
                    "category": s.category,
                    "command": s.command,
                    "description": s.description,
                })
            })
            .collect();
        Ok(json!({ "snippets": list }))
    }

    async fn close_session(&self, session_id: &str) -> Result<Value> {
        let uuid =
            Uuid::parse_str(session_id.trim()).map_err(|_| anyhow::anyhow!("无效的 session_id"))?;
        let (tx, rx) = oneshot::channel();
        let _ = self
            .ui_tx
            .send(UiEvent::McpCommand(McpUiCommand::CloseSession {
                session_id: uuid,
                reply: tx,
            }));
        tokio::time::timeout(Duration::from_secs(5), rx).await??
    }

    async fn target_policy_info(&self, session_or_host: &str) -> Option<TargetPolicyInfo> {
        if let Some(s) = self.find_session(session_or_host) {
            return Some(TargetPolicyInfo {
                session_id: Some(s.session_id),
                cwd: Some(s.session.cwd()),
                is_powershell: s.session.mcp_dialect() == Dialect::PowerShell,
                host_name: s.host_name,
                group_name: s.group_name,
                is_production: s.is_production,
            });
        }
        let store = self.host_store.read();
        store
            .find_by_name_or_id(session_or_host)
            .map(|h| TargetPolicyInfo {
                session_id: None,
                cwd: None,
                is_powershell: false,
                is_production: store.is_host_production(&h),
                host_name: h.name,
                group_name: h.group,
            })
    }

    async fn request_approval(&self, req: McpApprovalRequest) -> Option<bool> {
        let (tx, rx) = oneshot::channel();
        if self
            .ui_tx
            .send(UiEvent::McpCommand(McpUiCommand::RequestApproval {
                request: req,
                reply: tx,
            }))
            .is_err()
        {
            return None;
        }
        // Two minutes are left to answer it, in the window that it is about or in a dialog.
        tokio::time::timeout(Duration::from_secs(120), rx)
            .await
            .ok()?
            .ok()
    }

    fn record_audit(&self, entry: McpAuditEntry) {
        // Mirror sensitive / mutating MCP calls into the persistent secret-redacted audit JSONL log.
        if matches!(
            entry.tool.as_str(),
            "run_command" | "connect_host" | "sftp_write_file" | "sftp_upload" | "close_session"
        ) {
            let exit_code = match entry.status {
                McpAuditStatus::Allowed | McpAuditStatus::Approved => 0,
                McpAuditStatus::Denied => 126,
                McpAuditStatus::Error => 1,
            };
            let _ = term_core::append_audit_entry(term_core::AuditEntry {
                timestamp: entry.timestamp.format("%Y-%m-%d %H:%M:%S").to_string(),
                host: entry.target_host.clone(),
                group: "MCP".into(),
                is_production: false,
                user: format!("MCP:{}", entry.client_name),
                cwd: "-".into(),
                command: format!("[{}] {}", entry.tool, entry.summary),
                exit_code,
                duration_ms: entry.duration_ms,
                output_excerpt: entry.status.label().into(),
            });
        }
        {
            let mut log = self.audit_log.write();
            log.insert(0, entry.clone());
            if log.len() > 200 {
                log.truncate(200);
            }
        }
        let _ = self
            .ui_tx
            .send(UiEvent::McpCommand(McpUiCommand::AuditRecorded));
    }
}

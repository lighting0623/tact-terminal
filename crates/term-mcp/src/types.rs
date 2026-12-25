use std::path::Path;

use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use term_core::{CommandAssessment, CommandRisk};
use uuid::Uuid;

/// Security policy governing how external AI Agents invoke SSH/SFTP tools via built-in MCP.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpSecurityPolicy {
    /// Default: read-only inspection commands auto-allowed; state-changing & high-risk commands
    /// require live interactive user approval inside the terminal UI.
    #[default]
    ApproveRisky,
    /// Only hosts in `allowed_groups` can run standard commands automatically (high-risk still prompts);
    /// hosts outside allowed groups are rejected.
    GroupAllowlist,
    /// Strict read-only mode: read-only queries allowed, all write/modify operations prompt for approval.
    ReadOnlyOnly,
    /// Nothing is asked, whatever it is and on whichever host. It is still logged.
    FullAccess,
}

impl McpSecurityPolicy {
    pub const ALL: [McpSecurityPolicy; 4] = [
        McpSecurityPolicy::ApproveRisky,
        McpSecurityPolicy::GroupAllowlist,
        McpSecurityPolicy::ReadOnlyOnly,
        McpSecurityPolicy::FullAccess,
    ];

    pub fn label(self) -> &'static str {
        match self {
            McpSecurityPolicy::ApproveRisky => "高危审批模式（推荐）",
            McpSecurityPolicy::GroupAllowlist => "分组白名单模式",
            McpSecurityPolicy::ReadOnlyOnly => "只读安全模式",
            McpSecurityPolicy::FullAccess => "完全访问模式",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            McpSecurityPolicy::ApproveRisky => {
                "普通查询和只读命令自动执行；变更服务、写文件与高危命令实时弹窗请求你的批准"
            }
            McpSecurityPolicy::GroupAllowlist => {
                "仅允许访问下方勾选的白名单分组，其中常规命令自动执行，高危命令和生产主机仍需确认"
            }
            McpSecurityPolicy::ReadOnlyOnly => {
                "仅放行只读查看类命令（ls/cat/ps/df/logs 等），写入、重启、删除和下载到本机都要你批准"
            }
            McpSecurityPolicy::FullAccess => {
                "所有命令和文件操作直接执行，不再弹窗，包括生产主机。切换时会再确认一次"
            }
        }
    }
}

/// Persistent MCP server settings embedded in `AppSettings`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpConfig {
    pub enabled: bool,
    pub port: u16,
    pub auth_token: String,
    pub require_auth: bool,
    pub policy: McpSecurityPolicy,
    pub allowed_groups: Vec<String>,
    pub default_agent_space: String,
}

impl Default for McpConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 23847,
            auth_token: generate_token(),
            require_auth: true,
            policy: McpSecurityPolicy::ApproveRisky,
            allowed_groups: vec!["默认分组".into(), "测试环境".into()],
            default_agent_space: "AI Agent Space".into(),
        }
    }
}

impl McpConfig {
    pub fn endpoint_url(&self) -> String {
        format!("http://127.0.0.1:{}/mcp", self.port)
    }

    pub fn regenerate_token(&mut self) {
        self.auth_token = generate_token();
    }

    /// Generate copy-ready Streamable HTTP MCP client config (Cursor / Antigravity / Claude Code).
    pub fn http_client_json(&self) -> String {
        let mut server = serde_json::json!({
            "url": self.endpoint_url(),
        });
        if self.require_auth && !self.auth_token.is_empty() {
            server["headers"] = serde_json::json!({
                "Authorization": format!("Bearer {}", self.auth_token),
            });
        }
        let doc = serde_json::json!({
            "mcpServers": {
                "tact": server
            }
        });
        serde_json::to_string_pretty(&doc).unwrap_or_default()
    }

    /// Generate copy-ready Stdio MCP client config (`my-terminal --mcp-stdio`, works in Claude Desktop too).
    pub fn stdio_client_json(&self, exe_path: Option<&Path>) -> String {
        let bin = exe_path
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "tact".to_string());
        let doc = serde_json::json!({
            "mcpServers": {
                "tact": {
                    "command": bin,
                    "args": ["--mcp-stdio"]
                }
            }
        });
        serde_json::to_string_pretty(&doc).unwrap_or_default()
    }
}

pub fn generate_token() -> String {
    format!("mt_{}", Uuid::new_v4().simple())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpAuditStatus {
    Allowed,
    Approved,
    Denied,
    Error,
}

impl McpAuditStatus {
    pub fn label(self) -> &'static str {
        match self {
            McpAuditStatus::Allowed => "自动放行",
            McpAuditStatus::Approved => "人工批准",
            McpAuditStatus::Denied => "已拒绝",
            McpAuditStatus::Error => "执行出错",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpAuditEntry {
    pub id: Uuid,
    pub timestamp: DateTime<Local>,
    pub client_name: String,
    pub tool: String,
    pub target_host: String,
    pub summary: String,
    pub risk: Option<CommandRisk>,
    pub status: McpAuditStatus,
    pub duration_ms: u64,
}

#[derive(Clone, Debug)]
pub struct McpApprovalRequest {
    pub id: Uuid,
    /// The open session that it is about.
    pub session_id: Option<Uuid>,
    pub client_name: String,
    pub tool: String,
    pub target_host: String,
    pub host_group: String,
    pub is_production: bool,
    pub command_or_detail: String,
    /// Where the command runs, which can make all the difference for something like `rm -r *`.
    pub cwd: Option<String>,
    pub assessment: CommandAssessment,
}

/// Host/session policy metadata returned by the backend for security evaluation.
#[derive(Clone, Debug)]
pub struct TargetPolicyInfo {
    pub session_id: Option<Uuid>,
    pub host_name: String,
    pub group_name: String,
    pub is_production: bool,
    /// The current folder, if this is about an open session.
    pub cwd: Option<String>,
    /// PowerShell is what runs commands there.
    pub is_powershell: bool,
}

/// Bridge trait implemented by the terminal app so `term-mcp` stays UI-framework agnostic.
#[async_trait]
pub trait McpBackend: Send + Sync {
    async fn list_workspaces(&self) -> Result<Value>;
    async fn list_groups(&self) -> Result<Value>;
    async fn list_hosts(&self, group: Option<&str>, query: Option<&str>) -> Result<Value>;
    async fn connect_host(&self, host_ref: &str, agent_name: &str) -> Result<Value>;
    async fn list_sessions(&self) -> Result<Value>;
    async fn run_command(
        &self,
        session_id: &str,
        command: &str,
        cwd: Option<&str>,
        timeout_secs: u64,
        agent_name: &str,
    ) -> Result<Value>;
    async fn read_recent_blocks(&self, session_id: &str, limit: usize) -> Result<Value>;
    async fn sftp_list(&self, session_id: &str, path: &str) -> Result<Value>;
    async fn sftp_read_file(&self, session_id: &str, path: &str, max_bytes: usize)
    -> Result<Value>;
    async fn sftp_write_file(
        &self,
        session_id: &str,
        path: &str,
        content: &str,
        agent_name: &str,
    ) -> Result<Value>;
    async fn sftp_upload(
        &self,
        session_id: &str,
        local_path: &str,
        remote_dir: &str,
    ) -> Result<Value>;
    async fn sftp_download(
        &self,
        session_id: &str,
        remote_path: &str,
        local_dir: Option<&str>,
    ) -> Result<Value>;
    async fn list_snippets(&self) -> Result<Value>;
    async fn close_session(&self, session_id: &str) -> Result<Value>;

    /// Look up host name, group, and production status for a host alias/id or session id.
    async fn target_policy_info(&self, session_or_host: &str) -> Option<TargetPolicyInfo>;

    /// Asks the user and waits for what they say, which is nothing if they do not answer in time.
    async fn request_approval(&self, req: McpApprovalRequest) -> Option<bool>;

    /// Record an audit log entry visible in Settings -> MCP 服务.
    fn record_audit(&self, entry: McpAuditEntry);
}

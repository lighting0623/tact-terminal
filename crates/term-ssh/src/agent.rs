use std::path::{Path, PathBuf};

#[cfg(not(windows))]
use anyhow::bail;
use anyhow::{Context, Result, anyhow};
use russh::keys::agent::AgentIdentity;
use russh::keys::agent::client::AgentClient;
use russh::keys::load_secret_key;
use russh::keys::ssh_key::{HashAlg, PublicKey};

use crate::profile::expand_tilde_path;
use crate::vault::load_key_passphrase;

/// Well-known local SSH Agent sockets (macOS launchd ssh-agent, 1Password, Secretive, etc.).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KnownAgentSocket {
    pub label: &'static str,
    pub path: String,
    pub available: bool,
}

/// One identity currently loaded inside the active SSH Agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentKeyInfo {
    pub algorithm: String,
    pub fingerprint: String,
    pub comment: String,
    pub is_certificate: bool,
    pub public_key_openssh: String,
}

/// Point-in-time status snapshot of the configured SSH Agent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentSnapshot {
    pub connected: bool,
    pub socket_path: Option<String>,
    pub error: Option<String>,
    pub keys: Vec<AgentKeyInfo>,
}

/// Default Windows OpenSSH Authentication Agent named pipe path.
#[cfg(windows)]
pub const WINDOWS_OPENSSH_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Resolve the active SSH Agent Unix socket path (macOS/Linux) or Named Pipe path (Windows).
/// Priority:
/// 1. Explicit custom socket/pipe path (if non-empty)
/// 2. `SSH_AUTH_SOCK` environment variable
/// 3. On Windows: default `\\.\pipe\openssh-ssh-agent`
pub fn resolve_agent_socket(custom_socket: Option<&str>) -> Option<PathBuf> {
    if let Some(custom) = custom_socket.map(str::trim).filter(|s| !s.is_empty()) {
        #[cfg(windows)]
        if custom.starts_with(r"\\.\pipe\") || custom.eq_ignore_ascii_case("pageant") {
            return Some(PathBuf::from(custom));
        }
        return Some(expand_tilde_path(custom));
    }
    if let Some(env_sock) = std::env::var("SSH_AUTH_SOCK")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return Some(PathBuf::from(env_sock));
    }
    #[cfg(windows)]
    {
        Some(PathBuf::from(WINDOWS_OPENSSH_PIPE))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Detect common SSH Agent endpoints installed on macOS, Windows, or Linux for quick selection.
pub fn detect_known_agent_sockets() -> Vec<KnownAgentSocket> {
    let mut out = Vec::new();
    #[cfg(windows)]
    {
        let pipe_exists = Path::new(WINDOWS_OPENSSH_PIPE).exists();
        out.push(KnownAgentSocket {
            label: "Windows OpenSSH Agent (默认)",
            path: String::new(),
            available: pipe_exists,
        });
        out.push(KnownAgentSocket {
            label: "1Password SSH Agent (Named Pipe)",
            path: WINDOWS_OPENSSH_PIPE.to_string(),
            available: pipe_exists,
        });
        out.push(KnownAgentSocket {
            label: "PuTTY Pageant",
            path: "pageant".to_string(),
            available: false,
        });
        out
    }

    #[cfg(not(windows))]
    {
        let env_sock = std::env::var("SSH_AUTH_SOCK")
            .ok()
            .filter(|s| !s.trim().is_empty());
        out.push(KnownAgentSocket {
            label: "系统默认 (SSH_AUTH_SOCK)",
            path: String::new(),
            available: env_sock.as_deref().is_some_and(|p| Path::new(p).exists()),
        });

        if let Some(home) = dirs::home_dir() {
            let candidates: &[(&str, &str)] = &[
                (
                    "1Password SSH Agent",
                    "~/Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock",
                ),
                (
                    "Secretive (安全隔区)",
                    "~/Library/Containers/com.maxgoedjen.Secretive.SecretAgent/Data/socket.ssh",
                ),
                ("OrbStack SSH Agent", "~/.orbstack/run/host-agent.sock"),
            ];
            for &(label, tilde_path) in candidates {
                let expanded = expand_tilde_path(tilde_path);
                let available = expanded.exists() || home.join(".1password/agent.sock").exists();
                out.push(KnownAgentSocket {
                    label,
                    path: tilde_path.to_string(),
                    available: expanded.exists() || (label.starts_with("1Password") && available),
                });
            }
        }
        out
    }
}

#[cfg(unix)]
pub async fn connect_agent_client(
    custom_socket: Option<&str>,
) -> Result<(PathBuf, AgentClient<tokio::net::UnixStream>)> {
    let sock = resolve_agent_socket(custom_socket)
        .ok_or_else(|| anyhow!("未检测到 SSH_AUTH_SOCK，且未配置自定义 Agent Socket"))?;
    if !sock.exists() {
        bail!("SSH Agent Socket 不存在：{}", sock.display());
    }
    let client = AgentClient::connect_uds(&sock)
        .await
        .with_context(|| format!("无法连接 SSH Agent：{}", sock.display()))?;
    Ok((sock, client))
}

#[cfg(windows)]
pub async fn connect_windows_named_pipe(
    custom_socket: Option<&str>,
) -> Result<(
    PathBuf,
    AgentClient<tokio::net::windows::named_pipe::NamedPipeClient>,
)> {
    let pipe =
        resolve_agent_socket(custom_socket).unwrap_or_else(|| PathBuf::from(WINDOWS_OPENSSH_PIPE));
    let client = AgentClient::connect_named_pipe(&pipe)
        .await
        .with_context(|| format!("无法连接 Windows SSH Agent Named Pipe：{}", pipe.display()))?;
    Ok((pipe, client))
}

/// Query live SSH Agent connectivity and all currently loaded identities.
pub async fn inspect_agent(custom_socket: Option<&str>) -> AgentSnapshot {
    #[cfg(unix)]
    {
        let sock_opt = resolve_agent_socket(custom_socket);
        let sock_str = sock_opt.as_ref().map(|p| p.display().to_string());
        match connect_agent_client(custom_socket).await {
            Ok((sock, mut client)) => match client.request_identities().await {
                Ok(ids) => {
                    let keys = ids.into_iter().map(agent_identity_to_info).collect();
                    AgentSnapshot {
                        connected: true,
                        socket_path: Some(sock.display().to_string()),
                        error: None,
                        keys,
                    }
                }
                Err(err) => AgentSnapshot {
                    connected: false,
                    socket_path: Some(sock.display().to_string()),
                    error: Some(format!("读取 Agent 密钥列表失败：{err}")),
                    keys: Vec::new(),
                },
            },
            Err(err) => AgentSnapshot {
                connected: false,
                socket_path: sock_str,
                error: Some(err.to_string()),
                keys: Vec::new(),
            },
        }
    }
    #[cfg(windows)]
    {
        let explicit_pageant = custom_socket
            .map(str::trim)
            .is_some_and(|s| s.eq_ignore_ascii_case("pageant"));
        if !explicit_pageant {
            match connect_windows_named_pipe(custom_socket).await {
                Ok((pipe, mut client)) => match client.request_identities().await {
                    Ok(ids) => {
                        return AgentSnapshot {
                            connected: true,
                            socket_path: Some(pipe.display().to_string()),
                            error: None,
                            keys: ids.into_iter().map(agent_identity_to_info).collect(),
                        };
                    }
                    Err(err) => {
                        return AgentSnapshot {
                            connected: false,
                            socket_path: Some(pipe.display().to_string()),
                            error: Some(format!("读取 Windows SSH Agent 密钥列表失败：{err}")),
                            keys: Vec::new(),
                        };
                    }
                },
                Err(pipe_err) => {
                    if custom_socket.map(str::trim).is_some_and(|s| !s.is_empty()) {
                        return AgentSnapshot {
                            connected: false,
                            socket_path: custom_socket.map(str::to_string),
                            error: Some(pipe_err.to_string()),
                            keys: Vec::new(),
                        };
                    }
                    // Fall through to Pageant auto-detect when default pipe isn't running
                    if let Ok(mut pageant) = AgentClient::connect_pageant().await
                        && let Ok(ids) = pageant.request_identities().await
                    {
                        return AgentSnapshot {
                            connected: true,
                            socket_path: Some("PuTTY Pageant".to_string()),
                            error: None,
                            keys: ids.into_iter().map(agent_identity_to_info).collect(),
                        };
                    }
                    return AgentSnapshot {
                        connected: false,
                        socket_path: Some(WINDOWS_OPENSSH_PIPE.to_string()),
                        error: Some(format!(
                            "未检测到运行中的 OpenSSH Agent 服务或 Pageant（{pipe_err}）"
                        )),
                        keys: Vec::new(),
                    };
                }
            }
        }
        match AgentClient::connect_pageant().await {
            Ok(mut pageant) => match pageant.request_identities().await {
                Ok(ids) => AgentSnapshot {
                    connected: true,
                    socket_path: Some("PuTTY Pageant".to_string()),
                    error: None,
                    keys: ids.into_iter().map(agent_identity_to_info).collect(),
                },
                Err(err) => AgentSnapshot {
                    connected: false,
                    socket_path: Some("PuTTY Pageant".to_string()),
                    error: Some(format!("读取 Pageant 密钥列表失败：{err}")),
                    keys: Vec::new(),
                },
            },
            Err(err) => AgentSnapshot {
                connected: false,
                socket_path: Some("PuTTY Pageant".to_string()),
                error: Some(format!("无法连接 PuTTY Pageant：{err}")),
                keys: Vec::new(),
            },
        }
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = custom_socket;
        AgentSnapshot {
            connected: false,
            socket_path: None,
            error: Some("当前平台暂不支持 SSH Agent".into()),
            keys: Vec::new(),
        }
    }
}

fn agent_identity_to_info(id: AgentIdentity) -> AgentKeyInfo {
    let is_certificate = matches!(id, AgentIdentity::Certificate { .. });
    let comment = id.comment().to_string();
    let pubkey = id.public_key().into_owned();
    let algorithm = short_algorithm_label(pubkey.algorithm().as_str());
    let fingerprint = pubkey.fingerprint(HashAlg::Sha256).to_string();
    let public_key_openssh = pubkey
        .to_openssh()
        .map(|s| {
            if comment.is_empty() || s.contains(' ') && s.split_whitespace().count() >= 3 {
                s
            } else {
                format!("{s} {comment}")
            }
        })
        .unwrap_or_default();

    AgentKeyInfo {
        algorithm,
        fingerprint,
        comment,
        is_certificate,
        public_key_openssh,
    }
}

pub(crate) fn short_algorithm_label(alg: &str) -> String {
    let lower = alg.to_lowercase();
    if lower.contains("ed25519") {
        "ED25519".to_string()
    } else if lower.contains("rsa") {
        "RSA".to_string()
    } else if lower.contains("ecdsa") {
        "ECDSA".to_string()
    } else if lower.contains("sk-") {
        "FIDO2/SK".to_string()
    } else {
        alg.to_uppercase()
    }
}

/// Load a private key file into the running SSH Agent (using `passphrase` or vault passphrase).
pub async fn agent_add_key_path(
    custom_socket: Option<&str>,
    private_path: &Path,
    passphrase: Option<&str>,
) -> Result<()> {
    let effective_pass = passphrase
        .map(str::to_string)
        .filter(|s| !s.is_empty())
        .or_else(|| load_key_passphrase(private_path));

    let key = load_secret_key(private_path, effective_pass.as_deref()).map_err(|e| {
        let msg = e.to_string();
        if msg.to_lowercase().contains("encrypt")
            || msg.to_lowercase().contains("decrypt")
            || msg.to_lowercase().contains("passphrase")
            || msg.to_lowercase().contains("cipher")
        {
            anyhow!("私钥已加密，请输入正确的私钥口令后再加载到 SSH Agent")
        } else {
            anyhow!("读取私钥失败：{msg}")
        }
    })?;

    #[cfg(unix)]
    {
        let (_sock, mut client) = connect_agent_client(custom_socket).await?;
        client.add_identity(&key, &[]).await.context(
            "SSH Agent 拒绝加载该私钥（部分只读 Agent 如 1Password 不支持外部 ssh-add）",
        )?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let (_pipe, mut client) = connect_windows_named_pipe(custom_socket).await?;
        client
            .add_identity(&key, &[])
            .await
            .context("Windows SSH Agent 拒绝加载该私钥（请确认 ssh-agent 服务已启动）")?;
        Ok(())
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = (custom_socket, key);
        bail!("当前平台暂不支持添加 SSH Agent 密钥")
    }
}

/// Remove a single identity (identified by its OpenSSH public key line) from the SSH Agent.
pub async fn agent_remove_key_openssh(
    custom_socket: Option<&str>,
    public_key_openssh: &str,
) -> Result<()> {
    let pubkey =
        PublicKey::from_openssh(public_key_openssh.trim()).context("无法解析要卸载的公钥格式")?;
    #[cfg(unix)]
    {
        let (_sock, mut client) = connect_agent_client(custom_socket).await?;
        client
            .remove_identity(&pubkey)
            .await
            .context("SSH Agent 卸载密钥失败")?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let (_pipe, mut client) = connect_windows_named_pipe(custom_socket).await?;
        client
            .remove_identity(&pubkey)
            .await
            .context("Windows SSH Agent 卸载密钥失败")?;
        Ok(())
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = (custom_socket, pubkey);
        bail!("当前平台暂不支持卸载 SSH Agent 密钥")
    }
}

/// Remove all loaded identities from the SSH Agent (`ssh-add -D`).
pub async fn agent_remove_all(custom_socket: Option<&str>) -> Result<()> {
    #[cfg(unix)]
    {
        let (_sock, mut client) = connect_agent_client(custom_socket).await?;
        client
            .remove_all_identities()
            .await
            .context("清空 SSH Agent 密钥失败")?;
        Ok(())
    }
    #[cfg(windows)]
    {
        let (_pipe, mut client) = connect_windows_named_pipe(custom_socket).await?;
        client
            .remove_all_identities()
            .await
            .context("清空 Windows SSH Agent 密钥失败")?;
        Ok(())
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = custom_socket;
        bail!("当前平台暂不支持清空 SSH Agent")
    }
}
